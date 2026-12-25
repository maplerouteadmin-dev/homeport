//! RMC calls: the ticket service (authentication server) and the secure
//! server's protocols. Every call is logged; ones not handled yet answer
//! "not implemented", so the log shows what a game needs next.

use super::crypto;
use super::stream::{In, Out, datetime, now_unix};
use super::{Conn, GameServer};
use crate::log;

/// The secure server's own account ("Quazal Rendez-Vous" on Switch).
pub const RENDEZ_VOUS_PID: u64 = 257049437023956657;

const CORE_NOT_IMPLEMENTED: u32 = 0x8001_0002;
const RV_INVALID_USERNAME: u32 = 0x8003_0064;
const RV_INVALID_PASSWORD: u32 = 0x8003_0065;
/// RendezVous::PermissionDenied.
const RV_PERMISSION_DENIED: u32 = 0x8003_006a;
/// The biggest fighter record kept (Smash's are 25 bytes).
const MAX_RECORD: usize = 4 << 10;
const INVALID_ARGUMENT: u32 = 0x8001_000a;
/// RendezVous::SessionVoid: no such session.
const RV_SESSION_VOID: u32 = 0x8003_006c;

/// Handles one RMC request message; returns the response message, if any.
pub fn call(server: &GameServer, conn: &mut Conn, port: u8, msg: &[u8]) -> Option<Vec<u8>> {
    let mut i = In::new(msg);
    let _size = i.u32()?;
    let proto_byte = i.u8()?;
    if proto_byte & 0x80 == 0 {
        log(format!("nex {}: unexpected RMC response from the game", server.game));
        return None;
    }
    let mut proto = (proto_byte & 0x7f) as u16;
    if proto == 0x7f {
        proto = i.u16()?;
    }
    let call_id = i.u32()?;
    let method = i.u32()?;
    let params = &msg[i.pos..];
    let result = dispatch(server, conn, port, proto, method, params);
    let mut body = Out::default();
    if proto < 0x7f {
        body.u8(proto as u8);
    } else {
        body.u8(0x7f).u16(proto);
    }
    match result {
        Ok(data) => {
            log(format!("nex {}: {proto}.{method} -> ok ({} bytes)", server.game, data.len()));
            if crate::trace() {
                if !params.is_empty() && proto != 10 {
                    log(format!("nex {}:   params {}", server.game, hex(&params[..params.len().min(4000)])));
                }
                if !data.is_empty() && proto != 10 {
                    log(format!("nex {}:   reply {}", server.game, hex(&data[..data.len().min(4000)])));
                }
            }
            body.u8(1).u32(call_id).u32(method | 0x8000).bytes(&data);
        }
        Err(code) => {
            // (A sign-in's parameters hold the player's proof and the
            // invite's key: never in the log.)
            let shown = if proto == 10 || !crate::trace() { String::new() } else { format!("; params {}", hex(&params[..params.len().min(600)])) };
            log(format!("nex {}: {proto}.{method} -> error 0x{code:08x}{shown}", server.game));
            body.u8(0).u32(code).u32(call_id);
        }
    }
    let mut out = Out::default();
    out.u32(body.0.len() as u32).bytes(&body.0);
    Some(out.0)
}

/// Data store: no object with that id.
const DATASTORE_NOT_FOUND: u32 = 0x8069_0004;

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The session id a call that changes a session starts with, if the caller
/// is in that session (or owns it).
fn own_session(conn: &Conn, p: &[u8]) -> Result<u32, u32> {
    let gid = In::new(p).u32().ok_or(INVALID_ARGUMENT)?;
    may_change(conn, gid).map(|()| gid)
}

fn may_change(conn: &Conn, gid: u32) -> Result<(), u32> {
    match super::matchmake::is_in(gid, conn.pid) {
        None => Err(RV_SESSION_VOID),
        Some(false) => {
            log(format!("nex: {} may not change session {gid}: not in it", conn.pid));
            Err(RV_PERMISSION_DENIED)
        }
        Some(true) => Ok(()),
    }
}

