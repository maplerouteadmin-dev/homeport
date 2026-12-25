//! Animal Crossing: New Horizons' island service
//! (`api.hac.lp1.acbaa.srv.nintendo.net`): MessagePack over HTTPS. Routes
//! and fields as documented on the NintendoClients wiki ("AC:NH Server").
//!
//! Every request is logged; with `SWRC_NEX_TRACE=1` also its decoded body
//! (passwords and tokens left out), so what the game asks next shows in the
//! server's output.
//!
//! Who asks: registering comes with the id token Homeport hands the game
//! (`gate` checks it), everything after `auth_token` with the session token
//! that gave. A player changes only what is theirs.

use crate::gate::Gate;
use crate::http::{Request, Response};
use crate::log;
use crate::store::{Full, Land, Store, User, new_id, secret};
use rmpv::Value;
use swrc_profiles::online_id::Token;

fn map(pairs: Vec<(&str, Value)>) -> Value {
    Value::Map(pairs.into_iter().map(|(k, v)| (Value::from(k), v)).collect())
}

fn ok(pairs: Vec<(&str, Value)>) -> Response {
    Response::msgpack(200, &map(pairs))
}

/// The service's error body.
fn error(status: u16, code: &str) -> Response {
    Response::msgpack(status, &map(vec![("category", "lib".into()), ("code", code.into())]))
}

fn field<'a>(body: &'a Value, name: &str) -> Option<&'a Value> {
    body.as_map()?.iter().find(|(k, _)| k.as_str() == Some(name)).map(|(_, v)| v)
}

fn u64_field(body: &Value, name: &str) -> u64 {
    field(body, name).and_then(|v| v.as_u64().or_else(|| v.as_i64().map(|i| i as u64))).unwrap_or(0)
}

