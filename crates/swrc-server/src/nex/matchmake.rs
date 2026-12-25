//! Matchmaking: sessions ("gatherings") players create and join. Animal
//! Crossing's Dodo Code is a session's code word; Smash's arenas are
//! sessions too. Sessions live in memory, shared by every connection.

use super::crypto;
use super::stream::{In, Out, datetime, now_unix};
use crate::log;
use std::collections::HashMap;
use std::sync::Mutex;

/// A MatchmakeSession as the game encodes it (NEX 4.x), split into the
/// fields we change and the bytes we keep as they are.
#[derive(Clone, Debug)]
pub struct Session {
    pub game: String,
    pub gid: u32,
    pub owner: u64,
    pub host: u64,
    pub min: u16,
    pub max: u16,
    /// Gathering fields after max participants (policy .. description).
    pub gathering_rest: Vec<u8>,
    pub gathering_version: u8,
    pub version: u8,
    /// MatchmakeSession fields up to (not including) the participation count.
    pub head: Vec<u8>,
    pub participants: Vec<u64>,
    pub progress: u8,
    pub session_key: Vec<u8>,
    /// Option0, MatchmakeParam (with its header), as sent.
    pub mid: Vec<u8>,
    pub started: u64,
    /// UserPassword .. SystemPasswordEnabled, as sent.
    pub tail: Vec<u8>,
    pub codeword: String,
    pub system_password: String,
}

static SESSIONS: Mutex<Option<HashMap<u32, Session>>> = Mutex::new(None);

fn with<T>(f: impl FnOnce(&mut HashMap<u32, Session>) -> T) -> T {
    let mut g = SESSIONS.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(HashMap::new))
}

/// Reads a String's raw bytes (length prefix included).
fn raw_string<'a>(i: &mut In<'a>) -> Option<&'a [u8]> {
    let start = i.pos;
    i.string()?;
    Some(&i.data[start..i.pos])
}

impl Session {
    /// Parses a MatchmakeSession (Gathering header, then its own header).
    pub fn parse(game: &str, i: &mut In) -> Option<Session> {
        let (gv, g) = i.structure()?;
        let mut gi = In::new(g);
        let gid = gi.u32()?;
        let owner = gi.u64()?;
        let host = gi.u64()?;
        let min = gi.u16()?;
        let max = gi.u16()?;
        let gathering_rest = g[gi.pos..].to_vec();
        let (version, m) = i.structure()?;
        let mut mi = In::new(m);
        let start = mi.pos;
        mi.u32()?; // game mode
        let n = mi.u32()? as usize; // attributes
        mi.take(n * 4)?;
        mi.u8()?; // open participation
        mi.u32()?; // system type
        mi.buffer()?; // application buffer
        let head = m[start..mi.pos].to_vec();
        let _count = mi.u32()?;
        let progress = mi.u8()?;
        let session_key = mi.buffer()?.to_vec();
        let mid_start = mi.pos;
        mi.u32()?; // option0
        mi.structure()?; // MatchmakeParam
        let mid = m[mid_start..mi.pos].to_vec();
        let started = mi.u64()?;
        let tail_start = mi.pos;
        raw_string(&mut mi)?; // user password
        mi.u32()?; // refer gid
        mi.u8()?; // user password enabled
        mi.u8()?; // system password enabled
        let tail = m[tail_start..mi.pos].to_vec();
        let codeword = mi.string().unwrap_or_default();
        Some(Session {
            game: game.to_string(),
            gid,
            owner,
            host,
            min,
            max,
            gathering_rest,
            gathering_version: gv,
            version,
            head,
            participants: Vec::new(),
            progress,
            session_key,
            mid,
            started,
            tail,
            codeword,
            system_password: String::new(),
        })
    }

