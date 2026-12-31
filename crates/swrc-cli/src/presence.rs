//! Discord shows "Playing <game>" while a game plays, with its box art
//! (presence_art.rs) and the time since it started: Discord's Rich
//! Presence, over the local connection the Discord app offers other
//! programs on the same computer (\\.\pipe\discord-ipc-N on Windows,
//! discord-ipc-N in the runtime folder on Linux, Flatpak and Snap too).
//! No account, token or server of ours: Discord's app does the rest, and
//! the player can hide it there (Activity Privacy).
//!
//! On when Homeport starts the game with SWRC_DISCORD_STATUS=1 (its
//! setting, on unless the player turns it off); never in a headless run.
//! A background thread does it all: the game never waits for it. Without
//! Discord it looks again every 20 seconds, silently. The status goes when
//! the game ends: Discord drops it when the connection closes.
//!
//! The protocol: frames of a little-endian u32 opcode, a u32 length and
//! that many bytes of JSON. Opcode 0 HANDSHAKE {"v":1,"client_id":..},
//! answered by 1 FRAME {"cmd":"DISPATCH","evt":"READY"}; then 1 FRAME
//! {"cmd":"SET_ACTIVITY",..}; 2 CLOSE, 3 PING (answered by 4 PONG with the
//! same payload).

use std::io::{Read, Write};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[path = "presence_art.rs"]
mod art;

/// Homeport's Discord application (its name is what Discord shows above
/// the game in a profile). Not a secret.
pub const CLIENT_ID: &str = "1588196704639783005";

pub const OP_HANDSHAKE: u32 = 0;
pub const OP_FRAME: u32 = 1;
pub const OP_CLOSE: u32 = 2;
pub const OP_PING: u32 = 3;
pub const OP_PONG: u32 = 4;

/// Longer frames than this aren't Discord's (nothing it sends comes close).
const MAX_FRAME: usize = 1 << 20;
/// How often to look for Discord when it isn't there.
const RETRY: Duration = Duration::from_secs(20);

/// The box art of `title`, when there is one.
pub fn art(title: u64) -> Option<&'static str> {
    art::ART.iter().find(|(t, _)| *t == title).map(|(_, u)| *u)
}

/// Starts showing the game on Discord, when Homeport asked for it.
pub fn start(title: u64, name: &str, headless: bool) {
    if headless || std::env::var("SWRC_DISCORD_STATUS").ok().as_deref() != Some("1") {
        return;
    }
    let name = name.trim().to_owned();
    let since = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let _ = std::thread::Builder::new().name("discord status".into()).spawn(move || run(title, &name, since));
}

/// Forever: connect, say the game, keep the connection open; again when
/// Discord starts later or restarts. Only a refusal (Discord closing the
/// handshake: a wrong or deleted application) ends it.
fn run(title: u64, name: &str, since: u64) {
    let activity = activity(name, art(title), since);
    let mut said = false;
    loop {
        if let Some(mut conn) = connect() {
            match session(&mut *conn, CLIENT_ID, &activity) {
                Ok(()) => {}
                Err(Ended::Refused(why)) => {
                    eprintln!("[discord] Discord turned the status down: {why}");
                    return;
                }
                Err(Ended::Lost) => {}
            }
            if !said {
                said = true;
                eprintln!("[discord] the connection to Discord closed; looking again every {} s", RETRY.as_secs());
            }
        }
        std::thread::sleep(RETRY);
    }
}

#[derive(Debug, PartialEq)]
pub enum Ended {
    /// Discord said no (CLOSE during the handshake).
    Refused(String),
    /// The connection went (Discord closed, a read failed).
    Lost,
}

/// One connection: handshake, the activity, then answers Discord's pings
/// until it goes.
pub fn session<S: Read + Write + ?Sized>(conn: &mut S, client_id: &str, activity: &serde_json::Value) -> Result<(), Ended> {
    write_frame(conn, OP_HANDSHAKE, &serde_json::json!({"v": 1, "client_id": client_id})).map_err(|_| Ended::Lost)?;
    let (op, body) = read_frame(conn).map_err(|_| Ended::Lost)?;
    match op {
        OP_FRAME if body.get("evt").and_then(|e| e.as_str()) == Some("READY") => {}
        OP_CLOSE => return Err(Ended::Refused(body.get("message").and_then(|m| m.as_str()).unwrap_or("closed").to_owned())),
        _ => return Err(Ended::Lost),
    }
    eprintln!("[discord] connected: showing the game");
    write_frame(conn, OP_FRAME, &set_activity(std::process::id(), activity, 1)).map_err(|_| Ended::Lost)?;
    loop {
        let (op, body) = read_frame(conn).map_err(|_| Ended::Lost)?;
        match op {
            OP_PING => write_frame(conn, OP_PONG, &body).map_err(|_| Ended::Lost)?,
            OP_CLOSE => return Err(Ended::Lost),
            // The SET_ACTIVITY answer: said once when it's an error.
            OP_FRAME if body.get("evt").and_then(|e| e.as_str()) == Some("ERROR") => {
                eprintln!("[discord] Discord didn't take the status: {}", body.get("data").map(|d| d.to_string()).unwrap_or_default());
            }
            _ => {}
        }
    }
}

