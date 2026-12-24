//! Game stats, the server's side: takes the reports of players who said yes
//! (what is in one: `swrc_profiles::gamestats`; in plain words:
//! docs/privacy-stats.md) and tells Homeport's makers once a day how the
//! games run, in a private Discord channel.
//!
//! Part of `swrc-warmshare`, off unless it's started with `--stats`.
//!
//! What it keeps, in `<data>/stats`: the day's reports, one a line, sorted
//! (the order they came in is lost, no time is written), for 30 days; and
//! `state.json`: the crash kinds seen before and messages not posted yet.
//! No addresses: the rate limit knows them as a hash whose key is random
//! per run, for its ten minutes, in memory only, and the log names none.
//!
//! What it posts is made here from typed values and the words of fixed
//! lists: nothing a sender writes can get into a message. The webhook's
//! address is read from a file when something is posted; it is never
//! logged, and no answer of Discord's reaches a player.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::BuildHasher;
use std::io::Write;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};
use swrc_profiles::gamestats::{Crash, Game, Report, Session, System, Version};

/// Raw reports are kept this long.
pub const KEEP_DAYS: i64 = 30;
/// Reports kept a day in all, and from one address in `WINDOW`.
const MAX_A_DAY: usize = 2000;
const MAX_PER_ADDRESS: u32 = 6;
const WINDOW: Duration = Duration::from_secs(600);
/// Messages about a new crash kind a day (made-up ones can't fill the
/// channel); the others are counted in the summary.
const MAX_ALERTS: u32 = 5;
/// Fewer sessions of a kind of machine than this (in one game, one day) and
/// the summary doesn't name the machine: it could be one person's.
const FEWEST: usize = 5;
/// Crash kinds remembered (the oldest versions' go first).
const MAX_SEEN: usize = 5000;
/// A message Discord didn't take is tried again this long.
const POST_DAYS: i64 = 3;
/// What Discord takes in one message.
const MAX_MESSAGE: usize = 2000;

#[derive(Clone, Debug)]
pub struct Config {
    pub dir: PathBuf,
    /// The file holding the webhook's address. None, or no such file: the
    /// reports are kept and nothing is posted.
    pub webhook: Option<PathBuf>,
}

type Seen = (Version, Game, Crash);

#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct State {
    /// The last day whose summary was made.
    summed: i64,
    /// Messages to post: the day they were made, the words.
    waiting: Vec<(i64, String)>,
    seen: BTreeSet<Seen>,
    /// New crash kinds told today, and those not told.
    alerts: u32,
    untold: u32,
}

struct Inner {
    day: i64,
    today: Vec<Report>,
    state: State,
    changed: bool,
}

pub struct Stats {
    config: Config,
    inner: Mutex<Inner>,
    limiter: Mutex<HashMap<u64, (Instant, u32)>>,
    secret: std::collections::hash_map::RandomState,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Days since 1970 (UTC).
pub fn today() -> i64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64 / 86400)
}

/// Year, month and day of a day number.
fn date(day: i64) -> (i64, u32, u32) {
    let z = day + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m as u32, (doy - (153 * mp + 2) / 5 + 1) as u32)
}

fn file_name(day: i64) -> String {
    let (y, m, d) = date(day);
    format!("{y:04}-{m:02}-{d:02}.jsonl")
}

impl Stats {
    pub fn open(config: Config, now: i64) -> std::io::Result<Stats> {
        std::fs::create_dir_all(&config.dir)?;
        let state = std::fs::read(config.dir.join("state.json")).ok().and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_default();
        let s = Stats {
            inner: Mutex::new(Inner { day: now, today: Vec::new(), state, changed: false }),
            config,
            limiter: Default::default(),
            secret: Default::default(),
        };
        {
            let mut i = lock(&s.inner);
            // Days that ended while the server was off.
            for day in now - KEEP_DAYS..now {
                if day > i.state.summed {
                    let reports = s.read_day(day);
                    i.sum_up(day, &reports);
                }
            }
            i.today = s.read_day(now);
            i.changed = true;
        }
        Ok(s)
    }

