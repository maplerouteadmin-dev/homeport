//! Online play: games reach Homeport's own server (swrc-server) instead of
//! Nintendo's. One computer hosts it; the others join, finding it on the
//! home network (or by an address a friend sent). The choice is kept in
//! online.json beside the settings and passed to every game as it starts.

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream, ToSocketAddrs, UdpSocket};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// The server's HTTPS port (443 needs root on Linux).
pub const HTTPS_PORT: u16 = 8443;
/// Where the server's second NAT check listens (its ports plus this).
const NAT2_OFFSET: u16 = 1000;
/// The server's discovery port and question (swrc-server's discover.rs).
const DISCOVER_PORT: u16 = 47822;
const ASK: &[u8] = b"HOMEPORT-ONLINE?";

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Mode {
    #[default]
    Off,
    /// This computer runs the server.
    Host,
    /// Another computer's server: its name, address (host[:port]) and
    /// certificate fingerprint (empty: not known, any is taken).
    Join { name: String, addr: String, pin: String },
}

/// A server found on the home network.
#[derive(Clone, Debug)]
pub struct Found {
    pub name: String,
    pub addr: String,
    pub pin: String,
}

fn file() -> Option<PathBuf> {
    crate::settings_path()?.parent().map(|d| d.join("online.json"))
}

pub fn load() -> Mode {
    let Some(v) = file()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
    else {
        return Mode::Off;
    };
    let text = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or_default().to_owned();
    match text("mode").as_str() {
        "host" => Mode::Host,
        "join" if !text("addr").trim().is_empty() => Mode::Join { name: text("name"), addr: text("addr"), pin: text("pin") },
        _ => Mode::Off,
    }
}

pub fn store(mode: &Mode) {
    let v = match mode {
        Mode::Off => serde_json::json!({ "mode": "off" }),
        Mode::Host => serde_json::json!({ "mode": "host" }),
        Mode::Join { name, addr, pin } => serde_json::json!({ "mode": "join", "name": name, "addr": addr, "pin": pin }),
    };
    if let Some(p) = file() {
        let _ = std::fs::create_dir_all(p.parent().unwrap());
        let _ = std::fs::write(p, v.to_string());
    }
}

/// This computer's address on the home network (the one its default route
/// leaves from; nothing is sent).
pub fn lan_ip() -> Option<Ipv4Addr> {
    let u = UdpSocket::bind(("0.0.0.0", 0)).ok()?;
    u.connect(("192.0.2.123", 9)).ok()?;
    match u.local_addr().ok()? {
        SocketAddr::V4(a) if !a.ip().is_unspecified() => Some(*a.ip()),
        _ => None,
    }
}

/// "host", "host:port", "1.2.3.4" or "1.2.3.4:port" (port 8443 when left out).
fn resolve(addr: &str) -> Option<SocketAddrV4> {
    let addr = addr.trim();
    let with_port = if addr.contains(':') { addr.to_owned() } else { format!("{addr}:{HTTPS_PORT}") };
    with_port.to_socket_addrs().ok()?.find_map(|a| match a {
        SocketAddr::V4(v4) => Some(v4),
        _ => None,
    })
}

/// Whether a server answers at `addr` (its HTTPS port takes connections).
fn answers(addr: SocketAddrV4) -> bool {
    TcpStream::connect_timeout(&addr.into(), Duration::from_millis(400)).is_ok()
}

fn server_exe() -> Option<PathBuf> {
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    let exe = dir.join(if cfg!(windows) { "swrc-server.exe" } else { "swrc-server" });
    exe.is_file().then_some(exe)
}

fn server_dir() -> Option<PathBuf> {
    crate::settings_path()?.parent().map(|d| d.join("online-server"))
}