    pub fn encode(&self, o: &mut Out) {
        let mut g = Out::default();
        g.u32(self.gid).u64(self.owner).u64(self.host).u16(self.min).u16(self.max).bytes(&self.gathering_rest);
        o.structure(self.gathering_version, &g);
        let mut m = Out::default();
        m.bytes(&self.head).u32(self.participants.len() as u32).u8(self.progress).buffer(&self.session_key);
        m.bytes(&self.mid).u64(self.started).bytes(&self.tail).string(&self.codeword);
        o.structure(self.version, &m);
    }
}

/// A Dodo-Code-style code: 5 characters, no look-alikes (0/O, 1/I...).
fn new_codeword() -> String {
    const CHARS: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXY0123456789";
    let r = crypto::random(5);
    let mut code: String = r.iter().map(|b| CHARS[*b as usize % CHARS.len()] as char).collect();
    // Never all digits (codes start with a letter).
    if code.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        code.replace_range(0..1, "H");
    }
    code
}

/// CreateMatchmakeSessionWithParam: the creator owns, hosts and joins it.
pub fn create_with_param(game: &str, pid: u64, p: &[u8]) -> Option<(Vec<u8>, u32)> {
    let mut i = In::new(p);
    let (_, param) = i.structure()?;
    let mut pi = In::new(param);
    let s = Session::parse(game, &mut pi)?;
    Some(open_session(game, pid, s))
}

/// AutoMatchmakeWithParam_Postpone (Smash's Quickplay): the player joins an
/// open session of this game in the same game mode with room left, or opens
/// a new one from the session they sent. Returns the session, its id, its
/// owner and its player count.
pub fn auto_matchmake(game: &str, pid: u64, p: &[u8]) -> Option<(Vec<u8>, u32, u64, usize)> {
    let mut i = In::new(p);
    let (_, param) = i.structure()?;
    let mut pi = In::new(param);
    let source = Session::parse(game, &mut pi)?;
    let mode = Head::read(&source.head)?.game_mode;
    // Out of any session it was in (a search that starts again).
    leave_all(pid);
    let found = with(|m| {
        m.values()
            .filter(|s| s.game == game && !s.participants.contains(&pid) && s.participants.len() < s.max as usize)
            .filter(|s| Head::read(&s.head).is_some_and(|h| h.open != 0 && h.game_mode == mode))
            .map(|s| s.gid)
            .min()
    });
    if let Some(gid) = found {
        let (reply, owner, count) = join(gid, pid)?;
        return Some((reply, gid, owner, count));
    }
    let (reply, gid) = open_session(game, pid, source);
    Some((reply, gid, pid, 1))
}

/// Sessions one player may have open (games have one or two).
const PER_PLAYER: usize = 8;

/// Stores a new session the player owns, hosts and is in.
fn open_session(game: &str, pid: u64, mut s: Session) -> (Vec<u8>, u32) {
    // Too many: the player's oldest ones end.
    with(|m| {
        let mut mine: Vec<(u64, u32)> = m.values().filter(|s| s.owner == pid).map(|s| (s.started, s.gid)).collect();
        mine.sort();
        for (_, gid) in mine.iter().take((mine.len() + 1).saturating_sub(PER_PLAYER)) {
            m.remove(gid);
        }
    });
    let gid = with(|m| {
        let mut gid = 0;
        while gid == 0 || m.contains_key(&gid) {
            gid = u32::from_le_bytes(crypto::random(4).try_into().unwrap()) & 0x7fff_ffff;
        }
        gid
    });
    s.gid = gid;
    s.owner = pid;
    s.host = pid;
    s.participants = vec![pid];
    s.session_key = crypto::random(32);
    if crate::trace() {
        log(format!("nex {game}: session key {}", s.session_key.iter().map(|b| format!("{b:02x}")).collect::<String>()));
    }
    s.started = datetime(now_unix());
    // Scripted tests: SWRC_NEX_CODE fixes the code while it's free.
    let fixed = std::env::var("SWRC_NEX_CODE").ok();
    s.codeword = with(|m| loop {
        let c = match &fixed {
            Some(f) if !m.values().any(|x| &x.codeword == f) => f.clone(),
            _ => new_codeword(),
        };
        if !m.values().any(|x| x.codeword == c) {
            break c;
        }
    });
    log(format!("nex {game}: session {gid} created by {pid}, code {}", crate::traced(&s.codeword)));
    let mut o = Out::default();
    s.encode(&mut o);
    with(|m| m.insert(gid, s));
    (o.0, gid)
}

