use crate::{Result, invalid};
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ticket {
    pub encrypted_title_key: [u8; 16],
    pub rights_id: [u8; 16],
    pub master_key_revision: u8,
}
pub fn parse(bytes: &[u8]) -> Result<Ticket> {
    let raw: [u8; 4] = bytes
        .get(0..4)
        .ok_or_else(|| invalid("ticket", "truncated signature type"))?
        .try_into()
        .unwrap();
    // Little-endian in real tickets (04 00 01 00 is RSA-2048/SHA-256);
    // big-endian accepted too.
    let sig = match u32::from_le_bytes(raw) {
        x if (0x010000..=0x010006).contains(&x) => x,
        _ => u32::from_be_bytes(raw),
    };
    let body = match sig {
        0x010000 | 0x010003 => 0x240,
        0x010001 | 0x010004 => 0x140,
        0x010002 | 0x010005 => 0x80,
        0x010006 => 0x40,
        x => {
            return Err(invalid("ticket", format!("unknown signature type 0x{x:08x}")));
        }
    };
    // The body: issuer, title key block, ..., rights ID at 0x160 (0x180 bytes).
    let d = bytes.get(body..body + 0x180).ok_or_else(|| invalid("ticket", "truncated body"))?;
    if d[0x141] != 0 {
        return Err(crate::Error::Unsupported("personalized ticket (console private RSA key required)".into()));
    }
    Ok(Ticket {
        encrypted_title_key: d[0x40..0x50].try_into().unwrap(),
        rights_id: d[0x160..0x170].try_into().unwrap(),
        master_key_revision: d[0x145],
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn common_and_personalized() {
        let mut b = vec![0u8; 0x400];
        b[..4].copy_from_slice(&0x010004u32.to_be_bytes());
        b[0x180..0x190].copy_from_slice(&[7; 16]);
        b[0x2a0..0x2b0].copy_from_slice(&[9; 16]);
        assert_eq!(parse(&b).unwrap().rights_id, [9; 16]);
        b[0x281] = 1;
        assert!(parse(&b).unwrap_err().to_string().contains("personalized"));
    }
    #[test]
    fn real_layout_little_endian() {
        // A dumped ticket: 0x2c0 bytes, signature type 04 00 01 00.
        let mut b = vec![0u8; 0x2c0];
        b[..4].copy_from_slice(&0x010004u32.to_le_bytes());
        b[0x180..0x190].copy_from_slice(&[7; 16]);
        b[0x2a0..0x2b0].copy_from_slice(&[9; 16]);
        let t = parse(&b).unwrap();
        assert_eq!((t.rights_id, t.encrypted_title_key), ([9; 16], [7; 16]));
    }
}
