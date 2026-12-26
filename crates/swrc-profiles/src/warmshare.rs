//! Shared warm-up lists: the pipeline keys players' games built, pooled per
//! game build so that a first visit to an area finds its pipelines already
//! built (see the runtime's `vk::pipeline::warm_list`). On by default
//! since 0.4.0, and the player can turn it off; Homeport's settings hold
//! that and name the server.
//!
//! What a key holds (and so all that is ever sent): the names of the game's
//! translated shaders (`vs_` + 24 hex digits of a hash of the shader's code
//! and translation settings, perhaps `_v` + 8 more for a variant) and the
//! render state the pipeline was built with (vertex attribute layout, colour
//! and depth formats, blending, a few switches), as small numbers. No game
//! content, no file paths, no device names, no times, nothing about the
//! player or the computer. Keys are checked against that shape field by
//! field and written again in one canonical form (`canonical_key`), so
//! nothing else can ride along.
//!
//! Format version 1, JSON:
//!
//! Upload (`POST {server}/warm/v1/{title}/{build}`):
//! ```json
//! { "format": 1, "title": "01008db008c2c000", "build": "A168…DF",
//!   "uploader": "<64 hex digits>", "keys": [ {key}, … ] }
//! ```
//! `uploader` is a random number per install and game (`uploader_id`): the
//! server counts distinct uploaders of a key with it, nothing more, and
//! forgets it once the key is confirmed.
//!
//! Download (`GET {server}/warm/v1/{title}/{build}`, gzip when asked):
//! ```json
//! { "format": 1, "title": "…", "build": "…", "keys": [ {key}, … ], "trusted": 12 }
//! ```
//! `trusted` (since 0.4.9, optional): the first that many keys came from
//! the server's own trusted uploads (its operator's test runs), not only
//! from other players. Older servers send none, and older clients ignore
//! it. While `TRUSTED_ONLY` holds, a client takes only those.
//!
//! `title`: the title id, 16 lower-case hex digits, one of Homeport's
//! supported games (`support::SUPPORTED`). `build`: the main module's build
//! id, the first 20 bytes of the NSO header's 0x40..0x60 as 40 upper-case
//! hex digits (as `support::TESTED` spells them). A key: one line of the
//! warm-up list (`pipelines.list`), as an object:
//! `s` stage keys (1..=5), `a` attributes ([location, stream, format,
//! offset], at most 32), `st` streams ([index, per instance], at most 32),
//! `c` colour formats (at most 8), `d` depth and `sc` stencil formats,
//! `b` blends ([enable, src rgb, dst rgb, op rgb, src a, dst a, op a, mask],
//! at most 8), `l` logic op or null, `pm` polygon mode, `tc` topology
//! class, `dc` depth clamp, `dm` [-1, 1] depth, `pp` patch points, `atc`
//! alpha to coverage. Numbers are Vulkan enum values: whole, 0..2^31.

use serde_json::{Map, Value, json};

/// The format version of the shared form (the `format` field and the `v1`
/// in the address).
pub const FORMAT: u64 = 1;

/// Limits, far above what a game makes (the biggest local list seen held
/// about 13 000 keys, lines under 600 bytes).
pub const MAX_KEYS_PER_UPLOAD: usize = 50_000;
pub const MAX_KEY_BYTES: usize = 2048;
pub const MAX_UPLOAD_BYTES: usize = 16 << 20;
/// A downloaded list: at most this big and this many keys (a server keeps
/// at most 100 000 confirmed keys per game build; anything past these is a
/// broken or hostile answer, refused or cut short, never a crash).
pub const MAX_SHARED_BYTES: usize = 64 << 20;
pub const MAX_SHARED_KEYS: usize = 100_000;

const STAGES: [&str; 6] = ["vs", "tcs", "tes", "gs", "ps", "cs"];
const FIELDS: [&str; 14] = ["s", "a", "st", "c", "d", "sc", "b", "l", "pm", "tc", "dc", "dm", "pp", "atc"];

/// A translated shader's name: `vs_` + 24 hex digits, perhaps `_v` + 8.
pub fn valid_stage_key(s: &str) -> bool {
    let Some((stage, rest)) = s.split_once('_') else { return false };
    if !STAGES.contains(&stage) {
        return false;
    }
    let lower_hex = |h: &str, n: usize| h.len() == n && h.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    match rest.split_once("_v") {
        None => lower_hex(rest, 24),
        Some((hash, variant)) => lower_hex(hash, 24) && lower_hex(variant, 8),
    }
}

fn small(v: &Value) -> Option<u64> {
    v.as_u64().filter(|n| *n < 1 << 31)
}