/// Starts this computer's server if it isn't running (it keeps running
/// after Homeport closes, so friends can join while a game is played from
/// Steam; Turn off stops it).
pub fn ensure_server() -> Result<SocketAddrV4, String> {
    let ip = lan_ip().ok_or("This computer isn't on a network.")?;
    let at = SocketAddrV4::new(ip, HTTPS_PORT);
    if answers(at) {
        return Ok(at);
    }
    let exe = server_exe().ok_or("swrc-server wasn't found beside Homeport. Reinstall Homeport.")?;
    let dir = server_dir().ok_or("No settings folder.")?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    // Linux: a user service, so it outlives the session or game that
    // started it (a game's process tree ends with the game under Steam).
    #[cfg(target_os = "linux")]
    if systemd_run(&exe, &dir) {
        let _ = std::fs::remove_file(dir.join("server.pid"));
        return wait_for(at);
    }
    let log = std::fs::File::create(dir.join("server.log")).map_err(|e| e.to_string())?;
    let mut cmd = std::process::Command::new(exe);
    cmd.args(["--https", &format!("0.0.0.0:{HTTPS_PORT}"), "--name", &crate::sync::device_name()])
        .arg("--data")
        .arg(&dir)
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone().map_err(|e| e.to_string())?)
        .stderr(log);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW | DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP
        cmd.creation_flags(0x0800_0000 | 0x0000_0008 | 0x0000_0200);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    // Out of the starter's job too (Steam ends a game's job with it), when
    // the job allows that.
    #[cfg(windows)]
    let spawned = {
        use std::os::windows::process::CommandExt;
        const BREAKAWAY: u32 = 0x0100_0000;
        cmd.creation_flags(0x0800_0000 | 0x0000_0008 | 0x0000_0200 | BREAKAWAY).spawn().or_else(|_| {
            cmd.creation_flags(0x0800_0000 | 0x0000_0008 | 0x0000_0200);
            cmd.spawn()
        })
    };
    #[cfg(not(windows))]
    let spawned = cmd.spawn();
    let child = spawned.map_err(|e| format!("Could not start the online server: {e}"))?;
    let _ = std::fs::write(dir.join("server.pid"), child.id().to_string());
    wait_for(at)
}

/// The systemd user service running the server (Linux).
#[cfg(target_os = "linux")]
const UNIT: &str = "homeport-online-server";

