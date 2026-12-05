//! ldn_mitm's LAN protocol, reimplemented from its description (no code
//! taken: ldn_mitm is GPLv2; Project Dodo, MIT, documents the same wire
//! format in `runtime/src/ldn_net.h`). Every message is a 12-byte header
//! and a body:
//!
//! | offset | size | field |
//! |---|---|---|
//! | 0 | 4 | magic 0x11451400 |
//! | 4 | 1 | type: Scan 0, ScanResp 1, Connect 2, SyncNetwork 3 |
//! | 5 | 1 | compressed (0/1) |
//! | 6 | 2 | body length as sent |
//! | 8 | 2 | body length decompressed |
//! | 10 | 2 | reserved |
//!
//! A compressed body replaces each run of zeros by a zero byte and how many
//! more zeros follow (so `00 02` is three zeros). Homeport sends bodies
//! uncompressed and accepts both.

pub const MAGIC: u32 = 0x1145_1400;
pub const HEADER: usize = 12;
/// Largest message (header and body) accepted.
pub const MAX_PACKET: usize = 2048;
pub const PORT: u16 = 11452;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Scan = 0,
    ScanResp = 1,
    Connect = 2,
    SyncNetwork = 3,
}

impl Kind {
    fn from_u8(v: u8) -> Option<Kind> {
        Some(match v {
            0 => Kind::Scan,
            1 => Kind::ScanResp,
            2 => Kind::Connect,
            3 => Kind::SyncNetwork,
            _ => return None,
        })
    }
}

/// A whole message, uncompressed.
pub fn encode(kind: Kind, body: &[u8]) -> Vec<u8> {
    let mut p = Vec::with_capacity(HEADER + body.len());
    p.extend_from_slice(&MAGIC.to_le_bytes());
    p.push(kind as u8);
    p.push(0);
    p.extend_from_slice(&(body.len() as u16).to_le_bytes());
    p.extend_from_slice(&0u16.to_le_bytes());
    p.extend_from_slice(&[0, 0]);
    p.extend_from_slice(body);
    p
}

/// The zero-run compression (for tests and completeness: Homeport sends
/// uncompressed bodies).
pub fn compress(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut i = 0;
    while i < data.len() {
        if data[i] != 0 {
            out.push(data[i]);
            i += 1;
            continue;
        }
        let mut run = 1;
        while i + run < data.len() && data[i + run] == 0 && run < 256 {
            run += 1;
        }
        out.push(0);
        out.push((run - 1) as u8);
        i += run;
    }
    out
}

/// Undoes [`compress`]; None for a truncated run or a result that is not
/// `want` bytes long (or longer than a packet).
pub fn decompress(data: &[u8], want: usize) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(want);
    let mut i = 0;
    while i < data.len() {
        let c = data[i];
        i += 1;
        out.push(c);
        if c == 0 {
            let n = *data.get(i)? as usize;
            i += 1;
            out.resize(out.len() + n, 0);
        }
        if out.len() > MAX_PACKET {
            return None;
        }
    }
    (out.len() == want).then_some(out)
}

/// A message's type and body, from a datagram or a stream; None for a bad
/// magic, an unknown type, a short or oversize message or bad compression.
/// The second value is the message's whole length.
pub fn decode(p: &[u8]) -> Option<(Kind, Vec<u8>, usize)> {
    if p.len() < HEADER {
        return None;
    }
    if u32::from_le_bytes(p[0..4].try_into().unwrap()) != MAGIC {
        return None;
    }
    let kind = Kind::from_u8(p[4])?;
    let len = u16::from_le_bytes([p[6], p[7]]) as usize;
    if HEADER + len > MAX_PACKET || p.len() < HEADER + len {
        return None;
    }
    let raw = &p[HEADER..HEADER + len];
    let body = if p[5] != 0 {
        decompress(raw, u16::from_le_bytes([p[8], p[9]]) as usize)?
    } else {
        raw.to_vec()
    };
    Some((kind, body, HEADER + len))
}

/// Reassembles messages from a TCP stream.
#[derive(Default)]
pub struct Stream {
    buf: Vec<u8>,
}

/// What [`Stream::next`] found.
#[derive(Debug, PartialEq, Eq)]
pub enum Next {
    Message(Kind, Vec<u8>),
    /// More bytes needed.
    Incomplete,
    /// The stream is not this protocol (bad magic, oversize): close it.
    Invalid,
}