fn tuple(v: &Value, len: usize) -> Option<Vec<Value>> {
    let a = v.as_array()?;
    (a.len() == len).then_some(())?;
    a.iter().map(|x| small(x).map(Value::from)).collect()
}

fn list<T>(v: Option<&Value>, most: usize, each: impl Fn(&Value) -> Option<T>) -> Option<Vec<T>> {
    let a = v?.as_array()?;
    (a.len() <= most).then_some(())?;
    a.iter().map(each).collect()
}

/// A warm-up list key checked against the format, in its canonical form
/// (every field, nothing else, keys in order): None if anything is off.
pub fn canonical_key(v: &Value) -> Option<Value> {
    let o = v.as_object()?;
    if o.keys().any(|k| !FIELDS.contains(&k.as_str())) {
        return None;
    }
    let stages = list(o.get("s"), 5, |s| s.as_str().filter(|s| valid_stage_key(s)).map(Value::from))?;
    if stages.is_empty() {
        return None;
    }
    let streams = list(o.get("st"), 32, |s| {
        let a = s.as_array().filter(|a| a.len() == 2)?;
        Some(json!([small(&a[0])?, a[1].as_bool()?]))
    })?;
    let logic = match o.get("l") {
        None | Some(Value::Null) => Value::Null,
        Some(x) => small(x)?.into(),
    };
    let atc = match o.get("atc") {
        None => false,
        Some(x) => x.as_bool()?,
    };
    let mut out = Map::new();
    out.insert("s".into(), stages.into());
    out.insert("a".into(), list(o.get("a"), 32, |a| tuple(a, 4).map(Value::from))?.into());
    out.insert("st".into(), streams.into());
    out.insert("c".into(), list(o.get("c"), 8, |c| small(c).map(Value::from))?.into());
    out.insert("d".into(), small(o.get("d")?)?.into());
    out.insert("sc".into(), small(o.get("sc")?)?.into());
    out.insert("b".into(), list(o.get("b"), 8, |b| tuple(b, 8).map(Value::from))?.into());
    out.insert("l".into(), logic);
    out.insert("pm".into(), small(o.get("pm")?)?.into());
    out.insert("tc".into(), small(o.get("tc")?)?.into());
    out.insert("dc".into(), o.get("dc")?.as_bool()?.into());
    out.insert("dm".into(), o.get("dm")?.as_bool()?.into());
    out.insert("pp".into(), small(o.get("pp")?)?.into());
    out.insert("atc".into(), atc.into());
    let out = Value::Object(out);
    (out.to_string().len() <= MAX_KEY_BYTES).then_some(out)
}

/// A line of a local warm-up list in canonical form (None: not a key).
pub fn canonical_line(line: &str) -> Option<String> {
    if line.len() > MAX_KEY_BYTES * 2 {
        return None;
    }
    canonical_key(&serde_json::from_str(line.trim()).ok()?).map(|v| v.to_string())
}

/// A game's title id as the shared form spells it, if it is one Homeport
/// supports.
pub fn valid_title(title: &str) -> bool {
    title.len() == 16
        && title.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        && u64::from_str_radix(title, 16).is_ok_and(crate::support::is_supported)
}

/// A build id as the shared form spells it (40 upper-case hex digits) and,
/// where Homeport's table knows the build of every version it prepares for
/// this game, one of those.
pub fn valid_build(title: &str, build: &str) -> bool {
    if build.len() != 40 || !build.bytes().all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b)) {
        return false;
    }
    let Some(t) = u64::from_str_radix(title, 16).ok().and_then(crate::support::tested) else {
        return false;
    };
    let allowed = t.allowed();
    let every_known = allowed.iter().all(|(v, _)| t.builds.iter().any(|(n, _)| n == v));
    !every_known || t.builds.iter().any(|(_, b)| build.starts_with(b))
}

/// Both of the above: a game build the shared lists are kept for.
pub fn valid_game(title: &str, build: &str) -> bool {
    valid_title(title) && valid_build(title, build)
}

/// The build id in the shared form, from the main module's NSO header.
pub fn build_from_nso_header(header: &[u8]) -> Option<String> {
    if header.get(..4)? != b"NSO0" {
        return None;
    }
    Some(header.get(0x40..0x54)?.iter().map(|b| format!("{b:02X}")).collect())
}