/// What Discord shows: "Playing <name>" in the member list (the details
/// line in place of the application's name), the box art, the time played.
pub fn activity(name: &str, art: Option<&str>, since: u64) -> serde_json::Value {
    // Discord takes 2 to 128 characters.
    let mut name: String = name.chars().take(128).collect();
    if name.chars().count() < 2 {
        name = "A game".into();
    }
    let mut a = serde_json::json!({
        "type": 0,
        "details": name,
        "status_display_type": 2,
        "timestamps": {"start": since},
        "instance": false,
    });
    if let Some(url) = art {
        a["assets"] = serde_json::json!({"large_image": url, "large_text": name});
    }
    a
}

/// The SET_ACTIVITY command for this process.
pub fn set_activity(pid: u32, activity: &serde_json::Value, nonce: u64) -> serde_json::Value {
    serde_json::json!({"cmd": "SET_ACTIVITY", "args": {"pid": pid, "activity": activity}, "nonce": nonce.to_string()})
}

pub fn write_frame<W: Write + ?Sized>(w: &mut W, op: u32, body: &serde_json::Value) -> std::io::Result<()> {
    let data = body.to_string();
    let mut frame = Vec::with_capacity(8 + data.len());
    frame.extend_from_slice(&op.to_le_bytes());
    frame.extend_from_slice(&(data.len() as u32).to_le_bytes());
    frame.extend_from_slice(data.as_bytes());
    // One write: a pipe message per frame.
    w.write_all(&frame)?;
    w.flush()
}

pub fn read_frame<R: Read + ?Sized>(r: &mut R) -> std::io::Result<(u32, serde_json::Value)> {
    let mut head = [0u8; 8];
    r.read_exact(&mut head)?;
    let op = u32::from_le_bytes(head[..4].try_into().unwrap());
    let len = u32::from_le_bytes(head[4..].try_into().unwrap()) as usize;
    if len > MAX_FRAME {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "frame too long"));
    }
    let mut data = vec![0u8; len];
    r.read_exact(&mut data)?;
    let body = if len == 0 { serde_json::Value::Null } else { serde_json::from_slice(&data).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))? };
    Ok((op, body))
}

trait Conn: Read + Write + Send {}
impl<T: Read + Write + Send> Conn for T {}

/// The Discord app's connection, when it runs (SWRC_DISCORD_IPC: this
/// one, for tests).
fn connect() -> Option<Box<dyn Conn>> {
    let paths: Vec<std::path::PathBuf> = match std::env::var_os("SWRC_DISCORD_IPC") {
        Some(p) => vec![p.into()],
        None => candidates(),
    };
    paths.into_iter().find_map(|p| open(&p))
}

#[cfg(windows)]
fn candidates() -> Vec<std::path::PathBuf> {
    (0..10).map(|i| format!(r"\\.\pipe\discord-ipc-{i}").into()).collect()
}

#[cfg(windows)]
fn open(path: &std::path::Path) -> Option<Box<dyn Conn>> {
    // A missing pipe fails at once (no Discord: nothing waits).
    let f = std::fs::OpenOptions::new().read(true).write(true).open(path).ok()?;
    Some(Box::new(f))
}

#[cfg(unix)]
fn candidates() -> Vec<std::path::PathBuf> {
    let mut dirs: Vec<std::path::PathBuf> = ["XDG_RUNTIME_DIR", "TMPDIR", "TMP", "TEMP"].iter().filter_map(std::env::var_os).map(Into::into).collect();
    dirs.push("/tmp".into());
    // Flatpak and Snap Discord keep theirs in their own folder.
    let subs = ["", "app/com.discordapp.Discord", "app/com.discordapp.DiscordCanary", "app/dev.vencord.Vesktop", "snap.discord", ".flatpak/dev.vencord.Vesktop/xdg-run"];
    let mut out = Vec::new();
    for d in &dirs {
        for s in subs {
            for i in 0..10 {
                out.push(d.join(s).join(format!("discord-ipc-{i}")));
            }
        }
    }
    out
}