/// The session with this id, encoded.
pub fn find(gid: u32) -> Option<Vec<u8>> {
    with(|m| {
        m.get(&gid).map(|s| {
            let mut o = Out::default();
            s.encode(&mut o);
            o.0
        })
    })
}

/// A session's code (Dodo Code, arena ID).
/// A session's code and creation time.
pub fn codeword(gid: u32) -> Option<(String, u64)> {
    with(|m| m.get(&gid).map(|s| (s.codeword.clone(), s.started)))
}

pub fn by_codeword(game: &str, code: &str) -> Option<u32> {
    with(|m| m.values().find(|s| s.game == game && s.codeword.eq_ignore_ascii_case(code)).map(|s| s.gid))
}

/// The session fields in `head` a game can change on their own.
pub struct Head {
    pub game_mode: u32,
    pub attributes: Vec<u32>,
    pub open: u8,
    pub system_type: u32,
    pub application_buffer: Vec<u8>,
}

impl Head {
    fn read(b: &[u8]) -> Option<Head> {
        let mut h = In::new(b);
        let game_mode = h.u32()?;
        let k = h.u32()? as usize;
        let attributes = (0..k).map(|_| h.u32()).collect::<Option<_>>()?;
        Some(Head { game_mode, attributes, open: h.u8()?, system_type: h.u32()?, application_buffer: h.buffer()?.to_vec() })
    }

    fn write(&self) -> Vec<u8> {
        let mut o = Out::default();
        o.u32(self.game_mode).u32(self.attributes.len() as u32);
        for a in &self.attributes {
            o.u32(*a);
        }
        o.u8(self.open).u32(self.system_type).buffer(&self.application_buffer);
        o.0
    }
}

/// Changes a session's head fields (UpdateApplicationBuffer,
/// UpdateMatchmakeSessionAttribute, Open/CloseParticipation...). False if
/// there's no such session.
pub fn edit_head(gid: u32, f: impl FnOnce(&mut Head)) -> bool {
    with(|m| {
        let Some(s) = m.get_mut(&gid) else { return false };
        let Some(mut h) = Head::read(&s.head) else { return false };
        f(&mut h);
        s.head = h.write();
        true
    })
}

/// Applies UpdateMatchmakeSessionPart: the fields its flag names
/// (attributes 1, open participation 2, application buffer 4, progress 8,
/// game mode 0x80, description 0x100, min/max 0x200/0x400, codeword 0x4000).
pub fn update_part(p: &[u8]) -> Option<u32> {
    let (_, u) = In::new(p).structure()?;
    let mut i = In::new(u);
    let gid = i.u32()?;
    let flag = i.u32()?;
    let n = i.u32()? as usize;
    let mut attrs = Vec::new();
    for _ in 0..n {
        attrs.push(i.u32()?);
    }
    let open = i.u8()?;
    let app = i.buffer()?.to_vec();
    let progress = i.u8()?;
    i.structure()?; // matchmake param
    i.u64()?; // started time
    i.string()?; // user password
    let game_mode = i.u32()?;
    i.string()?; // description
    let min = i.u16()?;
    let max = i.u16()?;
    i.u32()?; // system type
    i.u32()?; // policy
    i.u32()?; // policy argument
    let code = i.string().unwrap_or_default();
    with(|m| {
        let s = m.get_mut(&gid)?;
        // head: game mode, attributes, open participation, system type, app buffer
        let mut h = In::new(&s.head);
        let mut old_mode = h.u32()?;
        let k = h.u32()? as usize;
        let mut old_attrs: Vec<u32> = (0..k).map(|_| h.u32()).collect::<Option<_>>()?;
        let mut old_open = h.u8()?;
        let system_type = h.u32()?;
        let mut old_app = h.buffer()?.to_vec();
        if flag & 1 != 0 {
            old_attrs = attrs;
        }
        if flag & 2 != 0 {
            old_open = open;
        }
        if flag & 4 != 0 {
            old_app = app;
        }
        if flag & 8 != 0 {
            s.progress = progress;
        }
        if flag & 0x80 != 0 {
            old_mode = game_mode;
        }
        if flag & 0x200 != 0 {
            s.min = min;
        }
        if flag & 0x400 != 0 {
            s.max = max;
        }
        if flag & 0x4000 != 0 && !code.is_empty() {
            s.codeword = code.chars().filter(|c| !c.is_control()).take(64).collect();
        }
        let mut o = Out::default();
        o.u32(old_mode).u32(old_attrs.len() as u32);
        for a in &old_attrs {
            o.u32(*a);
        }
        o.u8(old_open).u32(system_type).buffer(&old_app);
        s.head = o.0;
        log(format!("nex {}: session {gid} updated (flags 0x{flag:x}): open {old_open}, code {}", s.game, crate::traced(&s.codeword)));
        Some(gid)
    })
}

