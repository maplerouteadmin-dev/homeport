//! Linking this Homeport to the player's Discord account: optional, and
//! there so we can reach out when their Prepare or game fails. The page:
//! `discord.rs`. In plain words: docs/privacy-stats.md.
//!
//! "Link this device" makes a link id, once: 32 random hex digits, nothing
//! of this computer, its user or its folders in it. Homeport's server gives
//! a one-time code for it, which the player gives to the Homeport bot on
//! Discord (`/link CODE`). Once the server says the install is linked, the
//! game stats reports carry the id in a header (`header`), and only then;
//! the reports themselves don't change.
//!
//! discord-link.json beside Homeport's settings holds the id, whether the
//! server said it is linked (and as what), and what was answered to the
//! offers (never asked twice). Unlinking, here or on Discord, forgets the
//! id: a later link makes a new one.
//!
//! The server never tells Homeport which Discord account it is: only
//! "linked", this device's label, and the labels and versions of the same
//! account's other devices.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const CODE_PATH: &str = "/v1/link/code";
pub const STATUS_PATH: &str = "/v1/link/status";
pub const UNLINK_PATH: &str = "/v1/link/unlink";
pub const NOTIFY_PATH: &str = "/v1/link/notify";
/// The header a linked Homeport's report carries its link id in.
pub const HEADER: &str = "X-Homeport-Link";

/// What linking gives the player, first wherever it is offered.
pub const BENEFITS: [&str; 4] = [
    "If a build fails or a game crashes, we see it and can message you with the fix, so you don't have to write a report.",
    "Get told when the fix for your problem is out.",
    "Faster help: we already know your device and what went wrong, so no back-and-forth about logs.",
    "Your devices in one place: PC, Steam Deck, laptop.",
];
/// Second, short.
pub const PRIVACY: &str = "Optional. We'll see which Discord account sent a failed report so we can offer help, plus the device type and Homeport version. No names, files or saves. Unlink any time with /unlink or here, and the link is deleted.";
pub const TITLE: &str = "Link Homeport to Discord";
pub const LINK: &str = "Link this device";
pub const NO: &str = "No thanks";
/// On the error screen and the stopped-game card.
pub const OFFER: &str = "Link this device to Discord and we can reach out to help with this, without a report from you.";
pub const OFFER_BUTTON: &str = "Link to Discord";
/// The card after the first game is prepared.
pub const CARD_TITLE: &str = "Get help without asking for it";
pub const NEEDS_STATS: &str = "Linking works through game stats: that is how we see a failure. Turn game stats on first.";

/// What the file holds.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Local {
    /// The link id, once made.
    pub id: Option<String>,
    /// The server said so.
    pub linked: bool,
    pub label: String,
    pub notify: bool,
    /// The offer at the start was answered (linked, or no): never again.
    pub asked: bool,
    /// The card after the first prepared game: 0 not yet, 1 to show, 2 gone.
    pub card: u8,
}

fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn local_of(v: &serde_json::Value) -> Local {
    Local {
        id: v["id"].as_str().filter(|i| valid_id(i)).map(str::to_owned),
        linked: v["linked"].as_bool().unwrap_or(false) && v["id"].as_str().is_some_and(valid_id),
        label: v["label"].as_str().unwrap_or_default().chars().take(40).collect(),
        notify: v["notify"].as_bool().unwrap_or(false),
        asked: v["asked"].as_bool().unwrap_or(false),
        card: v["card"].as_u64().unwrap_or(0).min(2) as u8,
    }
}

fn put_local(v: &mut serde_json::Value, l: &Local) {
    *v = serde_json::json!({ "id": l.id, "linked": l.linked, "label": l.label, "notify": l.notify, "asked": l.asked, "card": l.card });
}

fn path() -> Option<PathBuf> {
    // Tests link and unlink: never in the player's own settings.
    if cfg!(test) {
        return Some(std::env::temp_dir().join(format!("hp-discordlink-app-{}", std::process::id())).join("discord-link.json"));
    }
    Some(crate::settings_path()?.with_file_name("discord-link.json"))
}