#[cfg(unix)]
fn open(path: &std::path::Path) -> Option<Box<dyn Conn>> {
    let s = std::os::unix::net::UnixStream::connect(path).ok()?;
    let _ = s.set_write_timeout(Some(Duration::from_secs(5)));
    Some(Box::new(s))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// A pretend Discord: what it answers, and what it was sent.
    struct Fake {
        input: Cursor<Vec<u8>>,
        sent: Vec<u8>,
    }

    impl Fake {
        fn new(frames: &[(u32, serde_json::Value)]) -> Fake {
            let mut input = Vec::new();
            for (op, body) in frames {
                write_frame(&mut input, *op, body).unwrap();
            }
            Fake { input: Cursor::new(input), sent: Vec::new() }
        }

        fn sent(&self) -> Vec<(u32, serde_json::Value)> {
            let mut c = Cursor::new(self.sent.clone());
            let mut out = Vec::new();
            while (c.position() as usize) < self.sent.len() {
                out.push(read_frame(&mut c).unwrap());
            }
            out
        }
    }

    impl Read for Fake {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.input.read(buf)
        }
    }

    impl Write for Fake {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.sent.write(buf)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn ready() -> (u32, serde_json::Value) {
        (OP_FRAME, serde_json::json!({"cmd": "DISPATCH", "evt": "READY", "data": {"v": 1}}))
    }

    #[test]
    fn frames_are_little_endian_op_length_json() {
        let mut out = Vec::new();
        write_frame(&mut out, OP_HANDSHAKE, &serde_json::json!({"v": 1, "client_id": "42"})).unwrap();
        let json = br#"{"client_id":"42","v":1}"#;
        assert_eq!(&out[..4], &[0, 0, 0, 0]);
        assert_eq!(&out[4..8], &(json.len() as u32).to_le_bytes());
        assert_eq!(&out[8..], json);
        let (op, body) = read_frame(&mut Cursor::new(out)).unwrap();
        assert_eq!((op, body["client_id"].as_str()), (0, Some("42")));
    }

    #[test]
    fn short_or_huge_frames_are_errors() {
        assert!(read_frame(&mut Cursor::new(vec![1, 0, 0, 0, 10, 0, 0, 0, b'{'])).is_err());
        assert!(read_frame(&mut Cursor::new(vec![1, 0, 0, 0, 0xff, 0xff, 0xff, 0x7f])).is_err());
        assert!(read_frame(&mut Cursor::new(Vec::new())).is_err());
    }

    #[test]
    fn handshake_then_the_activity_then_pongs() {
        let ping = serde_json::json!({"n": 7});
        let mut d = Fake::new(&[ready(), (OP_FRAME, serde_json::json!({"cmd": "SET_ACTIVITY", "evt": null})), (OP_PING, ping.clone())]);
        let a = activity("Pikmin 4", art(0x0100b7c00933a000), 1_700_000_000);
        // The fake runs out after the ping: the connection is lost.
        assert_eq!(session(&mut d, "123", &a), Err(Ended::Lost));
        let sent = d.sent();
        assert_eq!(sent.len(), 3);
        assert_eq!(sent[0].0, OP_HANDSHAKE);
        assert_eq!(sent[0].1, serde_json::json!({"v": 1, "client_id": "123"}));
        assert_eq!(sent[1].0, OP_FRAME);
        assert_eq!(sent[1].1["cmd"], "SET_ACTIVITY");
        assert_eq!(sent[1].1["args"]["pid"], std::process::id());
        assert_eq!(sent[1].1["args"]["activity"], a);
        assert!(sent[1].1["nonce"].is_string());
        assert_eq!(sent[2], (OP_PONG, ping));
    }

    #[test]
    fn a_refused_handshake_is_said_and_nothing_else_sent() {
        let mut d = Fake::new(&[(OP_CLOSE, serde_json::json!({"code": 4000, "message": "Invalid Client ID"}))]);
        assert_eq!(session(&mut d, "1", &activity("Game", None, 0)), Err(Ended::Refused("Invalid Client ID".into())));
        assert_eq!(d.sent().len(), 1);
    }

    #[test]
    fn no_answer_is_a_lost_connection() {
        let mut d = Fake::new(&[]);
        assert_eq!(session(&mut d, "1", &activity("Game", None, 0)), Err(Ended::Lost));
    }

    #[test]
    fn the_activity_says_playing_the_game_with_its_box_art() {
        let a = activity("The Legend of Zelda: Breath of the Wild", art(0x01007ef00011e000), 1_767_000_000);
        assert_eq!(a["type"], 0);
        assert_eq!(a["details"], "The Legend of Zelda: Breath of the Wild");
        // Details in place of the application's name: "Playing <game>".
        assert_eq!(a["status_display_type"], 2);
        assert_eq!(a["timestamps"]["start"], 1_767_000_000u64);
        assert_eq!(a["assets"]["large_image"], "https://art.gametdb.com/switch/coverM/US/AAAAA.jpg");
        assert_eq!(a["assets"]["large_text"], a["details"]);
        // No picture: no assets at all.
        assert!(activity("Some game", None, 0).get("assets").is_none());
        // Discord's limits: 2 to 128 characters.
        assert_eq!(activity("x", None, 0)["details"], "A game");
        assert_eq!(activity(&"y".repeat(300), None, 0)["details"].as_str().unwrap().len(), 128);
    }

    #[test]
    fn every_picture_is_a_supported_game_over_https() {
        for (t, url) in art::ART {
            let id = format!("{t:016x}");
            assert!(swrc_profiles::support::SUPPORTED.iter().any(|(s, _)| *s == id), "{id} isn't supported");
            assert!(url.starts_with("https://"), "{url}");
        }
        assert!(art::ART.len() >= 60);
    }

    #[test]
    fn off_unless_homeport_asks_and_never_headless() {
        // (The thread isn't started: nothing to see, nothing to wait for.)
        start(0x01007ef00011e000, "Game", true);
    }

    /// A pretend Discord on a real connection (the Discord app isn't
    /// needed): the status arrives as Homeport sends it.
    #[cfg(windows)]
    #[test]
    fn over_a_real_named_pipe() {
        use std::os::windows::io::FromRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX};
        use windows_sys::Win32::System::Pipes::{ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PIPE_WAIT};
        let name = format!(r"\\.\pipe\swrc-discord-test-{}", std::process::id());
        let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
        let h = unsafe { CreateNamedPipeW(wide.as_ptr(), PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT, 1, 4096, 4096, 0, std::ptr::null()) };
        assert!(!h.is_null() && h != windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE);
        let h = h as usize;
        let server = std::thread::spawn(move || {
            let h = h as windows_sys::Win32::Foundation::HANDLE;
            unsafe { ConnectNamedPipe(h, std::ptr::null_mut()) };
            let mut f = unsafe { std::fs::File::from_raw_handle(h as _) };
            let (op, hello) = read_frame(&mut f).unwrap();
            assert_eq!((op, hello["client_id"].as_str()), (OP_HANDSHAKE, Some(CLIENT_ID)));
            write_frame(&mut f, OP_FRAME, &serde_json::json!({"cmd": "DISPATCH", "evt": "READY"})).unwrap();
            let (op, set) = read_frame(&mut f).unwrap();
            assert_eq!(op, OP_FRAME);
            // Gone: the game's side sees the connection close.
            set
        });
        let mut conn = open(std::path::Path::new(&name)).expect("the test pipe opens");
        let a = activity("Super Mario Odyssey", art(0x0100000000010000), 5);
        assert_eq!(session(&mut *conn, CLIENT_ID, &a), Err(Ended::Lost));
        let set = server.join().unwrap();
        assert_eq!(set["args"]["activity"]["details"], "Super Mario Odyssey");
        assert_eq!(set["args"]["activity"]["assets"]["large_image"], "https://art.gametdb.com/switch/coverM/US/AAACA.jpg");
    }

    /// By hand, with the Discord app running on this computer: shows
    /// "Playing The Legend of Zelda: Breath of the Wild" for 60 seconds.
    /// `cargo test -p swrc-cli live_discord -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_discord() {
        let mut conn = connect().expect("the Discord app isn't running");
        let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
        let a = activity("The Legend of Zelda: Breath of the Wild", art(0x01007ef00011e000), since);
        let t = std::thread::spawn(move || session(&mut *conn, CLIENT_ID, &a));
        std::thread::sleep(Duration::from_secs(60));
        assert!(!t.is_finished(), "Discord ended it: {:?}", t.join());
    }

    #[cfg(windows)]
    #[test]
    fn no_discord_no_connection_and_no_wait() {
        let t = std::time::Instant::now();
        assert!(open(std::path::Path::new(r"\\.\pipe\swrc-discord-not-there")).is_none());
        assert!(t.elapsed() < Duration::from_secs(1));
    }
}
