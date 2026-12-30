//! The supported-games table the shared warm-up and game stats server goes
//! by, which it can replace while it runs.
//!
//! The server used to know only the table it was built with
//! (`support`), so every game Homeport added after the server was last
//! rebuilt was refused ("Not sent: server refused" for 3D All-Stars, which
//! a server with 0.4.11's table had never heard of). Now each Homeport
//! release also publishes its table as a small JSON file
//! ([`ASSET`], written by [`to_json`]); the server fetches the latest one
//! (`swrc_server::support_table`), checks it here ([`parse`]) and puts it in
//! place ([`install`]). Until one is fetched, or when none can be, the table
//! built in (`support`) is used ([`compiled`]).
//!
//! Format (`homeport-support/1`):
//! `{"format":"homeport-support/1","homeport":"0.4.19","games":[{"title":"01008db008c2c000",
//! "name":"Pokémon Shield","base":true,"update":[458752,"1.3.2"],"also":[[n,"x.y.z"]],
//! "builds":[[0,"B56C..."],[458752,"A168..."]]}]}`: per game the title ID
//! (16 lower-case hex digits), its name, whether the game alone is
//! prepared, the tested update (or null), other updates, and the main
//! module's build ID (upper-case hex, its start) per version where known.

use crate::support;
use serde_json::{Value, json};
use std::sync::{OnceLock, RwLock};

/// The file's format tag.
pub const FORMAT: &str = "homeport-support/1";
/// The release asset's file name.
pub const ASSET: &str = "homeport-support.json";
/// A table file is never bigger (0.4.19's is about 20 KB).
pub const MAX_BYTES: usize = 1 << 20;
const MAX_GAMES: usize = 4000;
const MAX_VERSIONS: usize = 64;
const MAX_NAME: usize = 200;
const MAX_SHOWN: usize = 40;

pub use crate::support::{TESTED, Tested};

/// One supported game.
pub struct Game {
    pub title: u64,
    pub name: &'static str,
    pub tested: &'static Tested,
}

/// A whole table: the built-in one or one a Homeport release published.
pub struct Table {
    /// The Homeport version that published it; None: the built-in table.
    pub homeport: Option<(u32, u32, u32)>,
    pub games: Vec<Game>,
}

impl Table {
    pub fn game(&self, title: u64) -> Option<&Game> {
        self.games.iter().find(|g| g.title == title)
    }

    /// Who made it, for the log.
    pub fn source(&self) -> String {
        match self.homeport {
            Some((a, b, c)) => format!("Homeport {a}.{b}.{c}'s table"),
            None => "the built-in table".into(),
        }
    }
}

/// The table this program was built with.
pub fn compiled() -> &'static Table {
    static T: OnceLock<Table> = OnceLock::new();
    T.get_or_init(|| Table {
        homeport: None,
        games: support::SUPPORTED
            .iter()
            .filter_map(|(id, name)| {
                let title = u64::from_str_radix(id, 16).ok()?;
                Some(Game { title, name, tested: support::tested(title)? })
            })
            .collect(),
    })
}

static CURRENT: RwLock<Option<&'static Table>> = RwLock::new(None);

/// The table in use: the last one installed, else the built-in one.
pub fn current() -> &'static Table {
    CURRENT.read().ok().and_then(|c| *c).unwrap_or_else(compiled)
}

/// Puts a checked table in use. Tables live as long as the program (what
/// they hold is handed out as `'static`, so a table read is never freed):
/// the server reads a fetched file only when it changed, about once a
/// release.
pub fn install(t: Table) -> &'static Table {
    let t: &'static Table = Box::leak(Box::new(t));
    if let Ok(mut c) = CURRENT.write() {
        *c = Some(t);
    }
    t
}

/// Whether a game (title id) is one the table in use lists.
pub fn is_supported(title: u64) -> bool {
    current().game(title).is_some()
}

/// A listed game's name.
pub fn name(title: u64) -> Option<&'static str> {
    current().game(title).map(|g| g.name)
}

/// A listed game's versions and builds.
pub fn tested(title: u64) -> Option<&'static Tested> {
    current().game(title).map(|g| g.tested)
}

