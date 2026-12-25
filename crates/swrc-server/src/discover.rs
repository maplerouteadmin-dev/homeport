//! Finding a Homeport server on the home network: Homeport's launcher
//! broadcasts `HOMEPORT-ONLINE?` on UDP 47822 and every server answers with
//! a line of JSON (its name, HTTPS port and certificate fingerprint, so the
//! launcher can pin it). Askers out on the internet get no answer. Askers on
//! this home's own network also get the invite's key: friends there join
//! with one click, as before.

use std::net::UdpSocket;

pub const PORT: u16 = 47822;
pub const ASK: &[u8] = b"HOMEPORT-ONLINE?";

/// Answers discovery broadcasts in a thread (a busy port: logged, no answer).
pub fn start(name: String, https_port: u16, fingerprint: String, key: String) {
    let socket = match UdpSocket::bind(("0.0.0.0", PORT)) {
        Ok(s) => s,
        Err(e) => {
            crate::log(format!("discovery not started (UDP {PORT}): {e}"));
            return;
        }
    };
    crate::log(format!("discovery on UDP {PORT} as {name:?}"));
    let reply = |key: Option<&str>| {
        let mut v = serde_json::json!({ "homeport_online": 1, "name": name, "port": https_port, "pin": fingerprint });
        if let Some(k) = key {
            v["key"] = k.into();
        }
        v.to_string()
    };
    let (near, home) = (reply(None), reply(Some(&key)));
    std::thread::spawn(move || {
        let mut buf = [0u8; 64];
        loop {
            match socket.recv_from(&mut buf) {
                Ok((n, from)) if &buf[..n] == ASK && crate::outside::is_near(from.ip()) => {
                    let reply = if crate::outside::in_this_home(from.ip()) { &home } else { &near };
                    let _ = socket.send_to(reply.as_bytes(), from);
                }
                Ok(_) => {}
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(50)),
            }
        }
    });
}