#[cfg(target_os = "linux")]
fn systemd_run(exe: &std::path::Path, dir: &std::path::Path) -> bool {
    let log = dir.join("server.log");
    let _ = std::process::Command::new("systemctl")
        .args(["--user", "reset-failed", UNIT])
        .stderr(std::process::Stdio::null())
        .status();
    std::process::Command::new("systemd-run")
        .args(["--user", "--collect", &format!("--unit={UNIT}")])
        .arg(format!("--property=StandardOutput=truncate:{}", log.display()))
        .arg(format!("--property=StandardError=append:{}", log.display()))
        .arg(exe)
        .args(["--https", &format!("0.0.0.0:{HTTPS_PORT}"), "--name", &crate::sync::device_name()])
        .arg("--data")
        .arg(dir)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Waits a few seconds for the server to take connections.
fn wait_for(at: SocketAddrV4) -> Result<SocketAddrV4, String> {
    let until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < until {
        if answers(at) {
            return Ok(at);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    Err("The online server didn't start (see server.log in Homeport's settings folder).".into())
}

/// Stops the server this computer started.
pub fn stop_server() {
    #[cfg(target_os = "linux")]
    let _ = std::process::Command::new("systemctl")
        .args(["--user", "stop", UNIT])
        .stderr(std::process::Stdio::null())
        .status();
    let Some(dir) = server_dir() else { return };
    let Some(pid) = std::fs::read_to_string(dir.join("server.pid")).ok().and_then(|t| t.trim().parse::<u32>().ok()) else {
        return;
    };
    // Only if that process is still the server (a number left from before
    // a restart may be another program's now).
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("taskkill")
            .args(["/F", "/FI", &format!("PID eq {pid}"), "/FI", "IMAGENAME eq swrc-server.exe"])
            .creation_flags(0x0800_0000)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    #[cfg(unix)]
    if std::fs::read_to_string(format!("/proc/{pid}/comm")).is_ok_and(|c| c.trim() == "swrc-server") {
        let _ = std::process::Command::new("kill").arg(pid.to_string()).status();
    }
    let _ = std::fs::remove_file(dir.join("server.pid"));
}

/// Servers answering on the home network within `wait`.
pub fn discover(wait: Duration) -> Vec<Found> {
    let Ok(u) = UdpSocket::bind(("0.0.0.0", 0)) else { return Vec::new() };
    let _ = u.set_broadcast(true);
    let _ = u.set_read_timeout(Some(Duration::from_millis(200)));
    // Broadcasts, and every address of this /24 asked directly too (many
    // routers don't pass broadcasts between wired and Wi-Fi).
    let mut targets: Vec<Ipv4Addr> = vec![Ipv4Addr::BROADCAST];
    if let Some(ip) = lan_ip() {
        let o = ip.octets();
        targets.push(Ipv4Addr::new(o[0], o[1], o[2], 255));
        targets.extend((1..=254).map(|h| Ipv4Addr::new(o[0], o[1], o[2], h)).filter(|a| *a != ip));
    }
    let mut found: Vec<Found> = Vec::new();
    let until = Instant::now() + wait;
    let mut next_ask = Instant::now();
    let mut buf = [0u8; 2048];
    while Instant::now() < until {
        if Instant::now() >= next_ask {
            for t in &targets {
                let _ = u.send_to(ASK, (*t, DISCOVER_PORT));
            }
            next_ask = Instant::now() + Duration::from_millis(900);
        }
        if let Ok((n, from)) = u.recv_from(&mut buf)
            && let Ok(v) = serde_json::from_slice::<serde_json::Value>(&buf[..n])
            && v.get("homeport_online").is_some()
        {
            let port = v.get("port").and_then(|p| p.as_u64()).unwrap_or(HTTPS_PORT as u64);
            let addr = format!("{}:{port}", from.ip());
            if !found.iter().any(|f| f.addr == addr) {
                let text = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or_default().to_owned();
                found.push(Found { name: text("name"), addr, pin: text("pin") });
            }
        }
    }
    found
}

/// The environment a game starts with: online play on, and where the
/// server is (hosting: this computer's server, started if needed). Empty
/// when online play is off or the server can't be reached (the game then
/// plays offline, as before).
pub fn game_env() -> Vec<(String, String)> {
    let (at, pin) = match load() {
        Mode::Off => return Vec::new(),
        Mode::Host => match ensure_server() {
            Ok(at) => (at, String::new()),
            Err(e) => {
                eprintln!("[online] {e}");
                return Vec::new();
            }
        },
        Mode::Join { addr, pin, .. } => match resolve(&addr) {
            Some(at) => (at, pin),
            None => {
                eprintln!("[online] can't find the server {addr}");
                return Vec::new();
            }
        },
    };
    let mut env = vec![
        ("SWRC_NIFM_ONLINE".to_owned(), "1".to_owned()),
        ("SWRC_ONLINE_SERVER".to_owned(), at.ip().to_string()),
        ("SWRC_ONLINE_HTTPS_PORT".to_owned(), at.port().to_string()),
        ("SWRC_ONLINE_NAT2_OFFSET".to_owned(), NAT2_OFFSET.to_string()),
    ];
    if !pin.is_empty() {
        env.push(("SWRC_ONLINE_PIN".to_owned(), pin));
    }
    env
}

/// `swrc-gui --online ...`: what the window does, from a command line.
/// Returns the exit code.
pub fn command(args: &[String]) -> i32 {
    let say = |m: &Mode| match m {
        Mode::Off => println!("Online play: off"),
        Mode::Host => println!(
            "Online play: hosting on {}:{HTTPS_PORT} (server {})",
            lan_ip().map(|ip| ip.to_string()).unwrap_or_else(|| "no network".into()),
            if lan_ip().is_some_and(|ip| answers(SocketAddrV4::new(ip, HTTPS_PORT))) { "running" } else { "not running" }
        ),
        Mode::Join { name, addr, .. } => println!("Online play: joined {} ({addr})", if name.is_empty() { addr } else { name }),
    };
    match args.first().map(String::as_str) {
        Some("host") => match ensure_server() {
            Ok(_) => {
                store(&Mode::Host);
                say(&Mode::Host);
                0
            }
            Err(e) => {
                eprintln!("{e}");
                1
            }
        },
        Some("off") => {
            if load() == Mode::Host {
                stop_server();
            }
            store(&Mode::Off);
            say(&Mode::Off);
            0
        }
        Some("join") => {
            let Some(addr) = args.get(1) else {
                eprintln!("join needs an address (or a name found on this network)");
                return 2;
            };
            // A name or address found on this network gets its pin.
            let found = discover(Duration::from_millis(2500));
            let mode = match found.into_iter().find(|f| &f.name == addr || f.addr.starts_with(addr.as_str())) {
                Some(f) => Mode::Join { name: f.name, addr: f.addr, pin: f.pin },
                None if resolve(addr).is_some() => Mode::Join { name: String::new(), addr: addr.clone(), pin: String::new() },
                None => {
                    eprintln!("no server called {addr} found, and it isn't an address");
                    return 1;
                }
            };
            store(&mode);
            say(&mode);
            0
        }
        Some("find") => {
            for f in discover(Duration::from_millis(2500)) {
                println!("{}  {}", f.addr, f.name);
            }
            0
        }
        _ => {
            say(&load());
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_addresses() {
        assert_eq!(resolve("10.0.0.5"), Some(SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, 5), HTTPS_PORT)));
        assert_eq!(resolve(" 10.0.0.5:9000 "), Some(SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, 5), 9000)));
        assert_eq!(resolve("localhost:8443").map(|a| a.port()), Some(8443));
    }
}