impl Stream {
    pub fn push(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
    }
    pub fn next_message(&mut self) -> Next {
        if self.buf.len() < HEADER {
            return Next::Incomplete;
        }
        let len = u16::from_le_bytes([self.buf[6], self.buf[7]]) as usize;
        if u32::from_le_bytes(self.buf[0..4].try_into().unwrap()) != MAGIC || HEADER + len > MAX_PACKET {
            return Next::Invalid;
        }
        if self.buf.len() < HEADER + len {
            return Next::Incomplete;
        }
        let r = decode(&self.buf[..HEADER + len]);
        self.buf.drain(..HEADER + len);
        match r {
            Some((k, body, _)) => Next::Message(k, body),
            None => Next::Invalid,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_round_trip() {
        let p = encode(Kind::SyncNetwork, &[1, 2, 3]);
        assert_eq!(&p[..12], &[0x00, 0x14, 0x45, 0x11, 3, 0, 3, 0, 0, 0, 0, 0]);
        assert_eq!(decode(&p), Some((Kind::SyncNetwork, vec![1, 2, 3], 15)));
        let scan = encode(Kind::Scan, &[]);
        assert_eq!(scan.len(), 12);
        assert_eq!(decode(&scan).map(|d| d.0), Some(Kind::Scan));
    }

    #[test]
    fn rejects_bad_messages() {
        let mut p = encode(Kind::Connect, &[0; 0x40]);
        assert!(decode(&p[..50]).is_none(), "truncated");
        p[0] ^= 1;
        assert!(decode(&p).is_none(), "bad magic");
        let mut big = encode(Kind::ScanResp, &[]);
        big[6..8].copy_from_slice(&(MAX_PACKET as u16).to_le_bytes());
        big.resize(MAX_PACKET + HEADER, 0);
        assert!(decode(&big).is_none(), "oversize");
        let mut t = encode(Kind::Scan, &[]);
        t[4] = 9;
        assert!(decode(&t).is_none(), "unknown type");
    }

    #[test]
    fn compression_vectors() {
        assert_eq!(compress(&[0, 0, 0]), vec![0, 2]);
        assert_eq!(decompress(&[0, 2], 3), Some(vec![0, 0, 0]));
        assert_eq!(compress(&[0; 256]), vec![0, 255]);
        assert_eq!(compress(&[0; 257]), vec![0, 255, 0, 0]);
        assert_eq!(decompress(&[0, 255], 256), Some(vec![0; 256]));
        assert_eq!(compress(&[5, 0]), vec![5, 0, 0]);
        assert_eq!(decompress(&[5, 0, 0], 2), Some(vec![5, 0]));
        assert_eq!(decompress(&[5, 0], 2), None, "truncated count byte");
        assert_eq!(decompress(&[0, 2], 4), None, "wrong length");
        let data: Vec<u8> = (0..0x480).map(|i| if i % 7 == 0 { i as u8 } else { 0 }).collect();
        assert_eq!(decompress(&compress(&data), data.len()), Some(data.clone()));
        // A compressed message decodes to its plain body.
        let c = compress(&data);
        let mut p = encode(Kind::ScanResp, &c);
        p[5] = 1;
        p[8..10].copy_from_slice(&(data.len() as u16).to_le_bytes());
        assert_eq!(decode(&p).unwrap().1, data);
    }

    #[test]
    fn stream_reassembly() {
        let a = encode(Kind::Connect, &[7; 0x40]);
        let b = encode(Kind::SyncNetwork, &[8; 0x480]);
        let mut s = Stream::default();
        s.push(&a[..5]);
        assert_eq!(s.next_message(), Next::Incomplete);
        s.push(&a[5..]);
        s.push(&b[..100]);
        assert_eq!(s.next_message(), Next::Message(Kind::Connect, vec![7; 0x40]));
        assert_eq!(s.next_message(), Next::Incomplete);
        s.push(&b[100..]);
        s.push(&a);
        assert_eq!(s.next_message(), Next::Message(Kind::SyncNetwork, vec![8; 0x480]));
        assert_eq!(s.next_message(), Next::Message(Kind::Connect, vec![7; 0x40]));
        let mut bad = Stream::default();
        bad.push(b"GET / HTTP/1.1\r\n");
        assert_eq!(bad.next_message(), Next::Invalid);
    }
}
