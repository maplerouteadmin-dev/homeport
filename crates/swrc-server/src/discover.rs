//! Finding a Homeport server on the home network: Homeport's launcher
//! broadcasts `HOMEPORT-ONLINE?` on UDP 47822 and every server answers with
//! a line of JSON (its name, HTTPS port and certificate fingerprint, so the
//! launcher can pin it). Askers out on the internet get no answer.

use std::net::UdpSocket;

pub const PORT: u16 = 47822;
pub const ASK: &[u8] = b"HOMEPORT-ONLINE?";

/// Answers discovery broadcasts in a thread (a busy port: logged, no answer).
pub fn start(name: String, https_port: u16, fingerprint: String) {
    let socket = match UdpSocket::bind(("0.0.0.0", PORT)) {
        Ok(s) => s,
        Err(e) => {
            crate::log(format!("discovery not started (UDP {PORT}): {e}"));
            return;
        }
    };
    crate::log(format!("discovery on UDP {PORT} as {name:?}"));
    let reply = serde_json::json!({ "homeport_online": 1, "name": name, "port": https_port, "pin": fingerprint }).to_string();
    std::thread::spawn(move || {
        let mut buf = [0u8; 64];
        loop {
            if let Ok((n, from)) = socket.recv_from(&mut buf)
                && &buf[..n] == ASK
                && crate::outside::is_near(from.ip())
            {
                let _ = socket.send_to(reply.as_bytes(), from);
            }
        }
    });
}