    fn read_day(&self, day: i64) -> Vec<Report> {
        let text = std::fs::read_to_string(self.config.dir.join(file_name(day))).unwrap_or_default();
        text.lines().filter_map(|l| Report::parse(l.as_bytes()).ok()).take(MAX_A_DAY).collect()
    }

    /// Whether another report may come from `ip` now.
    fn allow(&self, ip: IpAddr, now: Instant) -> bool {
        let who = self.secret.hash_one(crate::warmshare::RateLimiter::bucket(ip));
        let mut l = lock(&self.limiter);
        // Whoever's ten minutes are over is forgotten (`tick` does so too).
        l.retain(|_, (start, _)| now.duration_since(*start) < WINDOW);
        if l.len() >= 10_000 && !l.contains_key(&who) {
            return false;
        }
        let e = l.entry(who).or_insert((now, 0));
        e.1 += 1;
        e.1 <= MAX_PER_ADDRESS
    }

    /// Before the body is read: the status to refuse a request with.
    pub fn refuse(&self, ip: IpAddr) -> Option<u16> {
        (!self.allow(ip, Instant::now())).then_some(429)
    }

    /// Takes one report: the status to answer with (the sender is told no more).
    pub fn take(&self, body: &[u8], now: i64) -> u16 {
        let Ok(r) = Report::parse(body) else { return 400 };
        let mut i = lock(&self.inner);
        self.turn(&mut i, now);
        if i.today.len() >= MAX_A_DAY {
            return 503;
        }
        i.today.push(r);
        i.changed = true;
        if let Some(c) = r.session.and_then(|s| s.crash) {
            i.crash(r.homeport, r.game, c);
        }
        200
    }

    /// A new day: the one before is written, summed up and put away.
    fn turn(&self, i: &mut Inner, now: i64) {
        if now <= i.day {
            return;
        }
        self.write_day(i);
        let (day, reports) = (i.day, std::mem::take(&mut i.today));
        i.sum_up(day, &reports);
        i.day = now;
        i.changed = true;
    }

    fn write_day(&self, i: &Inner) -> bool {
        // Sorted: which came first, or together, can't be told.
        let mut lines: Vec<String> = i.today.iter().map(Report::to_json).collect();
        lines.sort();
        let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
        lines.is_empty() || swrc_profiles::write_atomic(&self.config.dir.join(file_name(i.day)), text.as_bytes()).is_ok()
    }

    /// Deletes the raw reports of more than `KEEP_DAYS` ago (and what an
    /// interrupted write of one left behind).
    fn prune(&self, now: i64) {
        let oldest = file_name(now - KEEP_DAYS);
        for e in std::fs::read_dir(&self.config.dir).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let old = name.ends_with(".jsonl") && name.as_str() < oldest.as_str();
            let left = name.starts_with('.') && name.ends_with(".tmp");
            if old || left {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }

    /// Every few seconds: writes what changed, turns the day, and hands back
    /// the messages to post.
    pub fn tick(&self, now: i64) -> Vec<(i64, String)> {
        lock(&self.limiter).retain(|_, (start, _)| start.elapsed() < WINDOW);
        let mut i = lock(&self.inner);
        self.turn(&mut i, now);
        if i.changed {
            self.prune(now);
            i.state.waiting.retain(|(d, _)| now - d < POST_DAYS);
            i.changed = !(self.write_day(&i) & self.write_state(&i.state));
        }
        i.state.waiting.clone()
    }

    fn write_state(&self, s: &State) -> bool {
        serde_json::to_vec(s).is_ok_and(|t| swrc_profiles::write_atomic(&self.config.dir.join("state.json"), &t).is_ok())
    }

    /// A message was posted.
    fn posted(&self, m: &(i64, String)) {
        let mut i = lock(&self.inner);
        if let Some(at) = i.state.waiting.iter().position(|w| w == m) {
            i.state.waiting.remove(at);
            let _ = self.write_state(&i.state);
        }
    }

    /// Posts what waits; an error (never the address) ends the round.
    pub fn post(&self, waiting: &[(i64, String)]) -> Result<(), String> {
        let Some(file) = &self.config.webhook else { return Ok(()) };
        for (n, m) in waiting.iter().enumerate() {
            // Read each time: the owner can change or remove it.
            let Ok(text) = std::fs::read_to_string(file) else { return Ok(()) };
            let url = webhook(&text).ok_or("the webhook file doesn't hold a Discord webhook's address")?;
            if n > 0 {
                std::thread::sleep(Duration::from_secs(2));
            }
            send(url, &m.1)?;
            self.posted(m);
        }
        Ok(())
    }

    /// Runs `tick` and `post` for good, on a thread of its own.
    pub fn run(&self) {
        let mut quiet_until = Instant::now();
        loop {
            let waiting = self.tick(today());
            if !waiting.is_empty() && Instant::now() >= quiet_until {
                if let Err(e) = self.post(&waiting) {
                    crate::log(format!("stats: not posted ({e}); again in 10 minutes"));
                    quiet_until = Instant::now() + Duration::from_secs(600);
                }
            }
            std::thread::sleep(Duration::from_secs(5));
        }
    }
}

impl Inner {
    fn say(&mut self, text: String) {
        self.state.waiting.push((self.day, text));
        // Never many, even with the channel gone.
        let n = self.state.waiting.len().saturating_sub(40);
        self.state.waiting.drain(..n);
    }