fn str_field(body: &Value, name: &str) -> String {
    field(body, name).and_then(|v| v.as_str()).unwrap_or_default().to_string()
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Text sent by a game, at most so long (names have 10 letters).
fn short_field(body: &Value, name: &str) -> String {
    str_field(body, name).chars().take(64).collect()
}

fn bearer(req: &Request) -> String {
    let auth = req.header("authorization").unwrap_or_default();
    auth.strip_prefix("Bearer ").unwrap_or(&auth).trim().to_owned()
}

/// The account behind an id token (0: none came). Err: not let in.
fn account(gate: &Gate, req: &Request) -> Result<u64, Response> {
    let b = bearer(req);
    if !b.starts_with("homeport.") {
        return Ok(0);
    }
    gate.check(Token::read(&b).as_ref()).map_err(|why| {
        log(format!("acnh:   refused: {why}"));
        error(401, "4001")
    })
}

/// The player a session token was given to.
fn session(store: &Store, req: &Request) -> Option<u64> {
    let b = bearer(req);
    store.read(|d| d.token_user(&b, now()))
}

/// A body for the log: no secrets, not long.
fn shown(v: &Value) -> String {
    fn tidy(v: &Value) -> Value {
        match v {
            Value::Map(m) => Value::Map(
                m.iter()
                    .map(|(k, v)| {
                        let hide = matches!(k.as_str(), Some("password" | "token"));
                        (k.clone(), if hide { Value::from("...") } else { tidy(v) })
                    })
                    .collect(),
            ),
            Value::Array(a) => Value::Array(a.iter().take(16).map(tidy).collect()),
            Value::Binary(b) => Value::from(format!("{} bytes", b.len())),
            other => other.clone(),
        }
    }
    let s = tidy(v).to_string();
    if s.chars().count() > 200 { format!("{}...", crate::plain(&s)) } else { crate::plain(&s) }
}

pub fn handle(store: &Store, gate: &Gate, req: &Request) -> Response {
    let body = if req.body.is_empty() {
        Value::Nil
    } else {
        rmpv::decode::read_value(&mut &req.body[..]).unwrap_or(Value::Nil)
    };
    let to = crate::plain(&format!("{}{}{}", req.path, if req.query.is_empty() { "" } else { "?" }, req.query));
    log(format!("acnh: {} {to} ({} bytes)", crate::plain(&req.method), req.body.len()));
    if crate::trace() {
        let b = bearer(req);
        let with = if b.starts_with("homeport.") { "the player's sign-in" } else if session(store, req).is_some() { "a session of ours" } else if b.is_empty() { "nothing" } else { "an unknown session" };
        log(format!("acnh:   shows {with}, body {}", shown(&body)));
    }
    let parts: Vec<&str> = req.path.trim_matches('/').split('/').collect();
    let resp = route(store, gate, req, &parts, &body);
    let answer = if crate::trace() { shown(&rmpv::decode::read_value(&mut &resp.body[..]).unwrap_or(Value::Nil)) } else { String::new() };
    log(format!("acnh:   -> {} {answer}", resp.status));
    resp
}

fn route(store: &Store, gate: &Gate, req: &Request, parts: &[&str], body: &Value) -> Response {
    let acct = match account(gate, req) {
        Ok(a) => a,
        Err(refused) => return refused,
    };
    match (req.method.as_str(), parts) {
        // Register an island -> id, password.
        ("POST", ["api", "v1", "lands" | "users"]) if acct == 0 => {
            log("acnh:   refused: it shows no Homeport player");
            error(401, "4001")
        }
        ("POST", ["api", "v1", "lands"]) => {
            let land = Land {
                name: short_field(body, "name"),
                display_id: u64_field(body, "display_id"),
                in_app_id: u64_field(body, "in_app_id"),
                region: u64_field(body, "region"),
                hemisphere: u64_field(body, "hemisphere"),
                password: secret(16),
                account: acct,
            };
            let made = store.change(|d| {
                // One island per account and in-game island: registering
                // again gives the same one back.
                if let Some((id, l)) = d.lands.iter().find(|(_, l)| l.account == acct && l.in_app_id == land.in_app_id) {
                    return Ok((*id, l.password.clone()));
                }
                d.room_for_land(acct)?;
                let id = new_id();
                let pw = land.password.clone();
                d.lands.insert(id, land);
                Ok::<_, Full>((id, pw))
            });
            made.map_or_else(|Full| full(), |(id, password)| ok(vec![("id", id.into()), ("password", password.into())]))
        }
        // Register a player -> id, password.
        ("POST", ["api", "v1", "users"]) => {
            let user = User {
                name: short_field(body, "name"),
                password: secret(16),
                land: None,
                account: acct,
            };
            let made = store.change(|d| {
                if let Some((id, u)) = d.users.iter().find(|(_, u)| u.account == acct && u.name == user.name) {
                    return Ok((*id, u.password.clone()));
                }
                d.room_for_user(acct)?;
                let id = new_id();
                let pw = user.password.clone();
                d.users.insert(id, user);
                Ok::<_, Full>((id, pw))
            });
            made.map_or_else(|Full| full(), |(id, password)| ok(vec![("id", id.into()), ("password", password.into())]))
        }
        // Sign in as a player -> session token.
        ("POST", ["api", "v1", "auth_token"]) => {
            let (id, pw) = (u64_field(body, "id"), str_field(body, "password"));
            // A player or island this server has never seen (registered on
            // another server, or before a reinstall) is taken in with the
            // password it brings; a known one must match.
            let known = store.read(|d| d.users.contains_key(&id) || d.lands.contains_key(&id));
            if !known && acct == 0 && id != 0 && !pw.is_empty() {
                // Without a sign-in we know (whether games send theirs here
                // isn't known): answered so that the game goes on, but
                // nothing is kept and the token opens nothing. The game
                // servers ask for the sign-in themselves.
                log("acnh:   not signed in: nothing kept");
                return ok(vec![("token", secret(40).into()), ("expire_at", (now() + 24 * 3600).into())]);
            }
            if !known && id != 0 && !pw.is_empty() && pw.len() <= 64 {
                crate::log(format!("acnh: player {id} not seen before: taken in"));
                store.change(|d| {
                    if d.room_for_user(acct).is_ok() {
                        d.users.insert(id, User { name: String::new(), password: pw.clone(), land: None, account: acct });
                    }
                });
            }
            let good = store.read(|d| d.users.get(&id).is_some_and(|u| u.password == pw) || d.lands.get(&id).is_some_and(|l| l.password == pw));
            if !good {
                return error(401, "4001");
            }
            let token = secret(40);
            store.change(|d| d.add_token(token.clone(), id, now()));
            ok(vec![("token", token.into()), ("expire_at", (now() + 24 * 3600).into())])
        }
        // Changes from someone who isn't signed in (a session from another
        // server, or one that ran out): answered as always, so the game goes
        // on, but nothing is kept.
        ("PUT", ["api", "v1", "users" | "lands", id, "land" | "profile"]) if session(store, req).is_none() => {
            log("acnh:   not signed in: nothing kept");
            ok(vec![("id", id.parse::<u64>().unwrap_or(0).into()), ("digest", digest(&req.body).into()), ("created_at", now().into())])
        }
        ("PUT", ["api", "v1", "web_service_resources", _]) if session(store, req).is_none() => {
            log("acnh:   not signed in: nothing kept");
            ok(vec![])
        }
        // A player moves onto an island: their own, or one whose password
        // they know.
        ("PUT", ["api", "v1", "users", id, "land"]) => {
            let (uid, land, pw) = (id.parse::<u64>().unwrap_or(0), u64_field(body, "id"), str_field(body, "password"));
            let me = session(store, req).unwrap_or(0);
            let done = store.change(|d| {
                let mine = d.users.get(&me).map_or(0, |u| u.account);
                if uid != me || d.lands.get(&land).is_some_and(|l| l.password != pw && (mine == 0 || l.account != mine)) {
                    return false;
                }
                if let Some(u) = d.users.get_mut(&uid) {
                    u.land = Some(land);
                }
                true
            });
            if done { ok(vec![]) } else { not_yours() }
        }
        ("GET", ["api", "v1", "users", _, "profile_status"]) => {
            // "ok" or "ng" (rejected); the game checks for exactly these.
            ok(vec![("user_profile", "ok".into()), ("land_profile", "ok".into())])
        }
        // A player's or island's passport profile: stored, answered with
        // its id, SHA-1 digest (40 hex digits) and time.
        ("PUT", ["api", "v1", kind @ ("users" | "lands"), id, "profile"]) => {
            let id = id.parse::<u64>().unwrap_or(0);
            let me = session(store, req).unwrap_or(0);
            let (kind, bytes) = (kind.to_string(), req.body.clone());
            let kept = store.change(|d| {
                let user = d.users.get(&me);
                let mine = match kind.as_str() {
                    "users" => id == me,
                    // The island they live on, or registered.
                    _ => id == me || user.is_some_and(|u| u.land == Some(id) || (u.account != 0 && d.lands.get(&id).is_some_and(|l| l.account == u.account))),
                };
                if !mine {
                    return None;
                }
                Some(d.keep_blob(false, &format!("{kind}/{id}"), format!("{kind}/{id}"), bytes))
            });
            match kept {
                None => not_yours(),
                Some(Err(Full)) => full(),
                Some(Ok(())) => ok(vec![("id", id.into()), ("digest", digest(&req.body).into()), ("created_at", now().into())]),
            }
        }
        // NookLink's copies of island data (emoticons, ...): kept.
        ("PUT", ["api", "v1", "web_service_resources", kind]) => {
            if kind.len() > 32 || !kind.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                return error(404, "3004");
            }
            let owner = format!("web/{:016x}/", session(store, req).unwrap_or(0));
            match store.change(|d| d.keep_blob(false, &owner, format!("{owner}{kind}"), req.body.clone())) {
                Ok(()) => ok(vec![]),
                Err(Full) => full(),
            }
        }
        ("PUT", ["api", "v1", "users", _, "web_service_status"]) | ("POST", ["api", "v1", "notification_tokens"]) => ok(vec![]),
        ("GET", ["api", "v1", "friends"]) => ok(vec![("count", 0.into()), ("friends", Value::Array(vec![]))]),
        ("GET", ["api", "v1", "friend_requests"]) => ok(vec![("count", 0.into()), ("friend_requests", Value::Array(vec![]))]),
        ("GET", ["api", "v1", "message_cards"]) => ok(vec![("total", 0.into()), ("count", 0.into()), ("headers", Value::Array(vec![]))]),
        ("POST", ["api", "v1", "lands", "updated_addresses"]) => ok(vec![("accessed_at", now().into()), ("addresses", Value::Array(vec![]))]),
        _ => error(404, "3004"),
    }
}