fn dispatch(server: &GameServer, conn: &mut Conn, port: u8, proto: u16, method: u32, p: &[u8]) -> Result<Vec<u8>, u32> {
    // The sign-in server gives out tickets, the game server is for players
    // who came with one.
    if (port == 1) != (proto == 10) || (port != 1 && conn.pid == 0) {
        return Err(CORE_NOT_IMPLEMENTED);
    }
    match (port, proto, method) {
        // Ticket service: ValidateAndRequestTicketWithParam.
        (1, 10, 6) => validate_and_request_ticket(server, conn, p),
        (1, 10, 3) => request_ticket(server, conn, p),
        // Secure connection: Register / RegisterEx.
        (_, 11, 1 | 4) => register(conn, p),
        // Secure connection: TestConnectivity / UpdateURLs / ReplaceURL / SendReport.
        // ReplaceURL: the game's real address once it knows it.
        (_, 11, 7) => {
            let mut i = In::new(p);
            let (old, new) = (i.string().ok_or(INVALID_ARGUMENT)?, i.string().ok_or(INVALID_ARGUMENT)?);
            keep_station(conn, &new);
            log(format!("nex {}: {} replaces {} with {}", server.game, conn.pid, crate::plain(&old), crate::plain(&new)));
            Ok(Vec::new())
        }
        (_, 11, 5 | 6 | 8) => Ok(Vec::new()),
        // Utility: GetIntegerSettings / GetStringSettings (index) -> an
        // empty map: no server-side settings, the game keeps its defaults.
        (_, 110, 7 | 8) => Ok(empty_list()),
        // Smash: data store 61 (no parameters) at sign-in. Its answer isn't
        // documented; an empty one is tried.
        (_, 115, 61) => Ok(Vec::new()),
        // Smash's Quickplay checks (answers as the GPL-3 OpenSmash-Ultimate
        // server gives them, written here from its description):
        // Utility 9 {u32, u32, String} -> {u32, u32, u32}; 10 -> {u16 0,
        // u32 -1}; 11 -> 0. Without them: "You can't play online battles
        // right now".
        (_, 110, 9) => {
            let mut d = Out::default();
            d.u32(0).u32(0).u32(0);
            let mut o = Out::default();
            o.structure(0, &d);
            Ok(o.0)
        }
        (_, 110, 10) => {
            let mut d = Out::default();
            d.u16(0).u32(u32::MAX);
            let mut o = Out::default();
            o.structure(0, &d);
            Ok(o.0)
        }
        (_, 110, 11) => Ok(vec![0; 4]),
        // Data store GetMeta: no stored objects.
        (_, 115, 8) => Err(DATASTORE_NOT_FOUND),
        // PostMetaBinary (Smash's match report): kept nowhere; the player's
        // id as the data id.
        (_, 115, 21) => {
            let mut o = Out::default();
            o.u64(conn.pid);
            Ok(o.0)
        }
        // Smash's fighter records (GSP): 82 posts one {u8 fighter, ...},
        // 84 gives the player's back (Map<u8, record>, then a structure
        // {u32, u32, u32, u64}). Kept in the server's store.
        (_, 115, 82) => {
            let (_, rec) = In::new(p).structure().ok_or(INVALID_ARGUMENT)?;
            let fighter = *rec.first().ok_or(INVALID_ARGUMENT)?;
            let owner = format!("{}/{}/", server.game, conn.pid);
            let key = format!("{owner}{fighter}");
            if rec.len() > MAX_RECORD || server.store.change(|d| d.keep_blob(true, &owner, key, rec.to_vec())).is_err() {
                log(format!("nex {}: no room for a fighter record of {}", server.game, conn.pid));
            }
            Ok(Vec::new())
        }
        (_, 115, 84) => {
            let prefix = format!("{}/{}/", server.game, conn.pid);
            let mut mine: Vec<(u8, Vec<u8>)> = server.store.read(|d| {
                d.fighter_records.range(prefix.clone()..).take_while(|(k, _)| k.starts_with(&prefix)).filter_map(|(k, r)| Some((k[prefix.len()..].parse().ok()?, r.clone()))).collect()
            });
            mine.sort();
            let mut o = Out::default();
            o.u32(mine.len() as u32);
            for (f, r) in &mine {
                let mut d = Out::default();
                d.bytes(r);
                o.u8(*f).structure(0, &d);
            }
            let mut d = Out::default();
            d.u32(0).u32(0).u32(0).u64(0);
            o.structure(0, &d);
            Ok(o.0)
        }
        // Smash's other data store calls: 60 -> 0,
        // 95 -> {bool false}.
        (_, 115, 60) => Ok(vec![0; 4]),
        // Calls Smash makes that need no answer (38 during a match).
        (_, 115, 3 | 6 | 11 | 18 | 22 | 26 | 31 | 32 | 37 | 38 | 41 | 51 | 56 | 57 | 58 | 74 | 76 | 78 | 79 | 83 | 86 | 89 | 91 | 92 | 94 | 96 | 97) => Ok(Vec::new()),
        (_, 115, 95) => {
            let mut d = Out::default();
            d.u8(0);
            let mut o = Out::default();
            o.structure(0, &d);
            Ok(o.0)
        }
        // Matchmake extension: friends' notifications (none yet); posting
        // our own notification.
        (_, 109, 13) => Ok(empty_list()),
        (_, 109, 9) => Ok(Vec::new()),
        // Sessions: create, look up, system password, join.
        (_, 109, 38) => {
            let (reply, gid) = super::matchmake::create_with_param(&server.game, conn.pid, p).ok_or(INVALID_ARGUMENT)?;
            // The owner hears that it joined (Pia waits for this).
            let pid = conn.pid;
            notify(conn, pid, 3001, gid as u64, pid, "", 1);
            Ok(reply)
        }
        (_, 109, 41) => {
            let gid = In::new(p).u32().ok_or(INVALID_ARGUMENT)?;
            super::matchmake::find(gid).ok_or(RV_SESSION_VOID)
        }
        (_, 109, 36) => {
            let gid = own_session(conn, p)?;
            let pw = super::matchmake::set_system_password(gid).ok_or(RV_SESSION_VOID)?;
            let mut o = Out::default();
            o.string(&pw);
            Ok(o.0)
        }
        (_, 109, 37) => Ok(Vec::new()),
        // Smash: find an arena by its ID (a structure: the ID, then search
        // options) -> the session id with that code, 0 if none (the game
        // then fetches it with 109.48).
        (_, 109, 56) => {
            let (_, param) = In::new(p).structure().ok_or(INVALID_ARGUMENT)?;
            let code = In::new(param).string().ok_or(INVALID_ARGUMENT)?;
            let found = super::matchmake::by_codeword(&server.game, &code);
            log(format!("nex {}: arena search for {}: {found:?}", server.game, crate::traced(&code)));
            let mut o = Out::default();
            o.u32(found.ok_or(RV_SESSION_VOID)?);
            Ok(o.0)
        }
        // Smash: an arena's ID (session id -> Struct{code, DateTime}; the
        // ring shows the code as "ID:").
        (_, 109, 55) => {
            let gid = In::new(p).u32().ok_or(INVALID_ARGUMENT)?;
            let (code, started) = super::matchmake::codeword(gid).ok_or(RV_SESSION_VOID)?;
            let mut d = Out::default();
            d.string(&code).u64(started);
            let mut o = Out::default();
            o.structure(0, &d);
            Ok(o.0)
        }
        // Smash: the matchmaking group of a queue mode. The game puts it in
        // session and search attribute 0 and tests `1 << group` against its
        // policy masks, so 0 hides everything; one group per mode (as the
        // MIT-licensed ssbu-oof server does).
        (_, 109, 58) => {
            let mode = In::new(p).u32().ok_or(INVALID_ARGUMENT)?;
            if !matches!(mode, 1 | 2 | 3 | 5 | 7 | 13) {
                return Err(INVALID_ARGUMENT);
            }
            let mut o = Out::default();
            o.u32(mode);
            Ok(o.0)
        }
        // AutoMatchmakeWithParam_Postpone (Smash's Quickplay): join a
        // waiting player's session or open one; notifications as for
        // create and join.
        (_, 109, 40) => {
            let pid = conn.pid;
            let (reply, gid, owner, count) = super::matchmake::auto_matchmake(&server.game, pid, p).ok_or(INVALID_ARGUMENT)?;
            log(format!("nex {}: {pid} matched into session {gid} (owner {owner}, {count} players)", server.game));
            if owner == pid {
                notify(conn, pid, 3001, gid as u64, pid, "", 1);
            } else {
                notify(conn, pid, 3001, gid as u64, pid, "", count as u64);
                for other in super::matchmake::participants(gid).unwrap_or_default() {
                    if other != pid {
                        post_notify(other, pid, 3001, gid as u64, pid, "", count as u64);
                        notify(conn, other, 3001, gid as u64, other, "", count as u64);
                    }
                }
            }
            Ok(reply)
        }
        // Find sessions by id.
        (_, 109, 49) => {
            let gid = In::new(p).u32().ok_or(INVALID_ARGUMENT)?;
            super::matchmake::find(gid).ok_or(RV_SESSION_VOID)
        }
        (_, 109, 48) => {
            let mut i = In::new(p);
            let n = i.u32().ok_or(INVALID_ARGUMENT)?;
            let mut found = Vec::new();
            for _ in 0..n {
                if let Some(s) = super::matchmake::find(i.u32().ok_or(INVALID_ARGUMENT)?) {
                    found.push(s);
                }
            }
            let mut o = Out::default();
            o.u32(found.len() as u32);
            for f in found {
                o.bytes(&f);
            }
            Ok(o.0)
        }
        // JoinMatchmakeSessionWithParam: the owner hears about the newcomer.
        (_, 109, 39) => {
            let (_, param) = In::new(p).structure().ok_or(INVALID_ARGUMENT)?;
            let gid = In::new(param).u32().ok_or(INVALID_ARGUMENT)?;
            let pid = conn.pid;
            let (reply, owner, count) = super::matchmake::join(gid, pid).ok_or(RV_SESSION_VOID)?;
            log(format!("nex {}: {pid} joins session {gid} (owner {owner}, {count} players)", server.game));
            if owner != pid {
                // Everyone hears of the newcomer (ACNH sessions ask for that),
                // and the newcomer of everyone already there.
                notify(conn, pid, 3001, gid as u64, pid, "", count as u64);
                for other in super::matchmake::participants(gid).unwrap_or_default() {
                    if other != pid {
                        post_notify(other, pid, 3001, gid as u64, pid, "", count as u64);
                        // From the player already there (Nintendo's servers
                        // name the existing participant as the source).
                        notify(conn, other, 3001, gid as u64, other, "", count as u64);
                    }
                }
            }
            Ok(reply)
        }
        // Match making: the participants' station URLs.
        (_, 21, 41) => {
            let gid = own_session(conn, p)?;
            let urls = super::matchmake::station_urls(gid, conn.pid).ok_or(RV_SESSION_VOID)?;
            let mut o = Out::default();
            o.u32(urls.len() as u32);
            for u in &urls {
                o.string(u);
            }
            log(format!("nex {}: session {gid} stations {urls:?}", server.game));
            Ok(o.0)
        }
        // NAT traversal: report properties / results (noted), and ask the
        // other station to probe us.
        (_, 3, 4 | 5 | 7) => Ok(Vec::new()),
        (_, 3, 1 | 3) => {
            let mut i = In::new(p);
            let n = i.u32().ok_or(INVALID_ARGUMENT)?;
            let mut targets = Vec::new();
            for _ in 0..n {
                targets.push(i.string().ok_or(INVALID_ARGUMENT)?);
            }
            let probe = if method == 3 { i.string().ok_or(INVALID_ARGUMENT)? } else { super::matchmake::station_of(conn.pid).unwrap_or_default() };
            if method == 3 {
                keep_station(conn, &probe);
            }
            let probe = local_probe(conn, probe);
            for t in &targets {
                if let Some(pid) = super::matchmake::pid_of_url(t) {
                    // A player in the same home answers inside it.
                    let probe = match super::matchmake::both_of(conn.pid) {
                        Some((local, _)) if super::matchmake::one_home(conn.pid, pid) => {
                            let k = |k| super::matchmake::url_key(&local, k).unwrap_or_default();
                            set_keys(&probe, &[("address", k("address")), ("port", k("port"))])
                        }
                        _ => probe.clone(),
                    };
                    let mut o = Out::default();
                    o.string(&probe);
                    super::post(pid, 3, 2, o.0);
                    log(format!("nex {}: {} asks {pid} to probe {}", server.game, conn.pid, crate::plain(&probe)));
                } else {
                    log(format!("nex {}: probe target with no player: {}", server.game, crate::plain(t)));
                }
            }
            Ok(Vec::new())
        }
        // Match making: UnregisterGathering(s) -> true.
        (_, 21, 2) => {
            let gid = In::new(p).u32().ok_or(INVALID_ARGUMENT)?;
            super::matchmake::close(gid, conn.pid);
            Ok(vec![1])
        }
        // Match Making Ext 50.1 EndParticipation(gid, message) -> bool: a
        // player leaves one gathering (Smash, leaving an arena).
        (_, 50, 1) => {
            let gid = In::new(p).u32().ok_or(INVALID_ARGUMENT)?;
            super::matchmake::leave(gid, conn.pid);
            Ok(vec![1])
        }
        (_, 21, 3) => {
            let mut i = In::new(p);
            let n = i.u32().ok_or(INVALID_ARGUMENT)?;
            for _ in 0..n {
                super::matchmake::close(i.u32().ok_or(INVALID_ARGUMENT)?, conn.pid);
            }
            Ok(vec![1])
        }
        // Open/close participation, update session/attributes: accepted.
        // UpdateMatchmakeSessionPart: carries the game's own Dodo Code.
        (_, 109, 44) => {
            let (_, u) = In::new(p).structure().ok_or(INVALID_ARGUMENT)?;
            own_session(conn, u)?;
            if super::matchmake::update_part(p).is_none() {
                log(format!("nex {}: session update not understood", server.game));
            }
            Ok(Vec::new())
        }
        // Browse (no holder, no range): search by code.
        (_, 109, 52) => {
            let found = super::matchmake::find_code(p)
                .and_then(|c| super::matchmake::by_codeword(&server.game, &c))
                .and_then(super::matchmake::find);
            log(format!("nex {}: search for {} -> {}", server.game, crate::traced(super::matchmake::find_code(p).unwrap_or_default()), if found.is_some() { "found" } else { "none" }));
            let mut o = Out::default();
            o.u32(found.is_some() as u32);
            if let Some(f) = found {
                o.bytes(&f);
            }
            Ok(o.0)
        }
        // Close/OpenParticipation (gid).
        (_, 109, 1 | 2) => {
            let gid = own_session(conn, p)?;
            super::matchmake::edit_head(gid, |h| h.open = (method == 2) as u8);
            Ok(Vec::new())
        }
        // ModifyCurrentGameAttribute (gid, index, value).
        (_, 109, 8) => {
            let mut i = In::new(p);
            let (gid, at, v) = (i.u32().ok_or(INVALID_ARGUMENT)?, i.u32().ok_or(INVALID_ARGUMENT)?, i.u32().ok_or(INVALID_ARGUMENT)?);
            may_change(conn, gid)?;
            super::matchmake::edit_head(gid, |h| {
                if let Some(a) = h.attributes.get_mut(at as usize) {
                    *a = v;
                }
            });
            Ok(Vec::new())
        }
        // UpdateApplicationBuffer (gid, buffer): Smash keeps an arena's
        // name and rules here, and joiners skip arenas without them.
        (_, 109, 11) => {
            let mut i = In::new(p);
            let gid = i.u32().ok_or(INVALID_ARGUMENT)?;
            let b = i.buffer().ok_or(INVALID_ARGUMENT)?.to_vec();
            may_change(conn, gid)?;
            super::matchmake::edit_head(gid, |h| h.application_buffer = b);
            Ok(Vec::new())
        }
        // UpdateMatchmakeSessionAttribute (gid, attributes).
        (_, 109, 12) => {
            let mut i = In::new(p);
            let gid = i.u32().ok_or(INVALID_ARGUMENT)?;
            let n = i.u32().ok_or(INVALID_ARGUMENT)?;
            let a: Vec<u32> = (0..n).map(|_| i.u32()).collect::<Option<_>>().ok_or(INVALID_ARGUMENT)?;
            may_change(conn, gid)?;
            super::matchmake::edit_head(gid, |h| h.attributes = a);
            Ok(Vec::new())
        }
        (_, 109, 14) => Ok(Vec::new()),
        _ => tried_reply(proto, method).unwrap_or(Err(CORE_NOT_IMPLEMENTED)),
    }
}