    fn crash(&mut self, v: Version, game: Game, c: Crash) {
        if !self.state.seen.insert((v, game, c)) {
            return;
        }
        while self.state.seen.len() > MAX_SEEN {
            self.state.seen.pop_first();
        }
        if self.state.alerts >= MAX_ALERTS {
            self.state.untold += 1;
            return;
        }
        self.state.alerts += 1;
        // Never the machine: one session is one person's.
        self.say(format!("New kind of crash: {}", crash_words(v, game, c)));
    }

    fn sum_up(&mut self, day: i64, reports: &[Report]) {
        self.state.summed = day;
        let untold = std::mem::take(&mut self.state.untold);
        self.state.alerts = 0;
        if !reports.is_empty() {
            self.say(summary(day, reports, untold));
        }
    }
}

fn crash_words(v: Version, game: Game, c: Crash) -> String {
    let at = c.address.map(|a| format!(" at {:x}", a.0)).unwrap_or_default();
    let place = match c.place {
        swrc_profiles::gamestats::Place::Game => "the game",
        swrc_profiles::gamestats::Place::Homeport => "Homeport",
        swrc_profiles::gamestats::Place::Other => "another program's code",
    };
    format!("{} {}, Homeport {v}: {} in {place}{at}", game.name(), game.update(), c.kind.text())
}

/// The kind of machine the summary speaks of.
fn machine(r: &Report, s: &Session) -> String {
    match (r.system, s.run.gpu) {
        (System::SteamDeck, _) => "Steam Deck".into(),
        (sys, gpu) => format!("{} with {}", if sys == System::Windows { "Windows" } else { "Linux" }, gpu.map_or("an unknown card".into(), |g| g.to_string())),
    }
}

fn middle(mut v: Vec<u16>) -> Option<u16> {
    v.sort_unstable();
    v.get(v.len() / 2).copied()
}

fn fps(s: &[&Session]) -> String {
    let of = |f: fn(&Session) -> Option<u16>| middle(s.iter().filter_map(|s| f(s)).collect());
    match (of(|s| s.run.fps_median), of(|s| s.run.fps_p10), of(|s| s.run.normal_fps)) {
        (Some(m), Some(l), Some(n)) => format!("{m} fps of {n}, low {l}"),
        (Some(m), Some(l), None) => format!("{m} fps, low {l}"),
        _ => "no frame rates".into(),
    }
}

fn plural(n: usize, one: &str, more: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { more })
}

