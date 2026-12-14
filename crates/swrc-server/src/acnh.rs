//! Animal Crossing: New Horizons' island service
//! (`api.hac.lp1.acbaa.srv.nintendo.net`): MessagePack over HTTPS. Routes
//! and fields as documented on the NintendoClients wiki ("AC:NH Server").
//!
//! Every request is logged with its decoded body, so what the game asks
//! next shows in the server's output.

use crate::http::{Request, Response};
use crate::log;
use crate::store::{Land, Store, User, new_id, secret};
use rmpv::Value;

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

/// The network account behind a request's bearer token (the ID token
/// Homeport hands the game).
fn account(req: &Request) -> u64 {
    let auth = req.header("authorization").unwrap_or_default();
    let token = auth.strip_prefix("Bearer ").unwrap_or(&auth);
    token
        .strip_prefix("homeport.")
        .and_then(|t| t.split('.').next())
        .and_then(|h| u64::from_str_radix(h, 16).ok())
        .unwrap_or(0)
}

pub fn handle(store: &Store, req: &Request) -> Response {
    let body = if req.body.is_empty() {
        Value::Nil
    } else {
        rmpv::decode::read_value(&mut &req.body[..]).unwrap_or(Value::Nil)
    };
    let mut shown = body.to_string();
    if shown.len() > 300 {
        shown = format!(
            "{}... ({} bytes)",
            &shown[..shown.char_indices().nth(300).map(|(i, _)| i).unwrap_or(shown.len())],
            req.body.len()
        );
    }
    log(format!(
        "acnh: {} {}{}{} {}",
        req.method,
        req.path,
        if req.query.is_empty() { "" } else { "?" },
        req.query,
        shown
    ));
    let parts: Vec<&str> = req.path.trim_matches('/').split('/').collect();
    let resp = route(store, req, &parts, &body);
    log(format!(
        "acnh:   -> {} {}",
        resp.status,
        rmpv::decode::read_value(&mut &resp.body[..]).unwrap_or(Value::Nil)
    ));
    resp
}