/// The game's own code for a session (it picks one and sends it in an
/// update; that is the code players see and type).
pub fn set_codeword(gid: u32, code: &str) -> bool {
    with(|m| match m.get_mut(&gid) {
        Some(s) => {
            log(format!("nex {}: session {gid} code {} -> {}", s.game, crate::traced(&s.codeword), crate::traced(code)));
            s.codeword = code.to_string();
            true
        }
        None => false,
    })
}

/// The last code-like string (five letters or digits) in a message.
pub fn find_code(b: &[u8]) -> Option<String> {
    (0..b.len().saturating_sub(7)).rev().find_map(|i| {
        let w = &b[i..i + 8];
        (w[0] == 6 && w[1] == 0 && w[7] == 0 && w[2..7].iter().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()))
            .then(|| String::from_utf8_lossy(&w[2..7]).into_owned())
    })
}

/// Adds a player; returns the session (encoded), its owner and how many
/// players it has.
pub fn join(gid: u32, pid: u64) -> Option<(Vec<u8>, u64, usize)> {
    with(|m| {
        let s = m.get_mut(&gid)?;
        if !s.participants.contains(&pid) {
            s.participants.push(pid);
        }
        let mut o = Out::default();
        s.encode(&mut o);
        Some((o.0, s.owner, s.participants.len()))
    })
}

/// Whether a player is in a session or owns it. None: no such session.
pub fn is_in(gid: u32, pid: u64) -> Option<bool> {
    with(|m| m.get(&gid).map(|s| s.owner == pid || s.host == pid || s.participants.contains(&pid)))
}

pub fn participants(gid: u32) -> Option<Vec<u64>> {
    with(|m| m.get(&gid).map(|s| s.participants.clone()))
}

/// Each player's station URLs: the local one (its address and port inside
/// its home) and the public one (as other homes reach it).
static STATIONS: Mutex<Option<HashMap<u64, Vec<String>>>> = Mutex::new(None);

pub fn set_station(pid: u64, urls: Vec<String>) {
    let mut g = STATIONS.lock().unwrap_or_else(|e| e.into_inner());
    g.get_or_insert_with(HashMap::new).insert(pid, urls);
}

/// A player who signed out can't be reached any more.
pub fn forget_station(pid: u64) {
    if let Some(m) = STATIONS.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        m.remove(&pid);
    }
}

/// The value of a key in a station URL.
pub fn url_key<'a>(url: &'a str, key: &str) -> Option<&'a str> {
    let rest = url.split_once(":/").map(|(_, r)| r).unwrap_or(url);
    rest.split(';').find_map(|kv| kv.split_once('=').filter(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v))
}

/// Keeps a player's addresses once its game has done its NAT check.
pub fn set_both(pid: u64, local: String, public: String) {
    set_station(pid, vec![local, public]);
}