/// One day in one message.
pub fn summary(day: i64, reports: &[Report], untold: u32) -> String {
    const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    let (y, m, d) = date(day);
    let sessions: Vec<(&Report, &Session)> = reports.iter().filter_map(|r| Some((r, r.session.as_ref()?))).collect();
    let mut crashes: BTreeMap<Seen, usize> = BTreeMap::new();
    for (r, s) in &sessions {
        if let Some(c) = s.crash {
            *crashes.entry((r.homeport, r.game, c)).or_default() += 1;
        }
    }
    let crashed = |s: &[&Session]| s.iter().filter(|s| s.crash.is_some() || s.end == swrc_profiles::gamestats::End::Crashed).count();
    let every: Vec<&Session> = sessions.iter().map(|s| s.1).collect();
    let mut lines = vec![format!(
        "**Game stats, {d} {} {y}**: {}, {}, {}",
        MONTHS[(m as usize - 1).min(11)],
        plural(every.len(), "session", "sessions"),
        plural(crashed(&every), "crash", "crashes"),
        plural(reports.len() - every.len(), "Prepare", "Prepares"),
    )];

    let mut games: BTreeMap<Game, Vec<(&Report, &Session)>> = BTreeMap::new();
    for (r, s) in &sessions {
        games.entry(r.game).or_default().push((r, s));
    }
    let mut games: Vec<_> = games.into_iter().collect();
    games.sort_by_key(|(_, s)| std::cmp::Reverse(s.len()));
    for (game, s) in games {
        let all: Vec<&Session> = s.iter().map(|s| s.1).collect();
        let mut line = format!("**{} {}**: {}, {}", game.name(), game.update(), plural(all.len(), "session", "sessions"), fps(&all));
        let freezes: u32 = all.iter().map(|s| s.run.freezes).sum();
        if freezes > 0 {
            let longest = all.iter().map(|s| s.run.longest_freeze_ms).max().unwrap_or(0);
            line += &format!(", {} (longest {:.1} s)", plural(freezes as usize, "freeze", "freezes"), longest as f32 / 1000.0);
        }
        if crashed(&all) > 0 {
            line += &format!(", {}", plural(crashed(&all), "crash", "crashes"));
        }
        let modded = all.iter().filter(|s| s.mods).count();
        if modded > 0 {
            line += &format!(", {modded} with mods");
        }
        lines.push(line);
        // By kind of machine, those with enough sessions; the rest unnamed.
        let mut kinds: BTreeMap<String, Vec<&Session>> = BTreeMap::new();
        for (r, s) in &s {
            kinds.entry(machine(r, s)).or_default().push(s);
        }
        let (named, few): (Vec<_>, Vec<_>) = kinds.into_iter().partition(|(_, s)| s.len() >= FEWEST);
        if !named.is_empty() {
            let few: Vec<&Session> = few.into_iter().flat_map(|(_, s)| s).collect();
            let rest = (!few.is_empty()).then(|| ("other".to_owned(), few));
            for (name, s) in named.into_iter().chain(rest) {
                lines.push(format!("- {name}: {}, {}", s.len(), fps(&s)));
            }
        }
    }

    if untold > 0 {
        lines.push(format!("{untold} more new kinds of crash weren't told as they came."));
    }
    if !crashes.is_empty() {
        lines.push("**Crashes**".into());
        let mut v: Vec<_> = crashes.into_iter().collect();
        v.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        lines.extend(v.into_iter().map(|((v, g, c), n)| format!("- {n}x {}", crash_words(v, g, c))));
    }
    let mut failed: BTreeMap<(Game, &str, &str), usize> = BTreeMap::new();
    for r in reports {
        if let Some(f) = r.prepare.and_then(|p| p.failed) {
            *failed.entry((r.game, f.step.text(), f.error.text())).or_default() += 1;
        }
    }
    if !failed.is_empty() {
        lines.push("**Prepares that failed**".into());
        let mut v: Vec<_> = failed.into_iter().collect();
        v.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        lines.extend(v.into_iter().map(|((g, step, why), n)| format!("- {n}x {}: {step}, {why}", g.name())));
    }

    // As many whole lines as one message holds.
    let total = lines.len();
    let mut out = String::new();
    for (n, l) in lines.iter().enumerate() {
        if out.chars().count() + l.chars().count() + 60 > MAX_MESSAGE {
            out += &format!("(and {} more lines, in the server's file)", total - n);
            break;
        }
        out += l;
        out.push('\n');
    }
    out.trim_end().to_owned()
}

/// The webhook's address in a file's text: Discord's own, or a test's on
/// this computer. Anything else isn't posted to.
fn webhook(text: &str) -> Option<&str> {
    let url = text.trim();
    let plain = url.bytes().all(|b| b.is_ascii_alphanumeric() || b":/._-".contains(&b));
    let known = ["https://discord.com/api/webhooks/", "https://discordapp.com/api/webhooks/", "http://127.0.0.1:"].iter().any(|p| url.starts_with(p));
    (plain && known).then_some(url)
}