static FILE: Mutex<()> = Mutex::new(());

fn read_at(p: &Path) -> Local {
    swrc_profiles::read_text(p).ok().flatten().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()).map(|v| local_of(&v)).unwrap_or_default()
}

fn change_at(p: &Path, change: impl FnOnce(&mut Local)) -> Local {
    let _held = FILE.lock().unwrap_or_else(|e| e.into_inner());
    let mut l = read_at(p);
    let before = l.clone();
    change(&mut l);
    if l != before {
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let mut v = serde_json::Value::Null;
        put_local(&mut v, &l);
        let _ = swrc_profiles::write_atomic(p, v.to_string().as_bytes());
    }
    l
}

pub fn local() -> Local {
    path().map(|p| read_at(&p)).unwrap_or_default()
}

fn change(c: impl FnOnce(&mut Local)) -> Local {
    path().map(|p| change_at(&p, c)).unwrap_or_default()
}

/// A new link id: random, from the system. None when it has no randomness
/// to give (then there is no linking).
fn new_id() -> Option<String> {
    use ring::rand::SecureRandom;
    let mut b = [0u8; 16];
    ring::rand::SystemRandom::new().fill(&mut b).ok()?;
    Some(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// The link id a report goes with: only once the server said this install
/// is linked.
pub fn header() -> Option<String> {
    let l = local();
    l.id.filter(|_| l.linked)
}

/// Whether to offer linking at this start (once; not to the linked).
pub fn offer_due() -> bool {
    let l = local();
    !l.asked && !l.linked
}

/// The offer was answered, whichever way: it isn't made again.
pub fn answered() {
    change(|l| l.asked = true);
}

/// A game was prepared: the card shows once, unless linked or answered no.
pub fn game_prepared() {
    change(|l| {
        if l.card == 0 && !l.linked {
            l.card = 1;
        }
    });
}

pub fn card_due() -> bool {
    let l = local();
    l.card == 1 && !l.linked
}

/// The card is gone for good.
pub fn card_done() {
    change(|l| l.card = 2);
}

/// Why the server gave no answer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fail {
    Offline,
    /// Too many requests, or the server is busy.
    Later,
    /// It has no linking (an older server), or refused.
    Refused,
}

impl Fail {
    pub fn words(self) -> &'static str {
        match self {
            Fail::Offline => "No connection to Homeport's server. Try again in a moment.",
            Fail::Later => "Too many tries for now. Wait ten minutes and try again.",
            Fail::Refused => "Homeport's server can't link devices right now. Try again later.",
        }
    }
}

/// One of this account's linked devices, as the server tells it.
#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub label: String,
    pub homeport: String,
    pub this: bool,
}

/// The server's word on this install.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub linked: bool,
    pub label: String,
    pub notify: bool,
    pub devices: Vec<Device>,
}

/// Only short plain words are taken from the server.
fn word(v: &serde_json::Value, most: usize) -> String {
    v.as_str().unwrap_or_default().chars().filter(|c| c.is_ascii_alphanumeric() || " .-".contains(*c)).take(most).collect()
}

fn status_of(v: &serde_json::Value) -> Option<Status> {
    let linked = v["linked"].as_bool()?;
    let devices = v["devices"].as_array().map(|a| a.iter().take(10).map(|d| Device { label: word(&d["label"], 40), homeport: word(&d["homeport"], 12), this: d["this"].as_bool().unwrap_or(false) }).collect());
    Some(Status { linked, label: word(&v["label"], 40), notify: v["notify"].as_bool().unwrap_or(false), devices: devices.unwrap_or_default() })
}

/// A code as shown: "ABCD-EFGH".
fn code_of(v: &serde_json::Value) -> Option<(String, u64)> {
    let c = v["code"].as_str().filter(|c| c.len() == 8 && c.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()))?;
    Some((format!("{}-{}", &c[..4], &c[4..]), v["minutes"].as_u64().unwrap_or(10).clamp(1, 60)))
}

/// What a request is sent with.
type Send<'a> = &'a dyn Fn(&str, &serde_json::Value) -> Result<serde_json::Value, Fail>;