/// A player's local and public station URLs.
pub fn both_of(pid: u64) -> Option<(String, String)> {
    let g = STATIONS.lock().unwrap_or_else(|e| e.into_inner());
    let l = g.as_ref()?.get(&pid)?;
    Some((l.first()?.clone(), l.last()?.clone()))
}

/// Whether two players are in one home, behind one router: the same public
/// address, other local ones. (Local alone says nothing: every home has a
/// 192.168.1.10.)
pub fn one_home(a: u64, b: u64) -> bool {
    let (Some((la, pa)), Some((lb, pb))) = (both_of(a), both_of(b)) else { return false };
    let at = |u: &str| url_key(u, "address").map(str::to_owned);
    a != b && at(&pa) == at(&pb) && at(&la) != at(&lb)
}

/// A game's Pia packet seen by the NAT check (`ip`:`port`, its station's
/// variable id `cid`): a player at that address whose stations have no id yet
/// (it never sent ReplaceURL) gets that port and id, so players who join
/// later can connect to it (a joiner names the host's id in its connection
/// request; the host ignores a request with another). Only when exactly one
/// such player is at that address. Returns the player and its new URL.
pub fn learn_from_packet(ip: std::net::IpAddr, port: u16, cid: u32) -> Option<(u64, String)> {
    if cid == 0 {
        return None;
    }
    let mut g = STATIONS.lock().unwrap_or_else(|e| e.into_inner());
    let map = g.as_mut()?;
    let ip = ip.to_string();
    let mut found = map
        .iter()
        .filter(|(_, l)| l.iter().any(|u| url_key(u, "address") == Some(ip.as_str())))
        // (With an address outside its home, the game names its id for the
        // public URL only.)
        .filter(|(_, l)| l.iter().all(|u| url_key(u, "CID").is_none()))
        .map(|(pid, _)| *pid);
    let pid = found.next()?;
    if found.next().is_some() {
        return None;
    }
    let (port, cid) = (port.to_string(), cid.to_string());
    let list = map.get_mut(&pid)?;
    for u in list.iter_mut() {
        *u = with_key(&with_key(u, "port", &port), "CID", &cid);
    }
    Some((pid, list[0].clone()))
}

/// A station URL with one key set (added if missing).
pub fn with_key(url: &str, key: &str, value: &str) -> String {
    let (scheme, rest) = url.split_once(":/").unwrap_or(("prudp", url));
    let mut parts: Vec<String> = rest.split(';').filter(|p| !p.is_empty()).map(String::from).collect();
    match parts.iter_mut().find(|p| p.split('=').next().unwrap_or("").eq_ignore_ascii_case(key)) {
        Some(p) => *p = format!("{key}={value}"),
        None => parts.push(format!("{key}={value}")),
    }
    format!("{scheme}:/{}", parts.join(";"))
}

/// A player's first (local) station URL.
pub fn station_of(pid: u64) -> Option<String> {
    let g = STATIONS.lock().unwrap_or_else(|e| e.into_inner());
    g.as_ref()?.get(&pid)?.first().cloned()
}

/// The session host's station URL (what `joiner` connects to). Just one:
/// given both, the joiner compares the two with what the host says of
/// itself and leaves at once ("Unable to enter arena"). A player in the
/// host's own home gets the address inside it: many routers don't send a
/// packet for their own outside address back in.
pub fn station_urls(gid: u32, joiner: u64) -> Option<Vec<String>> {
    let host = with(|m| m.get(&gid).map(|s| s.host))?;
    let Some((local, public)) = both_of(host) else { return Some(Vec::new()) };
    Some(vec![if one_home(host, joiner) { with_key(&local, "type", "2") } else { public }])
}

/// Who a station URL belongs to (its PID, or a known station's text).
pub fn pid_of_url(url: &str) -> Option<u64> {
    for kv in url.split(|c| c == ';' || c == '/') {
        if let Some(v) = kv.strip_prefix("PID=").or_else(|| kv.strip_prefix("pid=")) {
            if let Ok(p) = v.parse() {
                return Some(p);
            }
        }
    }
    let g = STATIONS.lock().unwrap_or_else(|e| e.into_inner());
    g.as_ref()?.iter().find(|(_, u)| u.iter().any(|u| u == url)).map(|(p, _)| *p)
}