fn route(store: &Store, req: &Request, parts: &[&str], body: &Value) -> Response {
    let acct = account(req);
    match (req.method.as_str(), parts) {
        // Register an island -> id, password.
        ("POST", ["api", "v1", "lands"]) => {
            let land = Land {
                name: str_field(body, "name"),
                display_id: u64_field(body, "display_id"),
                in_app_id: u64_field(body, "in_app_id"),
                region: u64_field(body, "region"),
                hemisphere: u64_field(body, "hemisphere"),
                password: secret(16),
                account: acct,
            };
            let (id, password) = store.change(|d| {
                // One island per account and in-game island: registering
                // again gives the same one back.
                if let Some((id, l)) = d.lands.iter().find(|(_, l)| l.account == acct && l.in_app_id == land.in_app_id) {
                    return (*id, l.password.clone());
                }
                let id = new_id();
                let pw = land.password.clone();
                d.lands.insert(id, land);
                (id, pw)
            });
            ok(vec![("id", id.into()), ("password", password.into())])
        }
        // Register a player -> id, password.
        ("POST", ["api", "v1", "users"]) => {
            let user = User {
                name: str_field(body, "name"),
                password: secret(16),
                land: None,
                account: acct,
            };
            let (id, password) = store.change(|d| {
                if let Some((id, u)) = d.users.iter().find(|(_, u)| u.account == acct && u.name == user.name) {
                    return (*id, u.password.clone());
                }
                let id = new_id();
                let pw = user.password.clone();
                d.users.insert(id, user);
                (id, pw)
            });
            ok(vec![("id", id.into()), ("password", password.into())])
        }
        // Sign in as a player -> session token.
        ("POST", ["api", "v1", "auth_token"]) => {
            let (id, pw) = (u64_field(body, "id"), str_field(body, "password"));
            // A player or island this server has never seen (registered on
            // another server, or before a reinstall) is taken in with the
            // password it brings; a known one must match.
            let known = store.read(|d| d.users.contains_key(&id) || d.lands.contains_key(&id));
            if !known && id != 0 && !pw.is_empty() {
                crate::log(format!("acnh: player {id} not seen before: taken in"));
                store.change(|d| d.users.insert(id, User { name: String::new(), password: pw.clone(), land: None, account: acct }));
            }
            let good = store.read(|d| d.users.get(&id).is_some_and(|u| u.password == pw) || d.lands.get(&id).is_some_and(|l| l.password == pw));
            if !good {
                return error(401, "4001");
            }
            let token = secret(40);
            store.change(|d| d.tokens.insert(token.clone(), id));
            ok(vec![("token", token.into()), ("expire_at", (now() + 24 * 3600).into())])
        }
        // A player moves onto an island.
        ("PUT", ["api", "v1", "users", id, "land"]) => {
            let (uid, land) = (id.parse::<u64>().unwrap_or(0), u64_field(body, "id"));
            store.change(|d| {
                if let Some(u) = d.users.get_mut(&uid) {
                    u.land = Some(land);
                }
            });
            ok(vec![])
        }
        ("GET", ["api", "v1", "users", _, "profile_status"]) => {
            // "ok" or "ng" (rejected); the game checks for exactly these.
            ok(vec![("user_profile", "ok".into()), ("land_profile", "ok".into())])
        }
        // A player's or island's passport profile: stored, answered with
        // its id, SHA-1 digest (40 hex digits) and time.
        ("PUT", ["api", "v1", kind @ ("users" | "lands"), id, "profile"]) => {
            let id = id.parse::<u64>().unwrap_or(0);
            let digest: String = ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, &req.body)
                .as_ref()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            let kind = kind.to_string();
            let body = req.body.clone();
            store.change(|d| d.profiles.insert(format!("{kind}/{id}"), body));
            ok(vec![("id", id.into()), ("digest", digest.into()), ("created_at", now().into())])
        }
        // NookLink's copies of island data (emoticons, ...): kept.
        ("PUT", ["api", "v1", "web_service_resources", kind]) => {
            let (kind, body) = (kind.to_string(), req.body.clone());
            store.change(|d| d.profiles.insert(format!("web/{acct:016x}/{kind}"), body));
            ok(vec![])
        }
        ("PUT", ["api", "v1", "users", _, "web_service_status"]) | ("POST", ["api", "v1", "notification_tokens"]) => ok(vec![]),
        ("GET", ["api", "v1", "friends"]) => ok(vec![("count", 0.into()), ("friends", Value::Array(vec![]))]),
        ("GET", ["api", "v1", "friend_requests"]) => ok(vec![("count", 0.into()), ("friend_requests", Value::Array(vec![]))]),
        ("GET", ["api", "v1", "message_cards"]) => ok(vec![("total", 0.into()), ("count", 0.into()), ("headers", Value::Array(vec![]))]),
        ("POST", ["api", "v1", "lands", "updated_addresses"]) => ok(vec![("accessed_at", now().into()), ("addresses", Value::Array(vec![]))]),
        _ => error(404, "3004"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn login(store: &Store, id: u64, password: &str) -> u16 {
        let mut body = Vec::new();
        rmpv::encode::write_value(&mut body, &map(vec![("id", id.into()), ("password", password.into())])).unwrap();
        let req = Request { method: "POST".into(), path: "/api/v1/auth_token".into(), query: String::new(), headers: Vec::new(), body };
        handle(store, &req).status
    }

    #[test]
    fn unknown_player_taken_in_known_one_checked() {
        let dir = std::env::temp_dir().join(format!("swrc-acnh-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = Store::open(&dir).unwrap();
        assert_eq!(login(&store, 42, "secret"), 200, "never seen: taken in");
        assert_eq!(login(&store, 42, "secret"), 200, "again with its password");
        assert_eq!(login(&store, 42, "wrong"), 401, "known: the password must match");
        assert_eq!(login(&store, 0, ""), 401, "no id: refused");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