/// Homeport's own server (HOMEPORT_STATS_URL, for tests: only one on this
/// computer), with curl as the rest of Homeport does.
fn send(path: &str, body: &serde_json::Value) -> Result<serde_json::Value, Fail> {
    let test = std::env::var("HOMEPORT_STATS_URL").ok().filter(|u| u.starts_with("http://127.0.0.1:"));
    let url = format!("{}{path}", test.as_deref().unwrap_or(crate::warmshare::DEFAULT_SERVER));
    let mut c = Command::new("curl");
    c.args(["-q", "-s", "-w", "\n%{http_code}", "-A", "Homeport", "--max-filesize", "8192"])
        .args(["--connect-timeout", "5", "--max-time", "12", "-H", "Content-Type: application/json", "--data-binary", "@-", &url])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = c.spawn().map_err(|_| Fail::Offline)?;
    if let Some(mut i) = child.stdin.take() {
        let _ = i.write_all(body.to_string().as_bytes());
    }
    let out = child.wait_with_output().map_err(|_| Fail::Offline)?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let (answer, code) = text.rsplit_once('\n').unwrap_or(("", text.as_str()));
    match code.trim() {
        "200" => serde_json::from_str(answer).map_err(|_| Fail::Refused),
        "429" | "503" => Err(Fail::Later),
        "000" | "" => Err(Fail::Offline),
        _ => Err(Fail::Refused),
    }
}

/// Keeps what the server said. Unlinked there (on Discord, or here): the
/// id is forgotten.
fn keep(p: &Path, s: &Status) -> Local {
    change_at(p, |l| {
        if s.linked {
            (l.linked, l.label, l.notify, l.asked) = (true, s.label.clone(), s.notify, true);
            if l.card == 1 {
                l.card = 2;
            }
        } else if l.linked {
            *l = Local { asked: l.asked, card: l.card, ..Default::default() };
        }
    })
}

/// Asks for a code for this install (making its id the first time).
fn ask_code_at(p: &Path, send: Send, make: &dyn Fn() -> Option<String>) -> Result<(String, u64), Fail> {
    let l = change_at(p, |l| {
        if l.id.is_none() {
            l.id = make();
        }
    });
    let id = l.id.ok_or(Fail::Refused)?;
    let body = serde_json::json!({ "link": id, "system": crate::gamestats::system(), "homeport": crate::updater::VERSION });
    code_of(&send(CODE_PATH, &body)?).ok_or(Fail::Refused)
}

/// How this install stands with the server (None: it has no id, so it
/// isn't linked and nothing is asked).
fn status_at(p: &Path, send: Send) -> Result<Status, Fail> {
    let Some(id) = read_at(p).id else { return Ok(Status::default()) };
    let s = status_of(&send(STATUS_PATH, &serde_json::json!({ "link": id }))?).ok_or(Fail::Refused)?;
    keep(p, &s);
    Ok(s)
}

/// Unlinks this install: the server deletes it, then the id is forgotten.
/// Not reached: it stays as it is (the link is still there).
fn unlink_at(p: &Path, send: Send) -> Result<Status, Fail> {
    if let Some(id) = read_at(p).id {
        send(UNLINK_PATH, &serde_json::json!({ "link": id }))?;
    }
    change_at(p, |l| *l = Local { asked: l.asked, card: l.card, ..Default::default() });
    Ok(Status::default())
}

fn notify_at(p: &Path, send: Send, on: bool) -> Result<Status, Fail> {
    let id = read_at(p).id.ok_or(Fail::Refused)?;
    let s = status_of(&send(NOTIFY_PATH, &serde_json::json!({ "link": id, "on": on }))?).ok_or(Fail::Refused)?;
    keep(p, &s);
    Ok(s)
}

/// What the page shows now; changed by the threads below.
#[derive(Clone, Debug, Default)]
pub struct Live {
    /// A request is on its way.
    pub busy: bool,
    /// The code, and until when it is good.
    pub code: Option<(String, Instant)>,
    pub status: Option<Status>,
    pub error: Option<&'static str>,
    /// Just linked (said once).
    pub fresh: bool,
}

