//! HIPC message framing with CMIF and TIPC payloads (switchbrew "IPC_Marshalling").

use crate::result;

pub const MSG_SIZE: usize = 0x100;
const SFCI: u32 = 0x4943_4653;
const SFCO: u32 = 0x4F43_4653;

pub mod ty {
    pub const CLOSE: u16 = 2;
    pub const REQUEST: u16 = 4;
    pub const CONTROL: u16 = 5;
    pub const REQUEST_WITH_CONTEXT: u16 = 6;
    pub const CONTROL_WITH_CONTEXT: u16 = 7;
    /// TIPC messages use `16 + command id` as the type.
    pub const TIPC_BASE: u16 = 16;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Buffer {
    pub addr: u64,
    pub size: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DomainHeader {
    /// 1 = send message, 2 = close object.
    pub kind: u8,
    pub object_id: u32,
}

#[derive(Clone, Debug, Default)]
pub struct Request {
    pub ty: u16,
    pub pid: Option<u64>,
    pub copy_handles: Vec<u32>,
    pub move_handles: Vec<u32>,
    pub x: Vec<Buffer>,
    pub a: Vec<Buffer>,
    pub b: Vec<Buffer>,
    pub w: Vec<Buffer>,
    pub c: Vec<Buffer>,
    pub domain: Option<DomainHeader>,
    pub domain_objects: Vec<u32>,
    pub cmd: u32,
    /// Command arguments (after the SFCI header, or the raw TIPC payload).
    pub args: Vec<u8>,
}

fn rd32(b: &[u8], o: usize) -> Result<u32, u32> {
    b.get(o..o + 4)
        .map(|s| u32::from_le_bytes(s.try_into().unwrap()))
        .ok_or(result::SF_INVALID_HEADER)
}

impl Request {
    pub fn is_tipc(&self) -> bool {
        self.ty >= ty::TIPC_BASE
    }
    pub fn arg_u32(&self, off: usize) -> u32 {
        self.args.get(off..off + 4).map(|s| u32::from_le_bytes(s.try_into().unwrap())).unwrap_or(0)
    }
    pub fn arg_u64(&self, off: usize) -> u64 {
        self.args.get(off..off + 8).map(|s| u64::from_le_bytes(s.try_into().unwrap())).unwrap_or(0)
    }
    /// The i-th input buffer: an A descriptor when non-empty, else the X descriptor.
    pub fn in_buffer(&self, i: usize) -> Option<Buffer> {
        match self.a.get(i) {
            Some(a) if a.size > 0 => Some(*a),
            _ => self.x.get(i).copied().or_else(|| self.a.get(i).copied()),
        }
    }
    /// The i-th output buffer: a B descriptor when non-empty, else the C descriptor.
    pub fn out_buffer(&self, i: usize) -> Option<Buffer> {
        match self.b.get(i) {
            Some(b) if b.size > 0 => Some(*b),
            _ => self.c.get(i).copied().or_else(|| self.b.get(i).copied()),
        }
    }
}

/// Parses a request. `domain` says whether the target session is a domain.
pub fn parse(msg: &[u8], domain: bool) -> Result<Request, u32> {
    let w0 = rd32(msg, 0)?;
    let w1 = rd32(msg, 4)?;
    let mut r = Request {
        ty: (w0 & 0xffff) as u16,
        ..Default::default()
    };
    let (nx, na, nb, nw) = ((w0 >> 16) & 0xf, (w0 >> 20) & 0xf, (w0 >> 24) & 0xf, (w0 >> 28) & 0xf);
    let raw_words = (w1 & 0x3ff) as usize;
    let c_flags = (w1 >> 10) & 0xf;
    let mut off = 8;
    if w1 >> 31 == 1 {
        let hd = rd32(msg, off)?;
        off += 4;
        if hd & 1 == 1 {
            r.pid = Some(rd32(msg, off)? as u64 | ((rd32(msg, off + 4)? as u64) << 32));
            off += 8;
        }
        for _ in 0..((hd >> 1) & 0xf) {
            r.copy_handles.push(rd32(msg, off)?);
            off += 4;
        }
        for _ in 0..((hd >> 5) & 0xf) {
            r.move_handles.push(rd32(msg, off)?);
            off += 4;
        }
    }
    for _ in 0..nx {
        let d0 = rd32(msg, off)? as u64;
        let lo = rd32(msg, off + 4)? as u64;
        let addr = lo | (((d0 >> 12) & 0xf) << 32) | (((d0 >> 6) & 0x7) << 36);
        r.x.push(Buffer { addr, size: d0 >> 16 });
        off += 8;
    }
    for i in 0..(na + nb + nw) {
        let size_lo = rd32(msg, off)? as u64;
        let addr_lo = rd32(msg, off + 4)? as u64;
        let d2 = rd32(msg, off + 8)? as u64;
        let addr = addr_lo | (((d2 >> 28) & 0xf) << 32) | (((d2 >> 2) & 0x7) << 36);
        let size = size_lo | (((d2 >> 24) & 0xf) << 32);
        let b = Buffer { addr, size };
        if i < na {
            r.a.push(b)
        } else if i < na + nb {
            r.b.push(b)
        } else {
            r.w.push(b)
        }
        off += 12;
    }
    let raw_start = off;
    let raw_end = raw_start + raw_words * 4;
    if raw_end > msg.len() {
        return Err(result::SF_INVALID_HEADER);
    }
    // C descriptors follow the raw data.
    let nc = match c_flags {
        0 | 1 => 0,
        2 => 1,
        n => n - 2,
    };
    let mut coff = raw_end;
    for _ in 0..nc {
        let lo = rd32(msg, coff)? as u64;
        let d1 = rd32(msg, coff + 4)? as u64;
        r.c.push(Buffer {
            addr: lo | ((d1 & 0xffff) << 32),
            size: d1 >> 16,
        });
        coff += 8;
    }
    if r.is_tipc() {
        r.cmd = (r.ty - ty::TIPC_BASE) as u32;
        r.args = msg[raw_start..raw_end].to_vec();
        return Ok(r);
    }
    if !matches!(r.ty, ty::REQUEST | ty::CONTROL | ty::REQUEST_WITH_CONTEXT | ty::CONTROL_WITH_CONTEXT) {
        return Ok(r);
    }
    let mut p = (raw_start + 15) & !15;
    let is_request = matches!(r.ty, ty::REQUEST | ty::REQUEST_WITH_CONTEXT);
    let mut payload_end = raw_end;
    if domain && is_request {
        let kind = *msg.get(p).ok_or(result::SF_INVALID_HEADER)?;
        let n_in = *msg.get(p + 1).ok_or(result::SF_INVALID_HEADER)? as usize;
        let len = u16::from_le_bytes([msg[p + 2], msg[p + 3]]) as usize;
        let object_id = rd32(msg, p + 4)?;
        r.domain = Some(DomainHeader { kind, object_id });
        p += 16;
        payload_end = (p + len).min(raw_end);
        for i in 0..n_in {
            r.domain_objects.push(rd32(msg, p + len + i * 4)?);
        }
        if kind == 2 {
            return Ok(r);
        }
    }
    if rd32(msg, p)? != SFCI {
        return Err(result::SF_INVALID_HEADER);
    }
    r.cmd = rd32(msg, p + 8)?;
    r.args = msg.get(p + 16..payload_end.max(p + 16)).unwrap_or(&[]).to_vec();
    Ok(r)
}

#[derive(Clone, Debug, Default)]
pub struct Response {
    pub result: u32,
    pub data: Vec<u8>,
    pub copy_handles: Vec<u32>,
    pub move_handles: Vec<u32>,
    /// Domain object ids returned to a domain session.
    pub out_objects: Vec<u32>,
}

/// Serialises a response into `msg` (CMIF, optionally domain-framed, or TIPC).
pub fn write_response(msg: &mut [u8], resp: &Response, domain: bool, tipc: bool) -> Result<(), u32> {
    let mut out = vec![0u8; 8];
    let has_handles = !resp.copy_handles.is_empty() || !resp.move_handles.is_empty();
    if has_handles {
        let hd = ((resp.copy_handles.len() as u32) << 1) | ((resp.move_handles.len() as u32) << 5);
        out.extend_from_slice(&hd.to_le_bytes());
        for h in resp.copy_handles.iter().chain(&resp.move_handles) {
            out.extend_from_slice(&h.to_le_bytes());
        }
    }
    let raw_start = out.len();
    if tipc {
        out.extend_from_slice(&resp.result.to_le_bytes());
        out.extend_from_slice(&resp.data);
    } else {
        while !out.len().is_multiple_of(16) {
            out.push(0);
        }
        if domain {
            out.extend_from_slice(&(resp.out_objects.len() as u32).to_le_bytes());
            out.extend_from_slice(&[0u8; 12]);
        }
        for w in [SFCO, 0, resp.result, 0] {
            out.extend_from_slice(&w.to_le_bytes());
        }
        out.extend_from_slice(&resp.data);
        if domain {
            for id in &resp.out_objects {
                out.extend_from_slice(&id.to_le_bytes());
            }
        }
    }
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
    let raw_words = (out.len() - raw_start) / 4 + if tipc { 0 } else { 4 };
    if out.len() > msg.len() || raw_words > 0x3ff {
        return Err(result::OUT_OF_RANGE);
    }
    let w1 = raw_words as u32 | if has_handles { 1 << 31 } else { 0 };
    out[4..8].copy_from_slice(&w1.to_le_bytes());
    msg[..out.len()].copy_from_slice(&out);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(m: &mut [u8], o: usize, v: u32) {
        m[o..o + 4].copy_from_slice(&v.to_le_bytes());
    }

    #[test]
    fn parses_request_with_pid_x_and_c() {
        let mut m = [0u8; MSG_SIZE];
        put(&mut m, 0, ty::REQUEST as u32 | (1 << 16));
        put(&mut m, 4, 10 | (2 << 10) | (1 << 31));
        put(&mut m, 8, 1); // send pid
        // x descriptor at 20: size 0x40, addr 0x1_2345_6780
        put(&mut m, 20, (0x40 << 16) | (1 << 12));
        put(&mut m, 24, 0x2345_6780);
        // raw starts at 28; SFCI at 32
        put(&mut m, 32, SFCI);
        put(&mut m, 40, 7);
        put(&mut m, 48, 0xabcd);
        // C descriptor after 10 raw words: 28 + 40 = 68
        put(&mut m, 68, 0x5000);
        put(&mut m, 72, 0x100 << 16);
        let r = parse(&m, false).unwrap();
        assert_eq!(r.cmd, 7);
        assert_eq!(r.pid, Some(0));
        assert_eq!(
            r.x[0],
            Buffer {
                addr: 0x1_2345_6780,
                size: 0x40
            }
        );
        assert_eq!(r.c[0], Buffer { addr: 0x5000, size: 0x100 });
        assert_eq!(r.arg_u32(0), 0xabcd);
    }

    #[test]
    fn response_layout_matches_libnx_expectations() {
        let mut m = [0u8; MSG_SIZE];
        let resp = Response {
            result: 0,
            data: 0x55u32.to_le_bytes().to_vec(),
            move_handles: vec![0x1234],
            ..Default::default()
        };
        write_response(&mut m, &resp, false, false).unwrap();
        assert_eq!(rd32(&m, 4).unwrap() >> 31, 1);
        assert_eq!(rd32(&m, 8).unwrap(), 1 << 5);
        assert_eq!(rd32(&m, 12).unwrap(), 0x1234);
        assert_eq!(rd32(&m, 16).unwrap(), SFCO);
        assert_eq!(rd32(&m, 24).unwrap(), 0);
        assert_eq!(rd32(&m, 32).unwrap(), 0x55);
    }

    #[test]
    fn tipc_roundtrip() {
        let mut m = [0u8; MSG_SIZE];
        put(&mut m, 0, ty::TIPC_BASE as u32 + 1);
        put(&mut m, 4, 2);
        m[8..16].copy_from_slice(b"set:sys\0");
        let r = parse(&m, false).unwrap();
        assert!(r.is_tipc());
        assert_eq!(r.cmd, 1);
        assert_eq!(&r.args, b"set:sys\0");
        write_response(
            &mut m,
            &Response {
                result: 5,
                ..Default::default()
            },
            false,
            true,
        )
        .unwrap();
        assert_eq!(rd32(&m, 8).unwrap(), 5);
    }
}
