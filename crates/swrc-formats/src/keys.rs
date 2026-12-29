use crate::{Error, Result, invalid};
use std::{collections::HashMap, fs, path::Path};

#[derive(Clone, Debug, Default)]
pub struct KeySet {
    values: HashMap<String, Vec<u8>>,
    title_keys: HashMap<[u8; 16], [u8; 16]>,
}

impl KeySet {
    pub fn from_prod_file(path: &Path) -> Result<Self> {
        let mut set = Self::parse_prod(&fs::read_to_string(path)?)?;
        set.derive_missing();
        Ok(set)
    }
    /// Takes the keys `other` has and this set doesn't (another prod.keys of
    /// the same player, such as the one an emulator keeps beside its
    /// firmware). Every console's keys are the same, so a name both have
    /// holds the same value; this set's own value stays.
    pub fn fill_missing(&mut self, other: &KeySet) {
        for (name, value) in &other.values {
            self.values.entry(name.clone()).or_insert_with(|| value.clone());
        }
        for (rights, key) in &other.title_keys {
            self.title_keys.entry(*rights).or_insert(*key);
        }
    }
    /// Works out the key area keys and title KEKs a keys file leaves out
    /// but can be made from what it has: a master key of that generation
    /// and the sources (aes_kek_generation_source, aes_key_generation_source,
    /// key_area_key_<kind>_source, titlekek_source), as hactool and the
    /// emulators do. Keys files that list only the master keys of their
    /// newest generations (added by hand after a system update) open newer
    /// games and firmware that way. Keys the file has are never changed.
    pub fn derive_missing(&mut self) {
        let get = |s: &Self, name: &str| s.get::<16>(name).ok();
        let kek_seed = get(self, "aes_kek_generation_source");
        let key_seed = get(self, "aes_key_generation_source");
        let titlekek_source = get(self, "titlekek_source");
        let areas: Vec<(&str, Option<[u8; 16]>)> =
            ["application", "ocean", "system"].iter().map(|k| (*k, get(self, &format!("key_area_key_{k}_source")))).collect();
        for rev in 0..=0xffu8 {
            let Some(master) = get(self, &format!("master_key_{rev:02x}")) else { continue };
            if let Some(src) = titlekek_source {
                let name = format!("titlekek_{rev:02x}");
                if !self.values.contains_key(&name) {
                    self.values.insert(name, decrypt(&master, src).to_vec());
                }
            }
            let (Some(kek_seed), Some(key_seed)) = (kek_seed, key_seed) else { continue };
            for (kind, src) in &areas {
                let Some(src) = src else { continue };
                let name = format!("key_area_key_{kind}_{rev:02x}");
                if !self.values.contains_key(&name) {
                    let kek = decrypt(&master, kek_seed);
                    let src_kek = decrypt(&kek, *src);
                    self.values.insert(name, decrypt(&src_kek, key_seed).to_vec());
                }
            }
        }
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

/// One AES-128-ECB block, decrypted.
fn decrypt(key: &[u8; 16], mut block: [u8; 16]) -> [u8; 16] {
    use aes::Aes128;
    use aes::cipher::{BlockDecrypt, KeyInit, generic_array::GenericArray};
    Aes128::new(GenericArray::from_slice(key)).decrypt_block(GenericArray::from_mut_slice(&mut block));
    block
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

    /// Made-up keys: the derived ones follow hactool's steps (master key ->
    /// KEK from the KEK seed -> source KEK -> key with the key seed).
    #[test]
    fn derives_missing_key_area_keys_and_title_keks() {
        let h = |b: u8| hex::encode([b; 16]);
        let text = format!(
            "master_key_00 = {}\nmaster_key_13 = {}\naes_kek_generation_source = {}\naes_key_generation_source = {}\n\
             key_area_key_system_source = {}\ntitlekek_source = {}\nkey_area_key_system_00 = {}\n",
            h(1), h(2), h(3), h(4), h(5), h(6), h(7)
        );
        let mut k = KeySet::parse_prod(&text).unwrap();
        k.derive_missing();
        // Kept as the file says.
        assert_eq!(k.get::<16>("key_area_key_system_00").unwrap(), [7; 16]);
        let want = decrypt(&decrypt(&decrypt(&[2; 16], [3; 16]), [5; 16]), [4; 16]);
        assert_eq!(k.get::<16>("key_area_key_system_13").unwrap(), want);
        assert_eq!(k.get::<16>("titlekek_13").unwrap(), decrypt(&[2; 16], [6; 16]));
        // No source for these: still missing.
        assert!(k.get::<16>("key_area_key_application_13").is_err());
        assert!(k.get::<16>("master_key_01").is_err());
    }

    #[test]
    fn fill_missing_keeps_own_values() {
        let mut a = KeySet::parse_prod("header_key = 01\nkey_area_key_system_00 = 02\n").unwrap();
        let b = KeySet::parse_prod("header_key = ff\nkey_area_key_system_13 = 03\n").unwrap();
        a.fill_missing(&b);
        assert_eq!(a.get::<1>("header_key").unwrap(), [1]);
        assert_eq!(a.get::<1>("key_area_key_system_13").unwrap(), [3]);
    }

    /// With a real prod.keys (SWRC_TEST_KEYS): the key area keys and title
    /// KEKs worked out from its master keys equal the ones it lists.
    /// Prints only names, never keys.
    #[test]
    #[ignore]
    fn derived_keys_match_a_real_keys_file() {
        let Some(path) = std::env::var_os("SWRC_TEST_KEYS") else { return };
        let full = KeySet::parse_prod(&fs::read_to_string(path).unwrap()).unwrap();
        let mut bare = full.clone();
        bare.values.retain(|n, _| !n.starts_with("key_area_key_") || n.ends_with("_source"));
        bare.values.retain(|n, _| !n.starts_with("titlekek_") || n.ends_with("_source"));
        bare.derive_missing();
        let mut checked = 0;
        for (name, value) in &full.values {
            if (name.starts_with("key_area_key_") || name.starts_with("titlekek_")) && !name.ends_with("_source") {
                assert_eq!(bare.values.get(name), Some(value), "{name}");
                checked += 1;
            }
        }
        println!("{checked} derived keys match");
        assert!(checked > 0);
    }
}