/// Posts one message with curl. The address goes in on its standard input:
/// arguments can be read by other programs.
fn send(url: &str, text: &str) -> Result<(), String> {
    // allowed_mentions: nothing in a message can call people.
    let body = serde_json::json!({ "content": text, "allowed_mentions": { "parse": [] } }).to_string();
    let quoted = body.replace('\\', "\\\\").replace('"', "\\\"");
    let config = format!("url = \"{url}\"\nheader = \"Content-Type: application/json\"\ndata-raw = \"{quoted}\"\n");
    let mut c = Command::new("curl");
    c.args(["-q", "-s", "-o", null(), "-w", "%{http_code}", "--proto", "=http,https", "--connect-timeout", "10", "--max-time", "30", "--config", "-"]);
    let mut child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|_| "no curl here")?;
    if let Some(mut i) = child.stdin.take() {
        let _ = i.write_all(config.as_bytes());
    }
    let out = child.wait_with_output().map_err(|_| "curl stopped")?;
    match String::from_utf8_lossy(&out.stdout).trim() {
        "200" | "204" => Ok(()),
        code if code.len() == 3 && code != "000" => Err(format!("Discord answered {}", code.chars().filter(char::is_ascii_digit).collect::<String>())),
        _ => Err(format!("curl error {}", out.status.code().unwrap_or(-1))),
    }
}

fn null() -> &'static str {
    if cfg!(windows) { "NUL" } else { "/dev/null" }
}

/// For tests and looking into something: a day's raw file.
pub fn day_file(dir: &Path, day: i64) -> PathBuf {
    dir.join(file_name(day))
}

#[cfg(test)]
mod tests {
    use super::*;
    use swrc_profiles::gamestats::{Cpu, CrashKind, End, Failure, Gpu, Place, Prepare, PrepareError, Step};

    const DAY: i64 = 20_000;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("swrc-stats-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn open(d: &Path, now: i64) -> Stats {
        Stats::open(Config { dir: d.to_path_buf(), webhook: None }, now).unwrap()
    }

    fn report(system: System, crash: Option<u64>) -> Report {
        let mut r = Report::example(Version(0, 4, 3), system, Cpu::Ryzen(7, 5), 32);
        let s = r.session.as_mut().unwrap();
        s.crash = crash.map(|a| Crash::new(CrashKind::BadMemory, Place::Game, Some(a)));
        s.end = if crash.is_some() { End::Crashed } else { End::Closed };
        r
    }

    #[test]
    fn dates() {
        assert_eq!(date(0), (1970, 1, 1));
        assert_eq!(date(11_016), (2000, 2, 29));
        assert_eq!(date(20_810), (2026, 12, 23));
        assert_eq!(file_name(20_810), "2026-12-23.jsonl");
    }