/// Debugging a game's unknown calls: SWRC_NEX_TRY="115.83=00000000;110.9="
/// answers protocol.method with the given hex bytes (empty: no bytes), or
/// with an error: "115.8=E80690004".
fn tried_reply(proto: u16, method: u32) -> Option<Result<Vec<u8>, u32>> {
    let all = std::env::var("SWRC_NEX_TRY").ok()?;
    let key = format!("{proto}.{method}=");
    let hex = all.split(';').find_map(|e| e.trim().strip_prefix(key.as_str()))?;
    if let Some(code) = hex.strip_prefix('E') {
        return u32::from_str_radix(code, 16).ok().map(Err);
    }
    (0..hex.len() / 2).map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()).collect::<Option<Vec<u8>>>().map(Ok)
}

/// Notification protocol (14) ProcessNotificationEvent, Switch layout.
fn notify(conn: &mut Conn, source: u64, kind: u32, p1: u64, p2: u64, text: &str, p3: u64) {
    let mut b = Out::default();
    b.u64(source).u32(kind).u64(p1).u64(p2).string(text).u64(p3);
    let mut o = Out::default();
    o.structure(0, &b);
    conn.request(14, 1, &o.0);
    log(format!("nex: notify {} of event {kind} ({p1}, {p2})", conn.pid));
}