/// A player leaves every session (disconnect); empty sessions end.
pub fn leave_all(pid: u64) {
    with(|m| {
        for s in m.values_mut() {
            s.participants.retain(|p| *p != pid);
        }
        m.retain(|gid, s| {
            let keep = !s.participants.is_empty() && s.owner != pid;
            if !keep {
                log(format!("nex {}: session {gid} ended", s.game));
            }
            keep
        });
    })
}

/// One player leaves one session; an empty one ends.
pub fn leave(gid: u32, pid: u64) {
    let ended = with(|m| {
        let s = m.get_mut(&gid)?;
        s.participants.retain(|p| *p != pid);
        if s.participants.is_empty() { m.remove(&gid) } else { None }
    });
    if let Some(s) = ended {
        log(format!("nex {}: session {gid} ended", s.game));
    }
}

/// `pid` closes a session: its owner ends it; so does a player left in it
/// when the owner is gone. Any other player in it only leaves; one who
/// isn't in it changes nothing.
pub fn close(gid: u32, pid: u64) {
    let ends = with(|m| m.get(&gid).map(|s| s.owner == pid || (s.participants.contains(&pid) && !s.participants.contains(&s.owner))));
    match ends {
        Some(true) => remove(gid),
        Some(false) => leave(gid, pid),
        None => {}
    }
}

fn remove(gid: u32) {
    if let Some(s) = with(|m| m.remove(&gid)) {
        log(format!("nex {}: session {gid} closed", s.game));
    }
}

pub fn set_system_password(gid: u32) -> Option<String> {
    with(|m| {
        let s = m.get_mut(&gid)?;
        if s.system_password.is_empty() {
            s.system_password = crate::store::secret(16);
        }
        Some(s.system_password.clone())
    })
}

#[cfg(test)]
pub mod tests {
    use super::*;

    #[test]
    fn finds_the_code_in_a_search() {
        let h = "00560000000600000001000001000001000001000001000001000002003200020031000500312c3132000200310000010100000000010000040000000000000001010000000006004d575852530000080000000000000010000000";
        let b: Vec<u8> = (0..h.len()).step_by(2).map(|i| u8::from_str_radix(&h[i..i + 2], 16).unwrap()).collect();
        assert_eq!(find_code(&b).as_deref(), Some("MWXRS"));
        assert_eq!(find_code(b"\x05\x001,12\x00\x00\x00"), None);
    }

    #[test]
    fn learns_a_station_from_its_packets() {
        // Distinct test addresses (the store is shared by the tests).
        let host = 0x5eed_0001;
        set_station(host, vec![
            "prudp:/address=127.9.0.3;port=1;Pl=3;natf=0;PID=1".into(),
            "prudp:/address=127.9.0.3;port=1;Pl=3;type=3".into(),
        ]);
        let ip: std::net::IpAddr = "127.9.0.3".parse().unwrap();
        assert!(learn_from_packet(ip, 53864, 0).is_none(), "no id, nothing learned");
        let (pid, url) = learn_from_packet(ip, 53864, 2614379856).unwrap();
        assert_eq!(pid, host);
        assert_eq!(url, "prudp:/address=127.9.0.3;port=53864;Pl=3;natf=0;PID=1;CID=2614379856");
        assert_eq!(station_urls_of(host)[1], "prudp:/address=127.9.0.3;port=53864;Pl=3;type=3;CID=2614379856");
        // Known now: later packets change nothing.
        assert!(learn_from_packet(ip, 1111, 7).is_none());
        // Two players without ids at one address: unknown which one.
        set_station(0x5eed_0002, vec!["prudp:/address=127.9.0.5;port=1".into()]);
        set_station(0x5eed_0003, vec!["prudp:/address=127.9.0.5;port=1".into()]);
        assert!(learn_from_packet("127.9.0.5".parse().unwrap(), 2, 3).is_none());
    }