    #[test]
    fn a_new_crash_kind_is_told_once_without_the_machine() {
        let d = dir("crash");
        let s = open(&d, DAY);
        for _ in 0..3 {
            assert_eq!(s.take(report(System::SteamDeck, Some(0x8001234)).to_json().as_bytes(), DAY), 200);
        }
        let w = s.tick(DAY);
        assert_eq!(w.len(), 1);
        assert_eq!(w[0].1, "New kind of crash: Pokémon Shield 1.3.2, Homeport 0.4.3: bad memory access in the game at 8001234");
        // Started again: still known. Made-up ones: five messages a day.
        drop(s);
        let s = open(&d, DAY);
        s.take(report(System::SteamDeck, Some(0x8001234)).to_json().as_bytes(), DAY);
        assert_eq!(s.tick(DAY).len(), 1);
        for a in 0..20 {
            s.take(report(System::Windows, Some(0x9000000 + a)).to_json().as_bytes(), DAY);
        }
        assert_eq!(s.tick(DAY).len(), MAX_ALERTS as usize);
        let w = s.tick(DAY + 1);
        assert!(w.last().unwrap().1.contains("16 more new kinds of crash"), "{w:?}");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn the_day_is_summed_up_and_the_raw_file_says_no_order_or_time() {
        let d = dir("day");
        let s = open(&d, DAY);
        for n in 0..6 {
            s.take(report(System::SteamDeck, (n == 0).then_some(0x10)).to_json().as_bytes(), DAY);
        }
        for _ in 0..4 {
            s.take(report(System::Windows, None).to_json().as_bytes(), DAY);
        }
        let mut p = report(System::Linux, None);
        p.session = None;
        p.prepare = Some(Prepare { minutes: 20, ok: false, failed: Some(Failure { step: Step::Build, error: PrepareError::Disk }) });
        s.take(p.to_json().as_bytes(), DAY);
        s.tick(DAY);
        let raw = std::fs::read_to_string(day_file(&d, DAY)).unwrap();
        let lines: Vec<&str> = raw.lines().collect();
        assert_eq!(lines.len(), 11);
        assert!(lines.is_sorted());
        // The next day (also when the server was off at midnight).
        drop(s);
        let s = open(&d, DAY + 2);
        let w = s.tick(DAY + 2);
        assert_eq!(w.len(), 2, "{w:?}");
        let t = &w[1].1;
        assert!(t.starts_with("**Game stats, 4 October 2024**: 10 sessions, 1 crash, 1 Prepare\n"), "{t}");
        assert!(t.contains("- Steam Deck: 6, 30 fps of 30, low 29"), "{t}");
        // Four sessions of one kind of machine: not named.
        assert!(t.contains("- other: 4,") && !t.contains("RTX") && !t.contains("Windows"), "{t}");
        assert!(t.contains("- 1x Pokémon Shield: build, disk full"), "{t}");
        // Summed up once.
        drop(s);
        assert_eq!(open(&d, DAY + 2).tick(DAY + 2).len(), 2);
        // The raw file goes after 30 days, not before.
        open(&d, DAY + 30).tick(DAY + 30);
        assert!(day_file(&d, DAY).exists());
        open(&d, DAY + 31).tick(DAY + 31);
        assert!(!day_file(&d, DAY).exists());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_full_day_still_fits_one_message() {
        let mut v = Vec::new();
        for (n, t) in swrc_profiles::support::TESTED.iter().enumerate() {
            for sys in [System::Windows, System::Linux, System::SteamDeck] {
                for k in 0..5 {
                    let mut r = report(sys, Some((n * 100 + k) as u64));
                    r.game = Game::of(t.title_id, t.allowed()[0].0);
                    r.session.as_mut().unwrap().run.gpu = Some(Gpu::OtherAmd);
                    v.push(r);
                }
            }
        }
        let t = summary(DAY, &v, 0);
        assert!(t.chars().count() <= MAX_MESSAGE && t.contains("more lines, in the server's file"), "{t}");
    }

    #[test]
    fn junk_is_refused_and_leaves_nothing_behind() {
        let d = dir("junk");
        let s = open(&d, DAY);
        for body in [&b"{\"v\":1}"[..], b"@everyone zebedee", b"\xff\xfe", &[b'x'; 5000]] {
            assert_eq!(s.take(body, DAY), 400);
        }
        assert!(s.tick(DAY).is_empty());
        assert!(!day_file(&d, DAY).exists());
        assert!(!std::fs::read_to_string(d.join("state.json")).unwrap().contains("zebedee"));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn one_address_is_held_back_and_forgotten() {
        let d = dir("limit");
        let s = open(&d, DAY);
        let (a, b): (IpAddr, IpAddr) = ("203.0.113.5".parse().unwrap(), "203.0.113.6".parse().unwrap());
        let now = Instant::now();
        assert_eq!((0..10).filter(|_| s.allow(a, now)).count(), MAX_PER_ADDRESS as usize);
        assert!(s.allow(b, now));
        assert!(s.allow(a, now + WINDOW));
        assert_eq!(lock(&s.limiter).len(), 1, "the other is forgotten");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn only_discords_addresses_are_posted_to() {
        assert!(webhook("https://discord.com/api/webhooks/1/a-b_c\n").is_some());
        for bad in ["", "https://discord.com.example.org/api/webhooks/1/a", "https://example.org/", "https://discord.com/api/webhooks/1/a\"\nurl = \"x"] {
            assert!(webhook(bad).is_none(), "{bad}");
        }
    }
}
