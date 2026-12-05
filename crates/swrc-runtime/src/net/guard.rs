//! The version guard between Homeport peers: a second kind of datagram on
//! the discovery port, with a magic ldn_mitm does not know (it drops it, as
//! do consoles and other emulators):
//!
//! ```text
//! "HPL1" | u16 length | JSON { "title": "01006f8002326000", "version": 2228224,
//!                              "dlc": ["01006f8002327001", ...], "homeport": 1, "reply": false }
//! ```
//!
//! A station sends it to each host that answers a scan; a host answers with
//! its own. Same title and update: keep; different: the network is left out
//! of the scan (logged); different DLC: logged only; no answer: not Homeport,
//! kept (the game's own checks apply). Only title, version and DLC ids are
//! in it: no machine or user name.

use super::GameVersion;

pub const MAGIC: &[u8; 4] = b"HPL1";

/// The hello datagram for this game; `reply`: an answer to another's.
pub fn encode(v: &GameVersion, reply: bool) -> Vec<u8> {
    let json = serde_json::json!({
        "title": format!("{:016x}", v.title),
        "version": v.version,
        "dlc": v.dlc.iter().map(|d| format!("{d:016x}")).collect::<Vec<_>>(),
        "homeport": 1,
        "reply": reply,
    })
    .to_string();
    let mut p = MAGIC.to_vec();
    p.extend_from_slice(&(json.len() as u16).to_le_bytes());
    p.extend_from_slice(json.as_bytes());
    p
}

/// A hello and whether it is a reply; None when the datagram is not one.
pub fn decode(p: &[u8]) -> Option<(GameVersion, bool)> {
    if p.len() < 6 || &p[..4] != MAGIC {
        return None;
    }
    let len = u16::from_le_bytes([p[4], p[5]]) as usize;
    let v: serde_json::Value = serde_json::from_slice(p.get(6..6 + len)?).ok()?;
    let hex = |s: &serde_json::Value| s.as_str().and_then(|s| u64::from_str_radix(s, 16).ok());
    let title = hex(v.get("title")?)?;
    let version = v.get("version").and_then(|x| x.as_u64()).map(|x| x as u32);
    let mut dlc: Vec<u64> = v
        .get("dlc")
        .and_then(|d| d.as_array())
        .map(|a| a.iter().filter_map(hex).take(256).collect())
        .unwrap_or_default();
    dlc.sort_unstable();
    let reply = v.get("reply").and_then(|r| r.as_bool()).unwrap_or(false);
    Some((GameVersion { title, version, dlc }, reply))
}

/// The verdict on a peer's hello.
#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    Same,
    /// Same game and update, other add-on content: allowed, logged.
    DlcDiffers,
    /// Another game or another update: left out of scans.
    Mismatch(String),
}

pub fn compare(mine: &GameVersion, theirs: &GameVersion) -> Verdict {
    if mine.title != theirs.title {
        return Verdict::Mismatch(format!("another game ({:016x})", theirs.title));
    }
    if let (Some(a), Some(b)) = (mine.version, theirs.version)
        && a != b
    {
        return Verdict::Mismatch(format!("update version {b} (this one runs {a})"));
    }
    if mine.dlc != theirs.dlc {
        return Verdict::DlcDiffers;
    }
    Verdict::Same
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_verdicts() {
        let me = GameVersion {
            title: 0x0100_6F80_0232_6000,
            version: Some(0x22_0000),
            dlc: vec![0x0100_6F80_0232_712C],
        };
        let p = encode(&me, false);
        assert_eq!(&p[..4], b"HPL1");
        let (back, reply) = decode(&p).unwrap();
        assert_eq!(back, me);
        assert!(!reply);
        assert!(decode(&encode(&me, true)).unwrap().1);
        assert_eq!(compare(&me, &back), Verdict::Same);
        let other_update = GameVersion {
            version: Some(0x10_0000),
            ..me.clone()
        };
        assert!(matches!(compare(&me, &other_update), Verdict::Mismatch(_)));
        let no_dlc = GameVersion { dlc: vec![], ..me.clone() };
        assert_eq!(compare(&me, &no_dlc), Verdict::DlcDiffers);
        let other_game = GameVersion { title: 1, ..me.clone() };
        assert!(matches!(compare(&me, &other_game), Verdict::Mismatch(_)));
        assert!(decode(b"HPL1\xff\xff{").is_none());
        assert!(decode(&[0x00, 0x14, 0x45, 0x11, 0, 0, 0, 0, 0, 0, 0, 0]).is_none());
    }
}