/// The same event for a player on another connection.
fn post_notify(to: u64, source: u64, kind: u32, p1: u64, p2: u64, text: &str, p3: u64) {
    let mut b = Out::default();
    b.u64(source).u32(kind).u64(p1).u64(p2).string(text).u64(p3);
    let mut o = Out::default();
    o.structure(0, &b);
    super::post(to, 14, 1, o.0);
    log(format!("nex: notify {to} of event {kind} ({p1}, {p2})"));
}

fn empty_list() -> Vec<u8> {
    0u32.to_le_bytes().to_vec()
}

/// Logs a game in by its id token (see `gate`) and hands out a ticket for
/// the secure server, sealed with a fresh key that goes along with it.
fn validate_and_request_ticket(server: &GameServer, conn: &mut Conn, p: &[u8]) -> Result<Vec<u8>, u32> {
    let mut i = In::new(p);
    let (_, param) = i.structure().ok_or(CORE_NOT_IMPLEMENTED)?;
    let mut i = In::new(param);
    let platform = i.u32().unwrap_or(0);
    let user = i.string().unwrap_or_default();
    let (kind, object) = i.any().unwrap_or_default();
    log(format!("nex {}: login by {} (platform {platform}, {})", server.game, crate::plain(&user), crate::plain(&kind)));
    let Ok(pid) = user.parse::<u64>() else {
        return Err(RV_INVALID_USERNAME);
    };
    match server.gate.check(swrc_profiles::online_id::Token::find(object).as_ref()) {
        Ok(account) if account == pid => {}
        Ok(_) => {
            log(format!("nex {}: {pid} refused: its sign-in names another player", server.game));
            return Err(RV_INVALID_USERNAME);
        }
        Err(why) => {
            log(format!("nex {}: {pid} refused: {why}", server.game));
            return Err(RV_INVALID_PASSWORD);
        }
    }
    if !conn.proved.contains(&pid) {
        conn.proved.push(pid);
        // (One player signs in per connection; a few in case.)
        if conn.proved.len() > 8 {
            conn.proved.remove(0);
        }
    }
    let (ticket, source_key) = make_ticket(server, pid, RENDEZ_VOUS_PID);
    // 0.0.0.1 port 1 means "the secure server is where the login was".
    let url = format!("prudps:/address=0.0.0.1;port=1;CID=1;PID={RENDEZ_VOUS_PID};sid=2;stream=10;type=2");
    let mut r = Out::default();
    r.u64(pid)
        .buffer(&ticket)
        .string(&url)
        .u64(datetime(now_unix()))
        .string("Homeport")
        .string(&hex(&source_key));
    let mut out = Out::default();
    out.structure(0, &r);
    Ok(out.0)
}