    #[test]
    fn players_in_one_home_meet_inside_it() {
        let at = |pid, local: &str, public: &str| set_both(pid, format!("prudp:/address={local};port=5;PID={pid}"), format!("prudp:/address={public};port=9;PID={pid};type=2"));
        let (host, brother, friend, alike) = (0x5eed_0011, 0x5eed_0012, 0x5eed_0013, 0x5eed_0014);
        at(host, "192.168.1.10", "203.0.113.9");
        at(brother, "192.168.1.11", "203.0.113.9");
        at(friend, "192.168.50.4", "198.51.100.7");
        at(alike, "192.168.1.10", "198.51.100.8");
        let (_, gid) = {
            let p = auto_request(0x5eed_41, 4);
            let (reply, gid, _, _) = auto_matchmake("home-test", host, &p).unwrap();
            (reply, gid)
        };
        let seen = |by| station_urls(gid, by).unwrap();
        assert_eq!(seen(brother), [format!("prudp:/address=192.168.1.10;port=5;PID={host};type=2")]);
        for other in [friend, alike] {
            assert_eq!(seen(other), [format!("prudp:/address=203.0.113.9;port=9;PID={host};type=2")]);
        }
        // On one machine or network: one address, as it was.
        at(host, "192.168.1.10", "192.168.1.10");
        at(brother, "192.168.1.11", "192.168.1.11");
        assert!(seen(brother)[0].contains("address=192.168.1.10;port=9"));
    }

    fn station_urls_of(pid: u64) -> Vec<String> {
        STATIONS.lock().unwrap().as_ref().unwrap()[&pid].clone()
    }

    /// An AutoMatchmakeParam request around a session in this game mode
    /// for up to `max` players.
    pub fn auto_request(mode: u32, max: u16) -> Vec<u8> {
        let mut g = Out::default();
        g.u32(0).u64(0).u64(0).u16(2).u16(max).u32(0).u32(0).u32(0).u32(0).string("");
        let mut m = Out::default();
        m.u32(mode).u32(1).u32(mode).u8(1).u32(2).buffer(&[]).u32(0).u8(0).buffer(&[]);
        m.u32(0).structure(0, &Out::default()).u64(0).string("").u32(0).u8(0).u8(0).string("");
        let mut sess = Out::default();
        sess.structure(0, &g).structure(0, &m);
        let mut o = Out::default();
        o.structure(0, &sess);
        o.0
    }

    #[test]
    fn quickplay_pairs_waiting_players() {
        // A mode no other test uses (the session store is shared).
        let (mode, a, b, c) = (0x5eed_40, 0x5eed_0401, 0x5eed_0402, 0x5eed_0403);
        let (_, gid, owner, n) = auto_matchmake("smash-test", a, &auto_request(mode, 2)).unwrap();
        assert_eq!((owner, n), (a, 1), "the first player opens a session");
        let (_, gid2, owner2, n2) = auto_matchmake("smash-test", b, &auto_request(mode, 2)).unwrap();
        assert_eq!((gid2, owner2, n2), (gid, a, 2), "the second joins it");
        let (_, gid3, owner3, _) = auto_matchmake("smash-test", c, &auto_request(mode, 2)).unwrap();
        assert!(gid3 != gid && owner3 == c, "a full session is skipped");
        let (_, gid4, _, _) = auto_matchmake("other-game", 0x5eed_0404, &auto_request(mode, 2)).unwrap();
        assert!(gid4 != gid3, "other games' sessions are never joined");
        let (_, gid5, _, _) = auto_matchmake("smash-test", 0x5eed_0405, &auto_request(mode + 1, 2)).unwrap();
        assert!(gid5 != gid3, "nor sessions of another mode");
    }

    #[test]
    fn codewords_are_five_safe_characters() {
        for _ in 0..50 {
            let c = new_codeword();
            assert_eq!(c.len(), 5);
            assert!(c.chars().all(|ch| !"OIZ".contains(ch)));
            assert!(c.chars().next().unwrap().is_ascii_alphabetic());
        }
    }
}