/// A passport's digest: SHA-1, 40 hex digits.
fn digest(body: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, body).as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

fn full() -> Response {
    log("acnh:   no room: nothing kept");
    error(507, "5001")
}

fn not_yours() -> Response {
    log("acnh:   refused: that belongs to another player");
    error(401, "4001")
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::gate::tests::{folder, token};

    fn ask(store: &Store, gate: &Gate, method: &str, path: &str, bearer: &str, body: &Value) -> (u16, Value) {
        let mut b = Vec::new();
        rmpv::encode::write_value(&mut b, body).unwrap();
        let headers = if bearer.is_empty() { Vec::new() } else { vec![("Authorization".to_string(), format!("Bearer {bearer}"))] };
        let req = Request { method: method.into(), path: format!("/api/v1/{path}"), query: String::new(), headers, body: b };
        let r = handle(store, gate, &req);
        (r.status, rmpv::decode::read_value(&mut &r.body[..]).unwrap_or(Value::Nil))
    }

    fn login(store: &Store, gate: &Gate, id: u64, password: &str) -> (u16, String) {
        let (s, v) = ask(store, gate, "POST", "auth_token", "", &map(vec![("id", id.into()), ("password", password.into())]));
        (s, str_field(&v, "token"))
    }

    #[test]
    fn unknown_player_taken_in_known_one_checked() {
        let dir = folder("acnh-login");
        let (gate, store) = (Gate::open(&dir).unwrap(), Store::open(&dir).unwrap());
        let body = |id: u64, pw: &str| map(vec![("id", id.into()), ("password", pw.into())]);
        let ann = token(7, "ann", gate.key()).text();
        let with = |id: u64, pw: &str| ask(&store, &gate, "POST", "auth_token", &ann, &body(id, pw)).0;
        // A stranger, without the invite: the game gets an answer, but
        // there's nothing behind it.
        let (s, t) = login(&store, &gate, 41, "secret");
        assert!(s == 200 && !t.is_empty());
        assert_eq!(ask(&store, &gate, "PUT", "users/41/profile", &t, &body(1, "x")).0, 200);
        store.read(|d| assert!(d.users.is_empty() && d.tokens.is_empty() && d.profiles.is_empty()));
        // Signed in: taken in.
        assert_eq!(with(42, "secret"), 200, "never seen: taken in");
        assert_eq!(with(42, "secret"), 200, "again with its password");
        assert_eq!(login(&store, &gate, 42, "secret").0, 200, "known by its password");
        assert_eq!(with(42, "wrong"), 401, "known: the password must match");
        assert_eq!(login(&store, &gate, 42, "wrong").0, 401);
        assert_eq!(login(&store, &gate, 0, "").0, 401, "no id: refused");
        for n in 100..1000 {
            with(n, "x");
        }
        assert!(store.read(|d| d.users.len()) <= 16, "one player can't fill it");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A whole visit, as the game makes it: register, sign in, move in,
    /// passports. And another player trying to pass for the first.
    #[test]
    fn a_player_changes_only_what_is_theirs() {
        let dir = folder("acnh-own");
        let (gate, store) = (Gate::open(&dir).unwrap(), Store::open(&dir).unwrap());
        let (ann, bob) = (token(7, "ann", gate.key()).text(), token(8, "bob", gate.key()).text());
        let island = map(vec![("name", "Isle".into()), ("in_app_id", 5.into())]);
        let person = map(vec![("name", "Ann".into())]);
        let register = |who: &str, what: &str, body: &Value| {
            let (s, v) = ask(&store, &gate, "POST", what, who, body);
            (s, u64_field(&v, "id"), str_field(&v, "password"))
        };
        let (s, land, land_pw) = register(&ann, "lands", &island);
        assert_eq!(s, 200);
        let (_, user, user_pw) = register(&ann, "users", &person);
        assert_eq!(register(&ann, "lands", &island), (200, land, land_pw.clone()), "the same one again");
        // Ann's number without her proof, or no number: no password.
        for false_one in [token(7, "bob", gate.key()).text(), token(7, "", "").text(), String::new(), "homeport.junk".into()] {
            let (s, id, pw) = register(&false_one, "lands", &island);
            assert_eq!((s, id, pw.as_str()), (401, 0, ""), "{false_one}");
        }
        let t = login(&store, &gate, user, &user_pw).1;
        let home = map(vec![("id", land.into()), ("password", land_pw.into())]);
        assert_eq!(ask(&store, &gate, "PUT", &format!("users/{user}/land"), &t, &home).0, 200);
        let passport = map(vec![("mPNm", "Ann".into())]);
        for path in [format!("users/{user}/profile"), format!("lands/{land}/profile"), "web_service_resources/catalog".into()] {
            assert_eq!(ask(&store, &gate, "PUT", &path, &t, &passport).0, 200, "{path}");
        }
        let kept = || store.read(|d| d.profiles.clone());
        let before = kept();
        assert_eq!(before.len(), 3);
        // Bob, signed in as himself.
        let (_, other, other_pw) = register(&bob, "users", &map(vec![("name", "Bob".into())]));
        let tb = login(&store, &gate, other, &other_pw).1;
        let junk = map(vec![("x", 1.into())]);
        for path in [format!("users/{user}/profile"), format!("lands/{land}/profile"), format!("users/{user}/land")] {
            assert_eq!(ask(&store, &gate, "PUT", &path, &tb, &junk).0, 401, "{path}");
        }
        let guess = map(vec![("id", land.into()), ("password", "guess".into())]);
        assert_eq!(ask(&store, &gate, "PUT", &format!("users/{other}/land"), &tb, &guess).0, 401);
        // Nobody signed in: the game gets its answer, nothing changes.
        for path in [format!("users/{user}/profile"), format!("lands/{land}/profile"), "web_service_resources/x".into()] {
            assert_eq!(ask(&store, &gate, "PUT", &path, "made-up", &junk).0, 200);
        }
        assert_eq!(kept(), before);
        assert_eq!(ask(&store, &gate, "PUT", "web_service_resources/..%2f", &t, &junk).0, 404);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A friend with Homeport 0.4.0 on a host that was there before 0.4.4.
    #[test]
    fn older_friends_play_on_with_a_host_from_before() {
        let dir = folder("acnh-old");
        std::fs::write(dir.join("server-cert.der"), b"x").unwrap();
        let (gate, store) = (Gate::open(&dir).unwrap(), Store::open(&dir).unwrap());
        let old = "homeport.def66da44dc68221.placeholder";
        let (s, v) = ask(&store, &gate, "POST", "lands", old, &map(vec![("name", "Isle".into()), ("in_app_id", 5.into())]));
        assert!(s == 200 && !str_field(&v, "password").is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_log_has_no_secrets() {
        let v = map(vec![("id", 5.into()), ("password", "hush".into()), ("token", "hush".into()), ("data", Value::Binary(vec![1; 9])), ("in", map(vec![("password", "hush".into())]))]);
        let s = shown(&v);
        assert!(s.contains("\"id\": 5") && s.contains("9 bytes") && !s.contains("hush"), "{s}");
        assert!(!shown(&Value::from("a\nb")).contains('\n'));
    }
}