/// RequestTicket: another ticket for a logged-in user, for a given target.
fn request_ticket(server: &GameServer, conn: &Conn, p: &[u8]) -> Result<Vec<u8>, u32> {
    let mut i = In::new(p);
    let (source, target) = (i.u64().ok_or(CORE_NOT_IMPLEMENTED)?, i.u64().ok_or(CORE_NOT_IMPLEMENTED)?);
    if !conn.proved.contains(&source) {
        log(format!("nex {}: no ticket for {source}: not signed in on this connection", server.game));
        return Err(RV_PERMISSION_DENIED);
    }
    let (ticket, source_key) = make_ticket(server, source, target);
    let mut r = Out::default();
    r.u32(0x0001_0001).buffer(&ticket).string(&hex(&source_key));
    Ok(r.0)
}

/// A Kerberos ticket for `pid` to reach `target`, sealed with a fresh key
/// that goes along with it (Switch accounts have no password).
fn make_ticket(server: &GameServer, pid: u64, target: u64) -> (Vec<u8>, Vec<u8>) {
    let session_key = crypto::random(32);
    let source_key = crypto::random(16);
    // The part only the secure server reads: issue time, who, session key.
    let mut internal = Out::default();
    internal.u64(datetime(now_unix())).u64(pid).bytes(&session_key);
    let ticket_key = crypto::random(16);
    let mut k = server.secure_key.clone();
    k.extend_from_slice(&ticket_key);
    let sealed = crypto::kerberos_encrypt(&crypto::md5(&k), &internal.0);
    let mut internal_ticket = Out::default();
    internal_ticket.buffer(&ticket_key).buffer(&sealed);
    // The game's part: session key, who it is for, the internal ticket, and
    // the attributes (Switch token, no membership needed).
    let attrs = format!("{{\"v\":1,\"att\":2,\"pid\":{pid},\"mi\":{{\"ms\":1,\"mp\":0,\"cpa\":true}}}}\0");
    let mut ticket = Out::default();
    ticket.bytes(&session_key).u64(target).buffer(&internal_ticket.0).buffer(attrs.as_bytes());
    (crypto::kerberos_encrypt(&source_key, &ticket.0), source_key)
}