static LIVE: Mutex<Option<Live>> = Mutex::new(None);
/// One thread watching for the link at a time.
static WATCHING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn live() -> Live {
    let mut g = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    let l = g.get_or_insert_with(|| {
        let l = local();
        Live { status: l.linked.then(|| Status { linked: true, label: l.label, notify: l.notify, devices: Vec::new() }), ..Default::default() }
    });
    if l.code.as_ref().is_some_and(|c| c.1 <= Instant::now()) {
        l.code = None;
    }
    l.clone()
}

fn set(change: impl FnOnce(&mut Live)) {
    let _ = live();
    if let Some(l) = LIVE.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        change(l);
    }
}

/// Tests and pictures: the page as it is at each step, without a server.
#[cfg(test)]
pub fn show(l: Live) {
    let _ = live();
    *LIVE.lock().unwrap_or_else(|e| e.into_inner()) = Some(l);
}

/// Tests: the file as it is at a first start.
#[cfg(test)]
pub fn start_over() {
    if let Some(p) = path() {
        let _ = std::fs::remove_file(p);
    }
    show(Live::default());
}

/// Just linked: true once.
pub fn take_fresh() -> bool {
    let mut fresh = false;
    set(|l| fresh = std::mem::take(&mut l.fresh));
    fresh
}

fn took(result: Result<Status, Fail>) {
    set(|l| {
        l.busy = false;
        match result {
            Ok(s) => {
                l.fresh |= s.linked && !l.status.as_ref().is_some_and(|b| b.linked);
                if s.linked {
                    l.code = None;
                }
                l.status = Some(s);
                l.error = None;
            }
            Err(f) => l.error = Some(f.words()),
        }
    });
}

fn start(work: impl FnOnce(&Path) + std::marker::Send + 'static, wake: impl Fn() + std::marker::Send + 'static) {
    let Some(p) = path() else { return };
    set(|l| (l.busy, l.error) = (true, None));
    std::thread::spawn(move || {
        work(&p);
        wake();
    });
}

/// "Link this device": a code, then a look every few seconds for the link
/// while the code is good.
pub fn ask_code(wake: impl Fn() + std::marker::Send + Clone + 'static) {
    let again = wake.clone();
    start(
        move |p| match ask_code_at(p, &send, &new_id) {
            Ok((code, minutes)) => {
                set(|l| (l.busy, l.code, l.error) = (false, Some((code, Instant::now() + Duration::from_secs(minutes * 60))), None));
                watch(again);
            }
            Err(f) => set(|l| (l.busy, l.error) = (false, Some(f.words()))),
        },
        wake,
    );
}

fn watch(wake: impl Fn() + std::marker::Send + 'static) {
    use std::sync::atomic::Ordering;
    if WATCHING.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        while live().code.is_some() {
            std::thread::sleep(Duration::from_secs(4));
            if let Some(p) = path()
                && let Ok(s) = status_at(&p, &send)
                && s.linked
            {
                took(Ok(s));
                wake();
                break;
            }
        }
        WATCHING.store(false, Ordering::SeqCst);
        wake();
    });
}

/// Asks the server how this install stands (the page opening, and once at
/// the start for a linked install: it may have been unlinked on Discord).
pub fn refresh(wake: impl Fn() + std::marker::Send + 'static) {
    if local().id.is_none() {
        return;
    }
    start(|p| took(status_at(p, &send)), wake);
}

pub fn unlink(wake: impl Fn() + std::marker::Send + 'static) {
    start(
        |p| {
            let r = unlink_at(p, &send);
            if r.is_ok() {
                set(|l| l.code = None);
            }
            took(r);
        },
        wake,
    );
}

