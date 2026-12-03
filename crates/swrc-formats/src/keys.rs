use crate::{Error, Result, invalid};
use std::{collections::HashMap, fs, path::Path};

#[derive(Clone, Debug, Default)]
pub struct KeySet {
    values: HashMap<String, Vec<u8>>,
    title_keys: HashMap<[u8; 16], [u8; 16]>,
}

impl KeySet {
    pub fn from_prod_file(path: &Path) -> Result<Self> {
        Self::parse_prod(&fs::read_to_string(path)?)
    }
    pub fn parse_prod(text: &str) -> Result<Self> {
        let mut set = Self::default();
        for (i, raw) in text.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
                continue;
            }
            let (name, value) = line.split_once('=').ok_or_else(|| invalid("keys file", format!("line {} has no '='", i + 1)))?;
            let bytes = hex::decode(value.trim()).map_err(|e| invalid("keys file", format!("line {} has invalid hex: {e}", i + 1)))?;
            set.values.insert(name.trim().to_ascii_lowercase(), bytes);
        }
        Ok(set)
    }
    pub fn add_title_keys_file(&mut self, path: &Path) -> Result<()> {
        self.add_title_keys(&fs::read_to_string(path)?)
    }
    pub fn add_title_keys(&mut self, text: &str) -> Result<()> {
        for (i, raw) in text.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
                continue;
            }
            let (rights, key) = line
                .split_once('=')
                .ok_or_else(|| invalid("title.keys", format!("line {} has no '='", i + 1)))?;
            let rights: [u8; 16] = hex::decode(rights.trim())
                .map_err(|e| invalid("title.keys", e.to_string()))?
                .try_into()
                .map_err(|_| invalid("title.keys", "rights id must be 16 bytes"))?;
            let key: [u8; 16] = hex::decode(key.trim())
                .map_err(|e| invalid("title.keys", e.to_string()))?
                .try_into()
                .map_err(|_| invalid("title.keys", "title key must be 16 bytes"))?;
            self.title_keys.insert(rights, key);
        }
        Ok(())
    }
    pub fn get<const N: usize>(&self, name: &str) -> Result<[u8; N]> {
        let bytes = self.values.get(&name.to_ascii_lowercase()).ok_or_else(|| Error::MissingKey(name.into()))?;
        bytes
            .as_slice()
            .try_into()
            .map_err(|_| invalid("keys file", format!("`{name}` must be {N} bytes, got {}", bytes.len())))
    }
    pub fn title_key(&self, rights_id: &[u8; 16]) -> Option<[u8; 16]> {
        self.title_keys.get(rights_id).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_comments_case_and_title_keys() {
        let mut k = KeySet::parse_prod("# x\nHEADER_KEY = 00010203\n; y\n").unwrap();
        assert_eq!(k.get::<4>("header_key").unwrap(), [0, 1, 2, 3]);
        k.add_title_keys("00112233445566778899aabbccddeeff = ffeeddccbbaa99887766554433221100").unwrap();
        assert_eq!(
            k.title_key(&hex::decode("00112233445566778899aabbccddeeff").unwrap().try_into().unwrap())
                .unwrap()[0],
            0xff
        );
    }
}