/// A table as the JSON file a release publishes (`homeport`: the
/// release's version, e.g. "0.4.19").
pub fn to_json(t: &Table, homeport: &str) -> String {
    let pairs = |v: &[(u32, &str)]| v.iter().map(|(n, s)| json!([n, s])).collect::<Vec<_>>();
    let games: Vec<Value> = t
        .games
        .iter()
        .map(|g| {
            json!({
                "title": format!("{:016x}", g.title),
                "name": g.name,
                "base": g.tested.base,
                "update": g.tested.update.map(|(n, s)| json!([n, s])),
                "also": pairs(g.tested.also),
                "builds": pairs(g.tested.builds),
            })
        })
        .collect();
    let mut s = serde_json::to_string_pretty(&json!({ "format": FORMAT, "homeport": homeport, "games": games })).unwrap_or_default();
    s.push('\n');
    s
}

/// "0.4.19" -> (0, 4, 19).
pub fn version(v: &str) -> Option<(u32, u32, u32)> {
    let mut it = v.split('.');
    let mut part = || it.next().filter(|p| (1..=6).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()))?.parse().ok();
    let v = (part()?, part()?, part()?);
    it.next().is_none().then_some(v)
}

fn text(v: &Value, max: usize) -> Result<String, String> {
    let s = v.as_str().ok_or("not a text")?;
    if s.trim().is_empty() || s.chars().count() > max || s.chars().any(char::is_control) {
        return Err(format!("bad text {:?}", s.chars().take(40).collect::<String>()));
    }
    Ok(s.to_owned())
}

fn version_pair(v: &Value) -> Result<(u32, String), String> {
    match v.as_array().map(Vec::as_slice) {
        Some([n, s]) => Ok((n.as_u64().and_then(|n| u32::try_from(n).ok()).ok_or("bad version number")?, text(s, MAX_SHOWN)?)),
        _ => Err("a version is [number, \"x.y.z\"]".into()),
    }
}

fn build_pair(v: &Value) -> Result<(u32, String), String> {
    let (n, b) = version_pair(v)?;
    if !(16..=40).contains(&b.len()) || !b.bytes().all(|c| c.is_ascii_digit() || (b'A'..=b'F').contains(&c)) {
        return Err(format!("bad build id {b:?}"));
    }
    Ok((n, b))
}

fn list(v: &Value, each: fn(&Value) -> Result<(u32, String), String>) -> Result<Vec<(u32, String)>, String> {
    let a = v.as_array().ok_or("not a list")?;
    if a.len() > MAX_VERSIONS {
        return Err("too many versions".into());
    }
    a.iter().map(each).collect()
}

/// A game read and checked, not yet made `'static`.
struct Read {
    title: u64,
    name: String,
    base: bool,
    update: Option<(u32, String)>,
    also: Vec<(u32, String)>,
    builds: Vec<(u32, String)>,
}

fn game(v: &Value) -> Result<Read, String> {
    let id = v["title"].as_str().ok_or("a game without a title id")?;
    if id.len() != 16 || !id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return Err(format!("bad title id {:?}", id.chars().take(20).collect::<String>()));
    }
    let title = u64::from_str_radix(id, 16).map_err(|e| e.to_string()).and_then(|t| if t == 0 { Err("title id 0".into()) } else { Ok(t) })?;
    let ctx = |e: String| format!("{id}: {e}");
    let name = text(&v["name"], MAX_NAME).map_err(ctx)?;
    let base = v["base"].as_bool().ok_or_else(|| ctx("base is true or false".into()))?;
    let update = match &v["update"] {
        Value::Null => None,
        u => Some(version_pair(u).map_err(ctx)?),
    };
    let also = list(&v["also"], version_pair).map_err(ctx)?;
    let builds = list(&v["builds"], build_pair).map_err(ctx)?;
    if !base && update.is_none() && also.is_empty() {
        return Err(ctx("no version it prepares".into()));
    }
    Ok(Read { title, name, base, update, also, builds })
}