/// Checks a secure-server CONNECT: the internal ticket and the request
/// sealed with its session key. Returns the check value to answer.
pub fn secure_login(server: &GameServer, conn: &mut Conn, payload: &[u8]) -> Option<u32> {
    let mut i = In::new(payload);
    let ticket = i.buffer()?;
    let request = i.buffer()?;
    let mut t = In::new(ticket);
    let ticket_key = t.buffer()?;
    let sealed = t.buffer()?;
    let mut k = server.secure_key.clone();
    k.extend_from_slice(ticket_key);
    let internal = crypto::kerberos_decrypt(&crypto::md5(&k), sealed)?;
    let mut t = In::new(&internal);
    let issued = t.u64()?;
    // A ticket is for signing in now, not for keeping (a day, as the
    // console's servers allow; the server's key is new at each start).
    if issued < datetime(now_unix() - 24 * 3600) {
        return None;
    }
    let pid = t.u64()?;
    let session_key = t.take(32)?;
    let req = crypto::kerberos_decrypt(session_key, request)?;
    let mut r = In::new(&req);
    let req_pid = r.u64()?;
    let cid = r.u32()?;
    let check = r.u32()?;
    if req_pid != pid {
        return None;
    }
    conn.pid = pid;
    conn.cid = cid;
    Some(check)
}