/// An uploader id: 64 lower-case hex digits.
pub fn valid_uploader(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// What a client uploads.
#[derive(Clone, Debug, PartialEq)]
pub struct Upload {
    pub title: String,
    pub build: String,
    pub uploader: String,
    /// Canonical keys (`canonical_key`), without repeats.
    pub keys: Vec<String>,
}

impl Upload {
    pub fn to_json(&self) -> String {
        let keys: Vec<Value> = self.keys.iter().filter_map(|k| serde_json::from_str(k).ok()).collect();
        json!({ "format": FORMAT, "title": self.title, "build": self.build, "uploader": self.uploader, "keys": keys }).to_string()
    }

    /// Reads and checks an upload, strictly: any field, key or limit off
    /// and the whole upload is refused (a client that sends junk is broken
    /// or worse, and nothing of it is kept).
    pub fn parse(body: &[u8]) -> Result<Upload, String> {
        if body.len() > MAX_UPLOAD_BYTES {
            return Err("too large".into());
        }
        // Read straight into typed fields, not a `Value` tree: a tree of a
        // hostile 16 MB upload (say, millions of small numbers) takes ten
        // times or more its size in memory; this takes about its size.
        let u: UploadIn = serde_json::from_slice(body).map_err(|_| "not in the format")?;
        if u.format != FORMAT {
            return Err("unknown format".into());
        }
        if !valid_game(&u.title, &u.build) {
            return Err("not a supported game build".into());
        }
        if !valid_uploader(&u.uploader) {
            return Err("bad uploader id".into());
        }
        if u.keys.len() > MAX_KEYS_PER_UPLOAD {
            return Err("too many keys".into());
        }
        let mut seen = std::collections::HashSet::new();
        let mut keys = Vec::new();
        for k in &u.keys {
            let k = k.canonical().ok_or("a key isn't in the format")?;
            if seen.insert(k.clone()) {
                keys.push(k);
            }
        }
        Ok(Upload { title: u.title, build: u.build, uploader: u.uploader, keys })
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct UploadIn {
    format: u64,
    title: String,
    build: String,
    uploader: String,
    keys: Vec<KeyIn>,
}

/// A key as read from JSON into typed fields (for reading big lists
/// without a `Value` tree); `canonical` checks it like `canonical_key`.
#[derive(serde::Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct KeyIn {
    s: Vec<String>,
    a: Vec<[u64; 4]>,
    st: Vec<(u64, bool)>,
    c: Vec<u64>,
    d: u64,
    sc: u64,
    b: Vec<[u64; 8]>,
    #[serde(default)]
    l: Option<u64>,
    pm: u64,
    tc: u64,
    dc: bool,
    dm: bool,
    pp: u64,
    #[serde(default)]
    atc: bool,
}

impl KeyIn {
    /// The key in canonical form (`canonical_key`), None if anything is off.
    pub fn canonical(&self) -> Option<String> {
        // The lengths first, so a huge list is never built into a tree.
        if self.s.len() > 5 || self.a.len() > 32 || self.st.len() > 32 || self.c.len() > 8 || self.b.len() > 8 {
            return None;
        }
        if self.s.iter().any(|s| s.len() > 64) {
            return None;
        }
        let v = json!({
            "s": self.s, "a": self.a, "st": self.st, "c": self.c, "d": self.d, "sc": self.sc, "b": self.b,
            "l": self.l, "pm": self.pm, "tc": self.tc, "dc": self.dc, "dm": self.dm, "pp": self.pp, "atc": self.atc,
        });
        canonical_key(&v).map(|v| v.to_string())
    }
}

/// Whether new shared keys are taken only from the server's own trusted
/// uploads (`Shared::trusted`). Off since 0.4.9: the client's own checks of
/// shared keys (fit checks, their own accepted list, crash-skip) ship in the
/// same release, and only one trusted uploader exists, so trusted-only would
/// leave almost every game without shared keys. Turn on once a seeder covers
/// the supported games.
pub const TRUSTED_ONLY: bool = false;

/// The merged list a server hands out.
#[derive(Clone, Debug, PartialEq)]
pub struct Shared {
    pub title: String,
    pub build: String,
    /// Canonical keys.
    pub keys: Vec<String>,
    /// The first `trusted` of `keys` are from the server's own trusted
    /// uploads (0 from a server that doesn't say).
    pub trusted: usize,
}

impl Shared {
    pub fn to_json(&self) -> String {
        // The keys are canonical JSON already: joined as they are.
        let mut s = format!(r#"{{"format":{FORMAT},"title":"{}","build":"{}","keys":["#, self.title, self.build);
        for (i, k) in self.keys.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            s.push_str(k);
        }
        s.push(']');
        if self.trusted > 0 {
            s.push_str(&format!(r#","trusted":{}"#, self.trusted.min(self.keys.len())));
        }
        s.push('}');
        s
    }

    /// The keys a client takes now (`TRUSTED_ONLY`).
    pub fn usable(&self) -> &[String] {
        self.usable_when(TRUSTED_ONLY)
    }

    /// The keys a client takes under either policy.
    pub fn usable_when(&self, trusted_only: bool) -> &[String] {
        if trusted_only { &self.keys[..self.trusted.min(self.keys.len())] } else { &self.keys }
    }

    /// Reads a downloaded list for this game build; keys not in the format
    /// are dropped (one bad key doesn't cost the rest).
    pub fn parse(body: &[u8], title: &str, build: &str) -> Result<Shared, String> {
        if body.len() > MAX_SHARED_BYTES {
            return Err("too large".into());
        }
        let v: Value = serde_json::from_slice(body).map_err(|_| "not JSON")?;
        if v.get("format").and_then(Value::as_u64) != Some(FORMAT) {
            return Err("unknown format".into());
        }
        if v.get("title").and_then(Value::as_str) != Some(title) || v.get("build").and_then(Value::as_str) != Some(build) {
            return Err("for another game build".into());
        }
        let mut seen = std::collections::HashSet::new();
        // Counted as they are read: a bad key among the trusted ones is
        // dropped without moving the line between trusted and not.
        let marked = v.get("trusted").and_then(Value::as_u64).unwrap_or(0).min(usize::MAX as u64) as usize;
        let mut trusted = 0;
        let keys = v
            .get("keys")
            .and_then(Value::as_array)
            .ok_or("no keys")?
            .iter()
            .enumerate()
            .filter_map(|(i, k)| Some((i, canonical_key(k)?.to_string())))
            .filter(|(_, k)| seen.insert(k.clone()))
            .take(MAX_SHARED_KEYS)
            .map(|(i, k)| {
                if i < marked {
                    trusted += 1;
                }
                k
            })
            .collect();
        Ok(Shared { title: title.into(), build: build.into(), keys, trusted })
    }
}

/// The keys of a local warm-up list worth uploading: canonical, without
/// repeats, minus those already sent or received (`known`).
pub fn new_keys(list: &str, known: &str) -> Vec<String> {
    let known: std::collections::HashSet<String> = known.lines().filter_map(canonical_line).collect();
    let mut seen = std::collections::HashSet::new();
    list.lines().filter_map(canonical_line).filter(|k| !known.contains(k) && seen.insert(k.clone())).collect()
}

/// Where a game's shared list lives on a server.
pub fn address(server: &str, title: &str, build: &str) -> String {
    format!("{}/warm/v{FORMAT}/{title}/{build}", server.trim().trim_end_matches('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHIELD: &str = "01008db008c2c000";
    const SHIELD_BUILD: &str = "A16802625E7826BF83B6F9708E475B912A9AB7DF";
    const LINE: &str = r#"{"a":[[0,0,106,0],[1,0,103,12]],"atc":false,"b":[[1,2,6,1,2,1,1,15]],"c":[122],"d":129,"dc":false,"dm":true,"l":null,"pm":0,"pp":3,"s":["vs_6cfb7899c2f57fa7224e18b4"],"sc":129,"st":[[0,false]],"tc":2}"#;

    fn key(stage: &str) -> Value {
        let mut v: Value = serde_json::from_str(LINE).unwrap();
        v["s"] = json!([stage]);
        v
    }

    #[test]
    fn a_local_line_is_already_canonical() {
        assert_eq!(canonical_line(LINE).as_deref(), Some(LINE));
    }

    #[test]
    fn canonical_form_is_the_same_whatever_the_order_or_omissions() {
        let shuffled = r#"{"tc":2,"st":[[0,false]],"sc":129,"s":["vs_6cfb7899c2f57fa7224e18b4"],"pp":3,"pm":0,"dm":true,"dc":false,"d":129,"c":[122],"b":[[1,2,6,1,2,1,1,15]],"a":[[0,0,106,0],[1,0,103,12]]}"#;
        assert_eq!(canonical_line(shuffled).as_deref(), Some(LINE));
    }

    #[test]
    fn stage_keys_are_only_shader_hashes() {
        assert!(valid_stage_key("vs_6cfb7899c2f57fa7224e18b4"));
        assert!(valid_stage_key("ps_114980782726da16f9215743_v0123abcd"));
        assert!(!valid_stage_key("vs_6CFB7899C2F57FA7224E18B4"));
        assert!(!valid_stage_key("vs_6cfb7899c2f57fa7224e18b"));
        assert!(!valid_stage_key("xx_6cfb7899c2f57fa7224e18b4"));
        assert!(!valid_stage_key("../../etc/passwd"));
        assert!(!valid_stage_key("vs_6cfb7899c2f57fa7224e18b4_v01"));
        assert!(!valid_stage_key("vs_6cfb7899c2f57fa7224e18b4/x"));
    }

    #[test]
    fn anything_extra_or_odd_is_refused() {
        let mut v: Value = serde_json::from_str(LINE).unwrap();
        v["path"] = json!("C:/Users/someone");
        assert!(canonical_key(&v).is_none(), "an unknown field");
        let mut v: Value = serde_json::from_str(LINE).unwrap();
        v["d"] = json!(-1);
        assert!(canonical_key(&v).is_none(), "a negative number");
        let mut v: Value = serde_json::from_str(LINE).unwrap();
        v["d"] = json!(1u64 << 40);
        assert!(canonical_key(&v).is_none(), "a huge number");
        let mut v: Value = serde_json::from_str(LINE).unwrap();
        v["c"] = json!([1, 2, 3, 4, 5, 6, 7, 8, 9]);
        assert!(canonical_key(&v).is_none(), "too many colour targets");
        let mut v: Value = serde_json::from_str(LINE).unwrap();
        v["s"] = json!([]);
        assert!(canonical_key(&v).is_none(), "no stages");
        let mut v: Value = serde_json::from_str(LINE).unwrap();
        v["a"] = json!([[0, 0, 106]]);
        assert!(canonical_key(&v).is_none(), "a short attribute");
        let mut v: Value = serde_json::from_str(LINE).unwrap();
        v["dc"] = json!("yes");
        assert!(canonical_key(&v).is_none(), "a string for a switch");
        assert!(canonical_line("{not json").is_none());
        assert!(canonical_line(r#"{"a":[[0,0,106,0]],"s":["vs_6cfb7"#).is_none(), "a line cut short");
    }

    #[test]
    fn games_are_checked_against_the_support_table() {
        assert!(valid_game(SHIELD, SHIELD_BUILD));
        // Shield's base game build too.
        assert!(valid_game(SHIELD, "B56CA071216570E8943206F10C3F3F2FC9EEE918"));
        // Every version's build is known for Shield: another is refused.
        assert!(!valid_game(SHIELD, "0000000000000000000000000000000000000000"));
        assert!(!valid_game(SHIELD, &SHIELD_BUILD.to_lowercase()));
        assert!(!valid_game(SHIELD, &SHIELD_BUILD[..38]));
        assert!(!valid_game("0100000000000000", SHIELD_BUILD), "not a supported game");
        assert!(!valid_game("01008DB008C2C000", SHIELD_BUILD), "upper-case title id");
    }

    #[test]
    fn build_id_from_an_nso_header() {
        let mut h = vec![0u8; 0x60];
        h[..4].copy_from_slice(b"NSO0");
        for (i, b) in h[0x40..0x60].iter_mut().enumerate() {
            *b = i as u8 + 0xa0;
        }
        assert_eq!(build_from_nso_header(&h).as_deref(), Some("A0A1A2A3A4A5A6A7A8A9AAABACADAEAFB0B1B2B3"));
        assert!(build_from_nso_header(&h[..0x50]).is_none());
        h[0] = b'X';
        assert!(build_from_nso_header(&h).is_none());
    }

    fn upload(keys: Vec<Value>) -> Value {
        json!({ "format": 1, "title": SHIELD, "build": SHIELD_BUILD, "uploader": "ab".repeat(32), "keys": keys })
    }

    #[test]
    fn uploads_round_trip_and_drop_repeats() {
        let body = upload(vec![key("vs_000000000000000000000001"), key("vs_000000000000000000000001"), key("ps_000000000000000000000002")]);
        let u = Upload::parse(body.to_string().as_bytes()).unwrap();
        assert_eq!(u.keys.len(), 2);
        assert_eq!(Upload::parse(u.to_json().as_bytes()).unwrap(), u);
    }

    #[test]
    fn uploads_are_refused_whole_when_anything_is_off() {
        let ok = || upload(vec![key("vs_000000000000000000000001")]);
        assert!(Upload::parse(ok().to_string().as_bytes()).is_ok());
        for (field, value) in [
            ("format", json!(2)),
            ("title", json!("0100000000000000")),
            ("build", json!("nope")),
            ("uploader", json!("me")),
            ("keys", json!([{"s": ["vs_zz"]}])),
            ("machine", json!("my-pc")),
        ] {
            let mut b = ok();
            b[field] = value;
            assert!(Upload::parse(b.to_string().as_bytes()).is_err(), "{field}");
        }
        assert!(Upload::parse(b"[]").is_err());
        let many = upload(vec![key("vs_000000000000000000000001"); MAX_KEYS_PER_UPLOAD + 1]);
        assert!(Upload::parse(many.to_string().as_bytes()).is_err());
    }

    #[test]
    fn shared_lists_round_trip_and_are_for_one_game_build() {
        let s = Shared {
            title: SHIELD.into(),
            build: SHIELD_BUILD.into(),
            keys: vec![LINE.into(), key("ps_000000000000000000000002").to_string()],
            trusted: 0,
        };
        let text = s.to_json();
        assert!(serde_json::from_str::<Value>(&text).is_ok());
        assert_eq!(Shared::parse(text.as_bytes(), SHIELD, SHIELD_BUILD).unwrap(), s);
        assert!(Shared::parse(text.as_bytes(), SHIELD, "B56CA071216570E8943206F10C3F3F2FC9EEE918").is_err());
        // A bad key is dropped, the rest kept.
        let mut v: Value = serde_json::from_str(&text).unwrap();
        v["keys"].as_array_mut().unwrap().push(json!({"s": ["../x"]}));
        assert_eq!(Shared::parse(v.to_string().as_bytes(), SHIELD, SHIELD_BUILD).unwrap().keys.len(), 2);
    }

    #[test]
    fn bad_downloads_are_refused_without_a_panic() {
        let good = Shared { title: SHIELD.into(), build: SHIELD_BUILD.into(), keys: vec![LINE.into()], trusted: 0 }.to_json();
        let mut bad: Vec<Vec<u8>> = vec![
            Vec::new(),
            b"null".to_vec(),
            b"[]".to_vec(),
            b"<html>502 Bad Gateway</html>".to_vec(),
            vec![0x1f, 0x8b, 0x08, 0, 0, 0, 0, 0],      // gzip bytes curl didn't unpack
            vec![0xff, 0xfe, 0x00, 0x7b, 0x80, 0x81], // not UTF-8
            "[".repeat(10_000).into_bytes(),          // nested past serde's limit
            br#"{"format":2,"title":"01008db008c2c000","build":"A16802625E7826BF83B6F9708E475B912A9AB7DF","keys":[]}"#.to_vec(),
            br#"{"format":"1","title":"01008db008c2c000","build":"A16802625E7826BF83B6F9708E475B912A9AB7DF","keys":[]}"#.to_vec(),
            br#"{"format":1,"title":"01008db008c2c000","build":"A16802625E7826BF83B6F9708E475B912A9AB7DF","keys":{}}"#.to_vec(),
            br#"{"format":1,"title":"01008db008c2c000","build":"A16802625E7826BF83B6F9708E475B912A9AB7DF"}"#.to_vec(),
        ];
        // Every cut of a good answer.
        for n in 0..good.len() {
            bad.push(good.as_bytes()[..n].to_vec());
        }
        for b in &bad {
            assert!(Shared::parse(b, SHIELD, SHIELD_BUILD).is_err(), "{:?}", String::from_utf8_lossy(&b[..b.len().min(80)]));
        }
        assert!(Shared::parse(&vec![b' '; MAX_SHARED_BYTES + 1], SHIELD, SHIELD_BUILD).is_err());
        // Keys of the wrong kind are dropped one by one.
        let mut v: Value = serde_json::from_str(&good).unwrap();
        for junk in [json!(null), json!(7), json!("vs_6cfb7899c2f57fa7224e18b4"), json!([LINE]), json!({"s": ["vs_6cfb7899c2f57fa7224e18b4"], "path": "C:/x"})] {
            v["keys"].as_array_mut().unwrap().push(junk);
        }
        assert_eq!(Shared::parse(v.to_string().as_bytes(), SHIELD, SHIELD_BUILD).unwrap().keys, vec![LINE.to_string()]);
    }

    #[test]
    fn a_shared_list_is_cut_at_its_key_limit() {
        let keys: Vec<String> = (0..MAX_SHARED_KEYS + 5).map(|n| key(&format!("ps_{n:024x}")).to_string()).collect();
        let s = Shared { title: SHIELD.into(), build: SHIELD_BUILD.into(), keys, trusted: 0 };
        assert_eq!(Shared::parse(s.to_json().as_bytes(), SHIELD, SHIELD_BUILD).unwrap().keys.len(), MAX_SHARED_KEYS);
    }

    /// Only the keys the server marks as its own trusted uploads are taken
    /// for now; a bad one among them doesn't shift the mark.
    #[test]
    fn only_trusted_keys_are_taken() {
        let a = key("ps_000000000000000000000001").to_string();
        let b = key("ps_000000000000000000000002").to_string();
        let c = key("ps_000000000000000000000003").to_string();
        let s = Shared { title: SHIELD.into(), build: SHIELD_BUILD.into(), keys: vec![a.clone(), b.clone(), c.clone()], trusted: 2 };
        let back = Shared::parse(s.to_json().as_bytes(), SHIELD, SHIELD_BUILD).unwrap();
        assert_eq!(back, s);
        assert_eq!(back.usable_when(true), &[a.clone(), b.clone()][..]);
        // A server that doesn't say (before 0.4.9): nothing taken.
        let old = format!(r#"{{"format":1,"title":"{SHIELD}","build":"{SHIELD_BUILD}","keys":[{a},{b}]}}"#);
        let old = Shared::parse(old.as_bytes(), SHIELD, SHIELD_BUILD).unwrap();
        assert_eq!((old.keys.len(), old.trusted, old.usable_when(true).len()), (2, 0, 0));
        // A junk key in the trusted part is dropped; the rest keep their side.
        let mixed = format!(r#"{{"format":1,"title":"{SHIELD}","build":"{SHIELD_BUILD}","keys":[{a},{{"s":["../x"]}},{b},{c}],"trusted":3}}"#);
        let mixed = Shared::parse(mixed.as_bytes(), SHIELD, SHIELD_BUILD).unwrap();
        assert_eq!(mixed.usable_when(true), &[a.clone(), b.clone()][..]);
        // A mark past the end, or not a number, is no more than the list.
        let past = format!(r#"{{"format":1,"title":"{SHIELD}","build":"{SHIELD_BUILD}","keys":[{a}],"trusted":99}}"#);
        assert_eq!(Shared::parse(past.as_bytes(), SHIELD, SHIELD_BUILD).unwrap().usable_when(true).len(), 1);
        let word = format!(r#"{{"format":1,"title":"{SHIELD}","build":"{SHIELD_BUILD}","keys":[{a}],"trusted":"all"}}"#);
        assert_eq!(Shared::parse(word.as_bytes(), SHIELD, SHIELD_BUILD).unwrap().usable_when(true).len(), 0);
        // Open policy: every well-formed key, trusted or not.
        assert_eq!(back.usable_when(false), &[a.clone(), b.clone(), c.clone()][..]);
        assert_eq!(old.usable_when(false).len(), 2);
        assert_eq!(back.usable(), back.usable_when(TRUSTED_ONLY));
    }

    #[test]
    fn new_keys_skips_known_and_repeated_lines() {
        let other = key("ps_000000000000000000000002").to_string();
        let list = format!("{LINE}\n{other}\n{LINE}\ngarbage\n");
        assert_eq!(new_keys(&list, ""), vec![LINE.to_string(), other.clone()]);
        assert_eq!(new_keys(&list, LINE), vec![other]);
    }

    /// The upload reader before it went typed: the reference the typed one
    /// must agree with.
    fn parse_by_value(body: &[u8]) -> Result<Upload, String> {
        let v: Value = serde_json::from_slice(body).map_err(|_| "not JSON")?;
        let o = v.as_object().ok_or("not an object")?;
        if o.keys().any(|k| !["format", "title", "build", "uploader", "keys"].contains(&k.as_str())) {
            return Err("unknown field".into());
        }
        if o.get("format").and_then(Value::as_u64) != Some(FORMAT) {
            return Err("unknown format".into());
        }
        let text = |k: &str| o.get(k).and_then(Value::as_str).map(str::to_owned).ok_or(format!("no {k}"));
        let (title, build, uploader) = (text("title")?, text("build")?, text("uploader")?);
        if !valid_game(&title, &build) || !valid_uploader(&uploader) {
            return Err("bad".into());
        }
        let list = o.get("keys").and_then(Value::as_array).ok_or("no keys")?;
        if list.len() > MAX_KEYS_PER_UPLOAD {
            return Err("too many keys".into());
        }
        let mut seen = std::collections::HashSet::new();
        let mut keys = Vec::new();
        for k in list {
            let k = canonical_key(k).ok_or("bad key")?.to_string();
            if seen.insert(k.clone()) {
                keys.push(k);
            }
        }
        Ok(Upload { title, build, uploader, keys })
    }

    /// A small fixed-seed random source (no extra crates).
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n.max(1) as u64) as usize
        }
    }

    fn random_value(r: &mut Rng, depth: u32) -> Value {
        match r.below(if depth > 2 { 9 } else { 11 }) {
            0 => Value::Null,
            1 => json!(r.below(2) == 1),
            2 => json!(r.below(300)),
            3 => json!(-(r.below(5) as i64) - 1),
            4 => json!(1.5),
            5 => json!(1u64 << 31),
            6 => json!(u64::MAX),
            7 => json!(["vs_000000000000000000000001", "x", "ps_6cfb7899c2f57fa7224e18b4_v0123abcd"][r.below(3)]),
            8 => json!("A".repeat(r.below(80))),
            9 => Value::Array((0..r.below(6)).map(|_| random_value(r, depth + 1)).collect()),
            _ => {
                let names = ["s", "a", "st", "c", "d", "l", "atc", "zz", "format", "keys"];
                Value::Object((0..r.below(4)).map(|_| (names[r.below(names.len())].to_string(), random_value(r, depth + 1))).collect())
            }
        }
    }

    /// Replaces or removes one random spot of a JSON tree, or adds a field.
    fn mutate(r: &mut Rng, v: &mut Value) {
        match v {
            Value::Object(o) if !o.is_empty() && r.below(3) > 0 => {
                let k = o.keys().nth(r.below(o.len())).unwrap().clone();
                match r.below(4) {
                    0 => {
                        o.remove(&k);
                    }
                    1 => {
                        o.insert(k, random_value(r, 0));
                    }
                    _ => mutate(r, o.get_mut(&k).unwrap()),
                }
            }
            Value::Object(o) => {
                o.insert(["machine", "l", "atc", "keys"][r.below(4)].into(), random_value(r, 0));
            }
            Value::Array(a) if !a.is_empty() && r.below(4) > 0 => {
                let i = r.below(a.len());
                match r.below(4) {
                    0 => {
                        a.remove(i);
                    }
                    1 => a.push(a[i].clone()),
                    _ => mutate(r, &mut a[i]),
                }
            }
            _ => *v = random_value(r, 0),
        }
    }

    fn sample_upload(r: &mut Rng) -> Value {
        let mut keys: Vec<Value> = (0..1 + r.below(4)).map(|n| key(&format!("vs_{n:024x}"))).collect();
        keys[0]["l"] = json!(7);
        keys[0].as_object_mut().unwrap().remove("atc");
        upload(keys)
    }

    /// Fuzz: thousands of random changes to a good upload. The typed reader
    /// never panics and agrees with the tree reader on every one.
    #[test]
    fn fuzz_upload_reader_agrees_with_the_tree_reader() {
        let mut r = Rng(0x9e37_79b9_7f4a_7c15);
        let (mut accepted, mut refused) = (0, 0);
        for _ in 0..20_000 {
            let mut v = sample_upload(&mut r);
            for _ in 0..1 + r.below(3) {
                mutate(&mut r, &mut v);
            }
            let body = v.to_string();
            let (typed, tree) = (Upload::parse(body.as_bytes()), parse_by_value(body.as_bytes()));
            assert_eq!(typed.is_ok(), tree.is_ok(), "{body}");
            if let Ok(u) = typed {
                assert_eq!(Ok(u), tree);
                accepted += 1;
            } else {
                refused += 1;
            }
        }
        assert!(accepted > 200 && refused > 1000, "the fuzzing reached both sides: {accepted} {refused}");
    }

    /// Fuzz at the byte level: flips, cuts, inserts. Never a panic; whatever
    /// the typed reader takes the tree reader takes the same way (the typed
    /// one may refuse more, e.g. a field named twice).
    #[test]
    fn fuzz_upload_bytes_never_panic() {
        let mut r = Rng(0x2545_f491_4f6c_dd1d);
        let good = sample_upload(&mut r).to_string().into_bytes();
        for _ in 0..20_000 {
            let mut b = good.clone();
            for _ in 0..1 + r.below(4) {
                let i = r.below(b.len());
                match r.below(4) {
                    0 => b[i] = r.next() as u8,
                    1 => b.truncate(i),
                    2 => b.insert(i, b"{}[]\",:0e-9\"\\\xff"[r.below(13)]),
                    _ => {
                        b.remove(i.min(b.len().saturating_sub(1)).min(b.len()));
                    }
                }
                if b.is_empty() {
                    break;
                }
            }
            if let Ok(u) = Upload::parse(&b) {
                assert_eq!(parse_by_value(&b), Ok(u));
            }
        }
    }

    /// The typed reader's memory stays near the body's size: a key with a
    /// huge attribute list is refused, never built into a tree.
    #[test]
    fn a_huge_key_is_refused() {
        let mut k = key("vs_000000000000000000000001");
        k["a"] = Value::Array(vec![json!([0, 0, 106, 0]); 200_000]);
        let body = upload(vec![k]).to_string();
        assert!(body.len() < MAX_UPLOAD_BYTES);
        assert_eq!(Upload::parse(body.as_bytes()).unwrap_err(), "a key isn't in the format");
        assert!(Upload::parse(&vec![b' '; MAX_UPLOAD_BYTES + 1]).is_err());
        assert!(Upload::parse("[".repeat(100_000).as_bytes()).is_err(), "nested past serde's limit");
    }

    #[test]
    fn addresses() {
        assert_eq!(address("http://127.0.0.1:8080/", SHIELD, SHIELD_BUILD), format!("http://127.0.0.1:8080/warm/v1/{SHIELD}/{SHIELD_BUILD}"));
    }
}