fn leak(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

fn leak_pairs(v: Vec<(u32, String)>) -> &'static [(u32, &'static str)] {
    Box::leak(v.into_iter().map(|(n, s)| (n, leak(s))).collect::<Vec<_>>().into_boxed_slice())
}

impl Read {
    /// Only a table checked whole gets here (nothing kept of a refused one).
    fn into_game(self) -> Game {
        let tested = Box::leak(Box::new(Tested {
            title_id: self.title,
            base: self.base,
            update: self.update.map(|(n, s)| (n, leak(s))),
            also: leak_pairs(self.also),
            dlc: &[],
            builds: leak_pairs(self.builds),
        }));
        Game { title: self.title, name: leak(self.name), tested }
    }
}

/// Reads and checks a published table. Refused whole when anything is off:
/// too big, another format, a bad version, a malformed or repeated game,
/// or fewer than `min_games` games (a cut-off or emptied file).
pub fn parse(bytes: &[u8], min_games: usize) -> Result<Table, String> {
    if bytes.len() > MAX_BYTES {
        return Err(format!("{} bytes, more than {MAX_BYTES}", bytes.len()));
    }
    let v: Value = serde_json::from_slice(bytes).map_err(|e| format!("not JSON: {e}"))?;
    if v["format"] != FORMAT {
        return Err(format!("format isn't {FORMAT}"));
    }
    let homeport = v["homeport"].as_str().and_then(version).ok_or("no Homeport version")?;
    let list = v["games"].as_array().ok_or("no games list")?;
    if list.len() > MAX_GAMES {
        return Err(format!("{} games, more than {MAX_GAMES}", list.len()));
    }
    if list.len() < min_games.max(1) {
        return Err(format!("only {} games (at least {} expected)", list.len(), min_games.max(1)));
    }
    let mut games: Vec<Read> = Vec::with_capacity(list.len());
    for g in list {
        let g = game(g)?;
        if games.iter().any(|o| o.title == g.title) {
            return Err(format!("{:016x} is listed twice", g.title));
        }
        games.push(g);
    }
    Ok(Table { homeport: Some(homeport), games: games.into_iter().map(Read::into_game).collect() })
}

/// Whether `new` may replace `cur`: never an older Homeport's table (a
/// release rolled back keeps the newer table's games).
pub fn may_replace(cur: &Table, new: &Table) -> bool {
    match (cur.homeport, new.homeport) {
        (Some(c), Some(n)) => n >= c,
        (None, Some(_)) => true,
        _ => false,
    }
}

