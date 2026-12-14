//! NEX's little-endian data encoding (strings, buffers, lists, structures).

#[derive(Default)]
pub struct Out(pub Vec<u8>);

impl Out {
    pub fn u8(&mut self, v: u8) -> &mut Self {
        self.0.push(v);
        self
    }
    pub fn u16(&mut self, v: u16) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    pub fn u32(&mut self, v: u32) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    pub fn u64(&mut self, v: u64) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    pub fn bool(&mut self, v: bool) -> &mut Self {
        self.u8(v as u8)
    }
    pub fn bytes(&mut self, v: &[u8]) -> &mut Self {
        self.0.extend_from_slice(v);
        self
    }
    /// String: u16 length including the NUL, then the text and a NUL.
    pub fn string(&mut self, s: &str) -> &mut Self {
        self.u16(s.len() as u16 + 1);
        self.bytes(s.as_bytes()).u8(0)
    }
    /// Buffer: u32 length, then the bytes.
    pub fn buffer(&mut self, b: &[u8]) -> &mut Self {
        self.u32(b.len() as u32);
        self.bytes(b)
    }
    pub fn qbuffer(&mut self, b: &[u8]) -> &mut Self {
        self.u16(b.len() as u16);
        self.bytes(b)
    }
    /// A structure with its version header (NEX 3.5+): version, length.
    pub fn structure(&mut self, version: u8, body: &Out) -> &mut Self {
        self.u8(version).u32(body.0.len() as u32);
        self.bytes(&body.0)
    }
    /// An AnyDataHolder: type name, then the object twice-sized.
    pub fn any(&mut self, name: &str, body: &Out) -> &mut Self {
        self.string(name);
        self.u32(body.0.len() as u32 + 4).u32(body.0.len() as u32);
        self.bytes(&body.0)
    }
}

pub struct In<'a> {
    pub data: &'a [u8],
    pub pos: usize,
}

impl<'a> In<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        In { data, pos: 0 }
    }
    pub fn left(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }
    pub fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let s = self.data.get(self.pos..self.pos + n)?;
        self.pos += n;
        Some(s)
    }
    pub fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }
    pub fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|b| u16::from_le_bytes([b[0], b[1]]))
    }
    pub fn u32(&mut self) -> Option<u32> {
        self.take(4).map(|b| u32::from_le_bytes(b.try_into().unwrap()))
    }
    pub fn u64(&mut self) -> Option<u64> {
        self.take(8).map(|b| u64::from_le_bytes(b.try_into().unwrap()))
    }
    pub fn string(&mut self) -> Option<String> {
        let n = self.u16()? as usize;
        let b = self.take(n)?;
        Some(String::from_utf8_lossy(b.strip_suffix(&[0]).unwrap_or(b)).into_owned())
    }
    pub fn buffer(&mut self) -> Option<&'a [u8]> {
        let n = self.u32()? as usize;
        self.take(n)
    }
    pub fn qbuffer(&mut self) -> Option<&'a [u8]> {
        let n = self.u16()? as usize;
        self.take(n)
    }
    /// A structure's version and body.
    pub fn structure(&mut self) -> Option<(u8, &'a [u8])> {
        let v = self.u8()?;
        let n = self.u32()? as usize;
        Some((v, self.take(n)?))
    }
    /// An AnyDataHolder's type name and object.
    pub fn any(&mut self) -> Option<(String, &'a [u8])> {
        let name = self.string()?;
        let _ = self.u32()?;
        let n = self.u32()? as usize;
        Some((name, self.take(n)?))
    }
}

/// NEX's DateTime bit fields from a Unix time (UTC).
pub fn datetime(unix: i64) -> u64 {
    let days = unix.div_euclid(86400);
    let secs = unix.rem_euclid(86400) as u64;
    // Civil date from days (Howard Hinnant's algorithm).
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u64;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u64;
    let y = (yoe + era * 400 + if m <= 2 { 1 } else { 0 }) as u64;
    (y << 26) | (m << 22) | (d << 17) | ((secs / 3600) << 12) | ((secs / 60 % 60) << 6) | (secs % 60)
}

pub fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn datetime_fields() {
        // 2026-12-10 23:06:14 UTC
        let v = datetime(1796943974);
        assert_eq!(v >> 26, 2026);
        assert_eq!((v >> 22) & 0xf, 12);
        assert_eq!((v >> 17) & 0x1f, 10);
        assert_eq!((v >> 12) & 0x1f, 23);
    }

    #[test]
    fn strings_round_trip() {
        let mut o = Out::default();
        o.string("hi").buffer(&[1, 2]).u64(7);
        let mut i = In::new(&o.0);
        assert_eq!(i.string().as_deref(), Some("hi"));
        assert_eq!(i.buffer(), Some(&[1u8, 2][..]));
        assert_eq!(i.u64(), Some(7));
    }
}
