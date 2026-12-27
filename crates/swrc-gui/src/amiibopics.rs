//! Pictures of the player's own amiibo from AmiiboAPI (the community
//! amiibo database by N3evin), fetched when the amiibo page opens, for the
//! figures in the player's folder only, and kept in Homeport's settings
//! folder so later views work offline. Homeport never ships them.
//!
//! AmiiboAPI's web service (amiiboapi.com/api) was switched off when the
//! project was archived, so the picture comes straight from its picture
//! collection on GitHub, where every figure's picture is named after its
//! amiibo id: the address Ryujinx's amiibo window gets from the database.
//! Names come from Homeport's own table (swrc-formats), not the network.
//!
//! What is sent: an HTTPS GET with the amiibo's id (which character it is,
//! the same for every copy of that toy) and the user agent "Homeport".
//! Nothing about the player, their dump or their keys. Off (the amiibo
//! page's "Show amiibo pictures") means no network at all.

use std::path::{Path, PathBuf};

use crate::sgdb::Fetch;

/// What AmiiboAPI says about a figure, kept beside its picture.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Known {
    pub name: Option<String>,
    pub series: Option<String>,
    pub picture: Option<PathBuf>,
}

/// The cache: `amiibo_pictures` in Homeport's settings folder.
pub fn cache_dir() -> Option<PathBuf> {
    swrc_profiles::config_dir().map(|d| d.join("amiibo_pictures"))
}

fn id_hex(id: u64) -> String {
    format!("{id:016x}")
}

/// What the cache has for a figure (None: never asked).
pub fn cached(dir: &Path, id: u64) -> Option<Known> {
    let text = std::fs::read_to_string(dir.join(format!("{}.json", id_hex(id)))).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).filter(|x| !x.trim().is_empty()).map(str::to_owned);
    let picture = dir.join(format!("{}.png", id_hex(id)));
    Some(Known { name: s("name"), series: s("amiiboSeries"), picture: picture.is_file().then_some(picture) })
}

/// Where a figure's picture is: AmiiboAPI's picture collection, by id
/// (head and tail).
pub fn picture_url(id: u64) -> String {
    format!("https://raw.githubusercontent.com/N3evin/AmiiboAPI/master/images/icon_{:08x}-{:08x}.png", id >> 32, id & 0xFFFF_FFFF)
}

/// "There is no such picture" (the collection doesn't have this figure),
/// as opposed to no network.
fn not_there(e: &str) -> bool {
    e.contains("404")
}