/// How few games a fetched table may list: half the built-in table's.
pub fn min_games() -> usize {
    compiled().games.len() / 2
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json_of(t: &Table, v: &str) -> Vec<u8> {
        to_json(t, v).into_bytes()
    }

    #[test]
    fn the_built_in_table_reads_back_as_it_was_written() {
        let c = compiled();
        assert_eq!(c.games.len(), support::SUPPORTED.len());
        let t = parse(&json_of(c, "0.4.19"), min_games()).unwrap();
        assert_eq!(t.homeport, Some((0, 4, 19)));
        assert_eq!(t.games.len(), c.games.len());
        for (a, b) in c.games.iter().zip(&t.games) {
            assert_eq!((a.title, a.name), (b.title, b.name));
            assert_eq!((a.tested.base, a.tested.update, a.tested.also, a.tested.builds), (b.tested.base, b.tested.update, b.tested.also, b.tested.builds));
            assert_eq!(a.tested.allowed(), b.tested.allowed());
        }
    }

    #[test]
    fn the_file_published_with_0_4_19_reads() {
        // What `swrc support-table` of v0.4.19 writes, the release asset.
        let t = parse(include_bytes!("../tests/homeport-support-0.4.19.json"), min_games()).unwrap();
        assert_eq!(t.homeport, Some((0, 4, 19)));
        // 0.4.19 listed 67 games; later releases add more (0.4.20: 69).
        assert_eq!(t.games.len(), 67);
        assert!(t.games.len() <= support::SUPPORTED.len());
        let sm3das = t.game(0x010049900f546000).unwrap();
        assert_eq!(sm3das.name, "Super Mario 3D All-Stars");
        assert!(sm3das.tested.builds.iter().any(|(_, b)| "7F54BCFB4062DCD911EEBC66BD07832492042D81".starts_with(b)));
    }

    fn edited(f: impl FnOnce(&mut Value)) -> Vec<u8> {
        let mut v: Value = serde_json::from_slice(&json_of(compiled(), "0.4.19")).unwrap();
        f(&mut v);
        serde_json::to_vec(&v).unwrap()
    }

    #[test]
    fn anything_off_refuses_the_whole_file() {
        let m = min_games();
        assert!(parse(b"", m).is_err());
        assert!(parse(b"<html>Not Found</html>", m).is_err());
        assert!(parse(&vec![b' '; MAX_BYTES + 1], m).is_err());
        let bad: Vec<Box<dyn FnOnce(&mut Value)>> = vec![
            Box::new(|v| v["format"] = json!("homeport-support/2")),
            Box::new(|v| v["homeport"] = json!("0.4")),
            Box::new(|v| v["homeport"] = json!("0.4.19-rc1")),
            Box::new(|v| v["games"] = json!([])),
            Box::new(|v| v["games"].as_array_mut().unwrap().truncate(10)),
            Box::new(|v| v["games"][3]["title"] = json!("01008DB008C2C000")),
            Box::new(|v| v["games"][3]["title"] = json!("0000000000000000")),
            Box::new(|v| v["games"][3]["title"] = v["games"][0]["title"].clone()),
            Box::new(|v| v["games"][3]["name"] = json!("")),
            Box::new(|v| v["games"][3]["name"] = json!("a\nb")),
            Box::new(|v| v["games"][3]["base"] = json!("yes")),
            Box::new(|v| v["games"][3]["update"] = json!([1, 2])),
            Box::new(|v| v["games"][3]["update"] = json!([-1, "1.0.0"])),
            Box::new(|v| v["games"][3]["builds"] = json!([[0, "abc"]])),
            Box::new(|v| v["games"][3]["builds"] = json!([[0, "b424be150a8e7d78701cbe7a439d9ebf"]])),
            Box::new(|v| v["games"][3]["also"] = json!(null)),
            Box::new(|v| {
                let g = &mut v["games"][3];
                g["base"] = json!(false);
                g["update"] = json!(null);
                g["also"] = json!([]);
            }),
        ];
        for (i, f) in bad.into_iter().enumerate() {
            assert!(parse(&edited(f), m).is_err(), "edit {i} was taken");
        }
        // Unknown extra fields are fine (a later format may add some).
        assert!(parse(&edited(|v| v["games"][3]["dlc"] = json!([[1, "x"]])), m).is_ok());
    }

    #[test]
    fn a_new_game_in_a_newer_table_is_known_and_an_older_table_is_not_taken() {
        let newer = parse(
            &edited(|v| {
                v["homeport"] = json!("0.4.20");
                v["games"].as_array_mut().unwrap().push(json!({
                    "title": "0100aaaabbbb0000", "name": "A New Game", "base": true, "update": null, "also": [], "builds": [[0, "00112233445566778899AABBCCDDEEFF"]]
                }));
            }),
            min_games(),
        )
        .unwrap();
        assert!(newer.game(0x0100aaaabbbb0000).is_some() && compiled().game(0x0100aaaabbbb0000).is_none());
        let older = parse(&edited(|v| v["homeport"] = json!("0.4.18")), min_games()).unwrap();
        assert!(may_replace(compiled(), &older) && may_replace(&older, &newer) && may_replace(&newer, &newer));
        assert!(!may_replace(&newer, &older) && !may_replace(&newer, compiled()));
    }

    #[test]
    fn versions_read_strictly() {
        assert_eq!(version("0.4.19"), Some((0, 4, 19)));
        assert_eq!(version("10.0.0"), Some((10, 0, 0)));
        for v in ["", "0.4", "0.4.19.1", "0.4.x", "v0.4.19", "0..1", "0.4.1234567"] {
            assert_eq!(version(v), None, "{v}");
        }
    }
}