/// Register / RegisterEx: the game's addresses; we answer its connection
/// id and its address as we see it.
fn register(conn: &mut Conn, p: &[u8]) -> Result<Vec<u8>, u32> {
    // The game's own station URLs (its peer-to-peer address).
    let mut i = In::new(p);
    let mut urls = Vec::new();
    for _ in 0..i.u32().unwrap_or(0) {
        let Some(u) = i.string() else { break };
        if urls.len() < 8 && u.len() <= 512 {
            urls.push(crate::plain(&u));
        }
    }
    log(format!("nex: {} registers stations {urls:?}", conn.pid));
    // A connection id of our own (the game sends 0), as Nintendo's and
    // Pretendo's servers do.
    static NEXT_CID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
    if conn.cid == 0 {
        conn.cid = NEXT_CID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    let (addr, port) = conn.peer.rsplit_once(':').unwrap_or((&conn.peer, "0"));
    // The game's local address and its public one as we see it, both
    // marked with who it is (others are given these to reach it).
    let local = urls.first().cloned().unwrap_or_else(|| format!("prudp:/address={addr};port={port}"));
    let local = with_ids(&local, conn.pid, conn.cid);
    // Where the server sees the game (its WebSocket's address and port). It
    // differs from the game's UDP port, so after its NAT check the game
    // sends ReplaceURL with the real one, and public_of rebuilds this.
    let public = set_keys(&public_of(&local, &conn.peer), &[("port", port), ("natf", "0"), ("natm", "0")]);
    super::matchmake::set_station(conn.pid, vec![local.clone(), public.clone()]);
    // The game updates its public URL with the port its NAT check found
    // (and sends ReplaceURL) only when that URL's type is exactly 2 ("is
    // public"); with 3 it keeps the WebSocket's port, which other players
    // can't reach. On this machine (loopback) it is the game's own address.
    let seen = set_keys(&public, &[("type", "2")]);
    let mut r = Out::default();
    r.u32(0x0001_0001).u32(conn.cid);
    r.string(&seen);
    Ok(r.0)
}

/// A player's public station URL from its local one: the same port and
/// ids (games keep their port through the NAT they report), at the address
/// we see it on, unless it is on this machine (loopback), where its own
/// address is the one other players reach.
fn public_of(local: &str, peer: &str) -> String {
    let ip = peer.rsplit_once(':').map(|(a, _)| a).unwrap_or(peer);
    let loopback = ip.parse::<std::net::IpAddr>().map(|a| a.is_loopback()).unwrap_or(false);
    // type=2 ("is public"), as the game holds its public URL after our
    // RegisterEx answer.
    if loopback {
        set_keys(local, &[("type", "2")])
    } else {
        set_keys(local, &[("address", ip), ("type", "2")])
    }
}

/// Keeps a player's addresses from what its game found out with its NAT
/// check: the URL in ReplaceURL, or the one it asks others to probe. Behind
/// a router that changes ports, ReplaceURL names the port inside the home
/// and the probe URL the one outside (seen with Smash through a NAT
/// simulator), so the outside port comes from the check itself.
fn keep_station(conn: &Conn, found: &str) {
    use super::matchmake::{both_of, set_both, url_key};
    let Some((local, _)) = both_of(conn.pid) else { return };
    let Some(port) = url_key(found, "port").and_then(|p| p.parse::<u16>().ok()) else { return };
    let ip = conn.peer.parse::<std::net::SocketAddr>().map(|a| a.ip()).ok();
    // (Known by its own address: no router in between.)
    let routed = ip.filter(|ip| url_key(&local, "address") != Some(ip.to_string().as_str()));
    let outside = routed.and_then(|ip| crate::natcheck::outside_port(ip, port)).unwrap_or(port);
    let mut kv: Vec<(&str, &str)> = Vec::new();
    for k in ["CID", "natf", "natm"] {
        if let Some(v) = url_key(found, k) {
            kv.push((k, v));
        }
    }
    // Known inside port (ReplaceURL came first): the probe's is the outside one.
    let inside = match url_key(&local, "port") {
        Some(p) if url_key(&local, "CID").is_some() && url_key(&local, "CID") == url_key(found, "CID") => p.to_string(),
        _ => port.to_string(),
    };
    kv.push(("port", &inside));
    let new = set_keys(&local, &kv);
    let public = set_keys(&public_of(&new, &conn.peer), &[("port", &outside.to_string())]);
    set_both(conn.pid, new, public);
}

/// Players on this machine: the game names the address we told it at
/// RegisterEx (the WebSocket's, 127.0.0.1), but each copy listens on its own
/// loopback address, which its registered URL has.
fn local_probe(conn: &Conn, probe: String) -> String {
    use super::matchmake::{station_of, url_key};
    let loopback = |u: &str| url_key(u, "address").and_then(|a| a.parse::<std::net::IpAddr>().ok()).is_some_and(|a| a.is_loopback());
    match station_of(conn.pid) {
        Some(own) if loopback(&probe) && loopback(&own) => match url_key(&own, "address") {
            Some(a) => set_keys(&probe, &[("address", a)]),
            None => probe,
        },
        _ => probe,
    }
}

/// A station URL with some keys set (added if missing).
fn set_keys(url: &str, kv: &[(&str, &str)]) -> String {
    let (scheme, rest) = url.split_once(":/").unwrap_or(("prudp", url));
    let mut parts: Vec<String> = rest.split(';').filter(|p| !p.is_empty()).map(String::from).collect();
    for (k, v) in kv {
        match parts.iter_mut().find(|p| p.split('=').next().unwrap_or("").eq_ignore_ascii_case(k)) {
            Some(p) => *p = format!("{k}={v}"),
            None => parts.push(format!("{k}={v}")),
        }
    }
    format!("{scheme}:/{}", parts.join(";"))
}

/// A player's own station URL with PID and RVCID set (others' probe
/// requests name us by them) and no type.
fn with_ids(url: &str, pid: u64, cid: u32) -> String {
    let (scheme, rest) = url.split_once(":/").unwrap_or(("prudp", url));
    let mut parts: Vec<String> = rest.split(';').filter(|kv| !kv.is_empty()).filter(|kv| {
        let k = kv.split('=').next().unwrap_or("").to_ascii_lowercase();
        // A player's own URL carries no NAT type (the game copies the type
        // we answer at RegisterEx onto it); joiners given a typed own URL
        // leave at once.
        k != "pid" && k != "rvcid" && k != "type"
    }).map(String::from).collect();
    parts.push(format!("PID={pid}"));
    parts.push(format!("RVCID={cid}"));
    format!("{scheme}:/{}", parts.join(";"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gate::{Gate, tests::{folder, token}};
    use crate::nex::matchmake::{self, tests::auto_request};
    use crate::store::Store;
    use swrc_profiles::online_id::Token;

    fn server(name: &str, older_host: bool) -> (GameServer, std::path::PathBuf) {
        let d = folder(name);
        if older_host {
            std::fs::write(d.join("server-cert.der"), b"x").unwrap();
        }
        let gate = std::sync::Arc::new(Gate::open(&d).unwrap());
        let store = std::sync::Arc::new(Store::open(&d).unwrap());
        (GameServer { secure_key: crypto::random(16), host: "g0-lp1".into(), store, gate, game: name.replace('-', "") }, d)
    }

    /// ValidateAndRequestTicketWithParam as games send it (the layout of a
    /// real one, from Smash and Animal Crossing).
    fn sign_in(pid: u64, t: &Token) -> Vec<u8> {
        let mut info = Out::default();
        info.string(&t.text()).u32(4).u8(2).u32(0);
        let mut object = Out::default();
        object.structure(0, &Out::default()).structure(0, &info);
        let mut param = Out::default();
        param.u32(3).string(&pid.to_string()).any("AuthenticationInfo", &object).u32(0x9ea5).u32(2);
        let mut p = Out::default();
        p.structure(0, &param);
        p.0
    }

    /// Signs in all the way: ticket, then the secure server's CONNECT.
    fn enter(s: &GameServer, pid: u64, t: &Token) -> Result<Conn, u32> {
        let mut auth = Conn::default();
        let r = dispatch(s, &mut auth, 1, 10, 6, &sign_in(pid, t))?;
        let (_, body) = In::new(&r).structure().unwrap();
        let mut i = In::new(body);
        assert_eq!(i.u64(), Some(pid));
        let ticket = i.buffer().unwrap().to_vec();
        for _ in 0..1 {
            i.string();
        }
        i.u64();
        i.string();
        let key = i.string().unwrap();
        let key: Vec<u8> = (0..key.len() / 2).map(|n| u8::from_str_radix(&key[n * 2..n * 2 + 2], 16).unwrap()).collect();
        let ticket = crypto::kerberos_decrypt(&key, &ticket).unwrap();
        let mut t = In::new(&ticket);
        let session_key = t.take(32).unwrap().to_vec();
        t.u64();
        let internal = t.buffer().unwrap().to_vec();
        let mut req = Out::default();
        req.u64(pid).u32(0).u32(41);
        let mut payload = Out::default();
        payload.buffer(&internal).buffer(&crypto::kerberos_encrypt(&session_key, &req.0));
        let mut conn = Conn::default();
        assert_eq!(secure_login(s, &mut conn, &payload.0), Some(41));
        Ok(conn)
    }

    #[test]
    fn signing_in_needs_the_invite_and_the_players_own_proof() {
        let (s, d) = server("nex-gate", false);
        let k = s.gate.key().to_owned();
        assert_eq!(enter(&s, 7001, &token(7001, "ann", &k)).unwrap().pid, 7001);
        assert_eq!(enter(&s, 7001, &token(7001, "bob", &k)).err(), Some(RV_INVALID_PASSWORD), "another's proof");
        assert_eq!(enter(&s, 7001, &token(7002, "bob", &k)).err(), Some(RV_INVALID_USERNAME), "his own proof, her number");
        assert_eq!(enter(&s, 7003, &token(7003, "cat", "")).err(), Some(RV_INVALID_PASSWORD), "no invite");
        assert_eq!(enter(&s, 7003, &token(7003, "", "")).err(), Some(RV_INVALID_PASSWORD), "Homeport 0.4.0");
        let _ = std::fs::remove_dir_all(&d);
        // The same, on a host from before 0.4.4: 0.4.0 plays on.
        let (s, d) = server("nex-gate-old", true);
        assert_eq!(enter(&s, 7003, &token(7003, "", "")).unwrap().pid, 7003);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn tickets_are_for_the_player_who_signed_in() {
        let (s, d) = server("nex-ticket", false);
        let ask = |conn: &mut Conn, pid: u64| {
            let mut p = Out::default();
            p.u64(pid).u64(RENDEZ_VOUS_PID);
            dispatch(&s, conn, 1, 10, 3, &p.0)
        };
        let mut auth = Conn::default();
        assert_eq!(ask(&mut auth, 7101), Err(RV_PERMISSION_DENIED));
        dispatch(&s, &mut auth, 1, 10, 6, &sign_in(7101, &token(7101, "ann", s.gate.key()))).unwrap();
        assert!(ask(&mut auth, 7101).is_ok());
        assert_eq!(ask(&mut auth, 7102), Err(RV_PERMISSION_DENIED));
        // The game server's calls without having signed in, or on the
        // sign-in port.
        assert_eq!(dispatch(&s, &mut Conn::default(), 2, 115, 84, &[]), Err(CORE_NOT_IMPLEMENTED));
        assert_eq!(dispatch(&s, &mut auth, 1, 115, 84, &[]), Err(CORE_NOT_IMPLEMENTED));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_session_is_changed_by_its_players_only() {
        let (s, d) = server("nex-session", false);
        let (owner, guest, stranger) = (7201, 7202, 7203);
        let conn = |pid| Conn { pid, ..Default::default() };
        let (_, gid, _, _) = matchmake::auto_matchmake(&s.game, owner, &auto_request(0x5eed_72, 4)).unwrap();
        matchmake::join(gid, guest).unwrap();
        let call = |pid, proto, method, extra: &[u8]| dispatch(&s, &mut conn(pid), 2, proto, method, &[&gid.to_le_bytes()[..], extra].concat());
        for (proto, method, extra) in [(109, 1, &[][..]), (109, 2, &[]), (109, 8, &[0; 8]), (109, 11, &[0; 4]), (109, 12, &[0; 4]), (109, 36, &[]), (21, 41, &[])] {
            assert_eq!(call(stranger, proto, method, extra), Err(RV_PERMISSION_DENIED), "{proto}.{method}");
            assert!(call(owner, proto, method, extra).is_ok(), "{proto}.{method}");
        }
        call(stranger, 21, 2, &[]).unwrap();
        assert_eq!(matchmake::participants(gid).unwrap().len(), 2, "a stranger closes nothing");
        call(guest, 21, 2, &[]).unwrap();
        assert_eq!(matchmake::participants(gid), Some(vec![owner]), "a guest only leaves");
        call(owner, 21, 2, &[]).unwrap();
        assert!(matchmake::participants(gid).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_player_has_few_sessions_and_small_records() {
        let (s, d) = server("nex-limits", false);
        let mut conn = Conn { pid: 7301, ..Default::default() };
        let gids: Vec<u32> = (0..20)
            .map(|_| {
                // (A create, not Quickplay: that leaves the one before.)
                let r = dispatch(&s, &mut conn, 2, 109, 38, &auto_request(0x5eed_73, 4)).unwrap();
                In::new(In::new(&r).structure().unwrap().1).u32().unwrap()
            })
            .collect();
        assert!(gids.iter().filter(|g| matchmake::participants(**g).is_some()).count() <= 8);
        assert!(matchmake::participants(gids[19]).is_some(), "the newest stays");
        let post = |conn: &mut Conn, n: usize| {
            let mut rec = Out::default();
            rec.u8(3).bytes(&vec![0; n]);
            let mut p = Out::default();
            p.structure(0, &rec);
            dispatch(&s, conn, 2, 115, 82, &p.0).unwrap();
            s.store.read(|d| d.fighter_records.values().map(|r| r.len()).sum::<usize>())
        };
        assert_eq!(post(&mut conn, 1 << 20), 0);
        assert_eq!(post(&mut conn, 24), 25);
        let _ = std::fs::remove_dir_all(&d);
    }
}