/// Fetches one figure's picture and keeps it in `dir`. A figure the
/// collection doesn't have is kept as known-unknown, so it isn't asked
/// again; no network (or anything that isn't a picture) keeps nothing, so
/// it is asked again another time.
pub fn fetch(f: &dyn Fetch, dir: &Path, id: u64) -> Result<Known, String> {
    let got = match f.get(&picture_url(id), None) {
        Ok(bytes) => Some(bytes),
        Err(e) if not_there(&e) => None,
        Err(e) => return Err(e),
    };
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    if let Some(bytes) = got {
        // Kept only when it is a picture (a PNG, as AmiiboAPI's are).
        let img = image::load_from_memory(&bytes).map_err(|e| format!("the picture didn't open ({e})"))?;
        let picture = dir.join(format!("{}.png", id_hex(id)));
        crate::figure::small(img).save_with_format(&picture, image::ImageFormat::Png).map_err(|e| e.to_string())?;
    }
    // The note beside it: "asked" (a name here, from an older Homeport or
    // the player, is still read).
    std::fs::write(dir.join(format!("{}.json", id_hex(id))), "{}").map_err(|e| e.to_string())?;
    Ok(cached(dir, id).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// AmiiboAPI as a test answers: canned replies, and what was asked.
    struct Fake {
        replies: Vec<(String, Vec<u8>)>,
        asked: RefCell<Vec<String>>,
    }

    impl Fetch for Fake {
        fn get(&self, url: &str, key: Option<&str>) -> Result<Vec<u8>, String> {
            assert!(key.is_none(), "no key is ever sent");
            self.asked.borrow_mut().push(url.to_owned());
            self.replies.iter().find(|(u, _)| u == url).map(|r| r.1.clone()).ok_or_else(|| "404".to_owned())
        }
    }

    fn png() -> Vec<u8> {
        // A made-up picture: a teal square.
        let mut b = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(24, 32, image::Rgba([46, 196, 182, 255])).write_to(&mut b, image::ImageFormat::Png).unwrap();
        b.into_inner()
    }

    #[test]
    fn asks_by_id_and_keeps_the_picture() {
        let dir = std::env::temp_dir().join(format!("homeport-amiibopics-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let id = 0x0180_0000_0102_0502;
        assert_eq!(picture_url(id), "https://raw.githubusercontent.com/N3evin/AmiiboAPI/master/images/icon_01800000-01020502.png");
        let f = Fake { replies: vec![(picture_url(id), png())], asked: RefCell::new(Vec::new()) };
        assert_eq!(cached(&dir, id), None);
        let k = fetch(&f, &dir, id).unwrap();
        assert_eq!(image::open(k.picture.as_ref().unwrap()).unwrap().width(), 24);
        assert_eq!(cached(&dir, id), Some(k));
        assert_eq!(*f.asked.borrow(), vec![picture_url(id)]);
        // A name kept beside the picture is read.
        std::fs::write(dir.join(format!("{id:016x}.json")), r#"{"name":"Test Villager","amiiboSeries":"Animal Crossing"}"#).unwrap();
        let k = cached(&dir, id).unwrap();
        assert_eq!((k.name.as_deref(), k.series.as_deref()), (Some("Test Villager"), Some("Animal Crossing")));
        // A figure the collection doesn't have is kept as asked, with
        // nothing.
        let none = 0x0fff_0000_0000_0002;
        let f = Fake { replies: vec![], asked: RefCell::new(Vec::new()) };
        assert_eq!(fetch(&f, &dir, none).unwrap(), Known::default());
        assert_eq!(cached(&dir, none), Some(Known::default()));
        assert!(not_there("curl: (22) The requested URL returned error: 404"));
        // Not a picture, or no network: nothing kept, asked again another
        // time.
        let bad = 0x0eee_0000_0000_0002;
        let f = Fake { replies: vec![(picture_url(bad), b"<html>".to_vec())], asked: RefCell::new(Vec::new()) };
        assert!(fetch(&f, &dir, bad).is_err());
        assert_eq!(cached(&dir, bad), None);
        struct Offline;
        impl Fetch for Offline {
            fn get(&self, _: &str, _: Option<&str>) -> Result<Vec<u8>, String> {
                Err("curl: (6) Could not resolve host".into())
            }
        }
        assert!(fetch(&Offline, &dir, bad).is_err());
        assert_eq!(cached(&dir, bad), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// By hand only (it goes online): fetches Blathers' picture (figure
    /// 0192000002470502) from the real AmiiboAPI collection with curl, as
    /// Homeport does, and asks for a figure that doesn't exist, into
    /// AMIIBO_REAL_CACHE=<folder> (never the repo).
    #[test]
    #[ignore]
    fn real_amiiboapi() {
        let dir = PathBuf::from(std::env::var_os("AMIIBO_REAL_CACHE").expect("AMIIBO_REAL_CACHE=folder"));
        let k = fetch(&crate::sgdb::Curl, &dir, 0x0192_0000_0247_0502).unwrap();
        println!("{k:?}");
        assert!(k.picture.is_some());
        let none = 0x0fff_0000_0000_0002;
        assert_eq!(fetch(&crate::sgdb::Curl, &dir, none).unwrap(), Known::default());
        assert_eq!(cached(&dir, none), Some(Known::default()));
    }
}