pub fn set_notify(on: bool, wake: impl Fn() + std::marker::Send + 'static) {
    start(move |p| took(notify_at(p, &send, on)), wake);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::RefCell;

    fn file(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("hp-discordlink-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d.join("discord-link.json")
    }

    /// The server, as far as Homeport sees it: one account's devices.
    #[derive(Default)]
    struct Server {
        linked: RefCell<Vec<String>>,
        notify: RefCell<bool>,
        seen: RefCell<Vec<(String, serde_json::Value)>>,
        down: RefCell<Option<Fail>>,
    }

    impl Server {
        fn send(&self, path: &str, body: &serde_json::Value) -> Result<serde_json::Value, Fail> {
            self.seen.borrow_mut().push((path.to_owned(), body.clone()));
            if let Some(f) = *self.down.borrow() {
                return Err(f);
            }
            let id = body["link"].as_str().unwrap().to_owned();
            let status = |s: &Server| {
                if s.linked.borrow().contains(&id) {
                    json!({ "linked": true, "label": "Windows PC", "notify": *s.notify.borrow(),
                        "devices": [{ "label": "Windows PC", "homeport": "0.4.11", "this": true }, { "label": "Steam Deck", "homeport": "0.4.10", "this": false }] })
                } else {
                    json!({ "linked": false })
                }
            };
            Ok(match path {
                CODE_PATH => json!({ "code": "ABCDEFGH", "minutes": 10 }),
                STATUS_PATH => status(self),
                UNLINK_PATH => {
                    self.linked.borrow_mut().retain(|l| *l != id);
                    json!({ "linked": false })
                }
                NOTIFY_PATH => {
                    *self.notify.borrow_mut() = body["on"].as_bool().unwrap();
                    status(self)
                }
                _ => unreachable!(),
            })
        }
    }

    #[test]
    fn the_link_id_is_random_made_once_and_sent_only_when_linked() {
        let p = file("id");
        let s = Server::default();
        assert_eq!(read_at(&p), Local::default());
        // Nothing is asked of the server before the player links.
        assert_eq!(status_at(&p, &|a, b| s.send(a, b)), Ok(Status::default()));
        assert!(s.seen.borrow().is_empty() && !p.exists());
        let (code, minutes) = ask_code_at(&p, &|a, b| s.send(a, b), &new_id).unwrap();
        assert_eq!((code.as_str(), minutes), ("ABCD-EFGH", 10));
        let id = read_at(&p).id.unwrap();
        assert!(valid_id(&id));
        // The request: the id, the system type, Homeport's version. Nothing else.
        let (path, body) = s.seen.borrow()[0].clone();
        assert_eq!(path, CODE_PATH);
        assert_eq!(body.as_object().unwrap().keys().map(String::as_str).collect::<Vec<_>>(), ["homeport", "link", "system"]);
        assert!(["windows", "linux", "steam deck"].contains(&body["system"].as_str().unwrap()));
        // Once: another code is for the same id.
        ask_code_at(&p, &|a, b| s.send(a, b), &|| panic!("made twice")).unwrap();
        assert_eq!(read_at(&p).id.as_deref(), Some(id.as_str()));
        // Two installs' ids differ, and say nothing of the computer.
        let other = new_id().unwrap();
        assert_ne!(id, other);
        let me = [std::env::var("USERNAME"), std::env::var("USER"), std::env::var("COMPUTERNAME")];
        assert!(me.iter().flatten().filter(|m| m.len() > 3).all(|m| !id.contains(&m.to_lowercase())));
        // Not linked yet: no report carries it.
        assert!(!read_at(&p).linked);
        s.linked.borrow_mut().push(id.clone());
        let st = status_at(&p, &|a, b| s.send(a, b)).unwrap();
        assert!(st.linked && st.label == "Windows PC" && st.devices.len() == 2 && st.devices[0].this);
        let l = read_at(&p);
        assert!(l.linked && l.asked && l.label == "Windows PC");
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn unlinking_here_or_on_discord_forgets_the_id() {
        let p = file("unlink");
        let s = Server::default();
        let send = |a: &str, b: &serde_json::Value| s.send(a, b);
        ask_code_at(&p, &send, &new_id).unwrap();
        let id = read_at(&p).id.unwrap();
        s.linked.borrow_mut().push(id.clone());
        status_at(&p, &send).unwrap();
        assert!(notify_at(&p, &send, true).unwrap().notify && read_at(&p).notify);
        // The server can't be reached: still linked, here and there.
        *s.down.borrow_mut() = Some(Fail::Offline);
        assert_eq!(unlink_at(&p, &send), Err(Fail::Offline));
        assert_eq!(status_at(&p, &send), Err(Fail::Offline));
        assert!(read_at(&p).linked && s.linked.borrow().contains(&id));
        *s.down.borrow_mut() = None;
        // Here.
        assert_eq!(unlink_at(&p, &send), Ok(Status::default()));
        assert!(s.linked.borrow().is_empty());
        assert_eq!(read_at(&p), Local { asked: true, ..Default::default() });
        // On Discord (/unlink): the next look finds out, and a new link gets a new id.
        ask_code_at(&p, &send, &new_id).unwrap();
        let second = read_at(&p).id.unwrap();
        assert_ne!(second, id);
        s.linked.borrow_mut().push(second.clone());
        status_at(&p, &send).unwrap();
        s.linked.borrow_mut().clear();
        assert!(!status_at(&p, &send).unwrap().linked);
        assert_eq!(read_at(&p), Local { asked: true, ..Default::default() });
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn offers_are_made_once_and_never_to_the_linked() {
        let p = file("offers");
        let due = |p: &Path| {
            let l = read_at(p);
            (!l.asked && !l.linked, l.card == 1 && !l.linked)
        };
        assert_eq!(due(&p), (true, false));
        // The first prepared game brings the card; a second one doesn't bring it back.
        let prepared = |p: &Path| {
            change_at(p, |l| {
                if l.card == 0 && !l.linked {
                    l.card = 1;
                }
            })
        };
        prepared(&p);
        assert_eq!(due(&p), (true, true));
        change_at(&p, |l| l.card = 2);
        change_at(&p, |l| l.asked = true);
        prepared(&p);
        assert_eq!(due(&p), (false, false));
        // Linking takes both away.
        let q = file("offers2");
        prepared(&q);
        keep(&q, &Status { linked: true, ..Default::default() });
        assert_eq!(due(&q), (false, false));
        // Later unlinked: still not asked again.
        change_at(&q, |l| l.id = Some("ab".repeat(16)));
        keep(&q, &Status::default());
        assert_eq!(due(&q), (false, false));
        for f in [p, q] {
            let _ = std::fs::remove_dir_all(f.parent().unwrap());
        }
    }

    #[test]
    fn what_the_server_says_is_read_carefully() {
        assert_eq!(code_of(&json!({ "code": "ABCDEFGH", "minutes": 10 })), Some(("ABCD-EFGH".into(), 10)));
        for bad in [json!({}), json!({ "code": "abc" }), json!({ "code": "ABCD<b>H" }), json!({ "code": 12345678 }), json!("x")] {
            assert_eq!(code_of(&bad), None, "{bad}");
        }
        assert_eq!(status_of(&json!({ "linked": false })), Some(Status::default()));
        assert_eq!(status_of(&json!({ "nonsense": 1 })), None);
        // Only plain words reach the page, and only so many.
        let s = status_of(&json!({ "linked": true, "label": "Windows PC 2\n<@123> @everyone", "devices": [{ "label": "x".repeat(200), "homeport": "0.4.11", "this": true }] })).unwrap();
        assert_eq!(s.label, "Windows PC 2123 everyone");
        assert_eq!(s.devices[0].label.len(), 40);
        // A file changed by hand: a bad id isn't one, and isn't linked.
        assert_eq!(local_of(&json!({ "id": "C:/Users/someone", "linked": true })), Local::default());
        assert!(valid_id(&"0a".repeat(16)) && !valid_id(&"0A".repeat(16)) && !valid_id("0a"));
    }

    #[test]
    fn the_words_lead_with_what_the_player_gets_and_promise_no_more() {
        assert!(BENEFITS[0].contains("can message you with the fix"));
        assert!(BENEFITS.iter().all(|b| !b.to_lowercase().contains("always") && !b.contains("guarantee")));
        assert!(PRIVACY.starts_with("Optional.") && PRIVACY.contains("/unlink") && PRIVACY.contains("deleted"));
        assert!(OFFER.contains("can reach out"));
    }
}
