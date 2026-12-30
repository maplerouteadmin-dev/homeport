//! Game stats, the server's side: takes the reports of players who said yes
//! (what is in one: `swrc_profiles::gamestats`; in plain words:
//! docs/privacy-stats.md) and posts each one, as it comes, in a private
//! Discord channel only Homeport's makers can read.
//!
//! Part of `swrc-warmshare`, off unless it's started with `--stats`.
//!
//! What it keeps, in `<data>/stats`: the day's reports, one a line, sorted
//! (the order they came in is lost, no time is written), for 30 days; and
//! `state.json`: the crash kinds seen before, messages not posted yet, and
//! the ids of posted messages, which it deletes from the channel after 30
//! days too. No addresses: the rate limit knows them as a hash whose key is
//! random per run, for its ten minutes, in memory only, and the log names
//! none.
//!
//! What it posts is made here from typed values and the words of fixed
//! lists: nothing a sender writes can get into a message. The webhook's
//! address is read from a file when something is posted; it is never
//! logged, and no answer of Discord's reaches a player.
//!
//! "Send the log" (0.4.6 on): a player who said yes may also send the end of
//! a failed step's log, which they read first; Homeport took out names,
//! paths and addresses (`swrc_profiles::scrub`), and this server does so
//! again. It is posted as a text file beside the report's line, and is not
//! kept here: only in memory until posted, then the post goes after 30 days
//! like the others. At most `MAX_LOGS_PER_ADDRESS` an hour from one address
//! and `MAX_LOGS_A_DAY` in all.
//!
//! Posting: one message per report, at most `PER_MINUTE` messages a minute
//! (Discord takes 30 a minute from a webhook). When more reports wait than
//! the minute has messages left, several go into one message, so none is
//! dropped. Once a day, a one-line total of the day before.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::hash::BuildHasher;
use std::io::Write;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};
use swrc_profiles::gamestats::{Crash, End, Game, Place, Report, Run, Session, System, Version};

/// Raw reports, and the messages posted about them, are kept this long.
pub const KEEP_DAYS: i64 = 30;
/// Reports kept a day in all, and from one address in `WINDOW`.
const MAX_A_DAY: usize = 2000;
const MAX_PER_ADDRESS: u32 = 6;
const WINDOW: Duration = Duration::from_secs(600);
/// Messages posted a minute at most; past it, reports share messages.
const PER_MINUTE: usize = 20;
/// Lines waiting to be posted at most (a day's reports, and a few).
const MAX_WAITING: usize = MAX_A_DAY + 50;
/// Posted messages remembered for deleting (more than 30 full days).
const MAX_POSTED: usize = 70_000;
/// Crash kinds remembered (the oldest versions' go first).
const MAX_SEEN: usize = 5000;
/// A line Discord didn't take is tried again this long.
const POST_DAYS: i64 = 3;
/// What Discord takes in one message.
const MAX_MESSAGE: usize = 2000;
/// Logs taken a day in all, from one address in `LOG_WINDOW`, and waiting
/// (in memory) to be posted.
const MAX_LOGS_A_DAY: usize = 100;
const MAX_LOGS_PER_ADDRESS: u32 = 3;
const LOG_WINDOW: Duration = Duration::from_secs(3600);
const MAX_LOGS_WAITING: usize = 20;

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
    /// The last day whose total was made.
    summed: i64,
    /// Lines to post: the day they were made, the words.
    waiting: Vec<(i64, String)>,
    seen: BTreeSet<Seen>,
    /// Posted messages: the day, Discord's id. Deleted after `KEEP_DAYS`.
    posted: Vec<(i64, u64)>,
    /// Lines that found the queue full (their reports are in the file).
    dropped: u32,
}

struct Inner {
    day: i64,
    today: Vec<Report>,
    state: State,
    changed: bool,
    /// Logs to post: the report's line, the log. Memory only.
    logs: VecDeque<(String, String)>,
    logs_today: usize,
}

pub struct Stats {
    config: Config,
    inner: Mutex<Inner>,
    limiter: Mutex<HashMap<u64, (Instant, u32)>>,
    log_limiter: Mutex<HashMap<u64, (Instant, u32)>>,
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
            inner: Mutex::new(Inner { day: now, today: Vec::new(), state, changed: false, logs: VecDeque::new(), logs_today: 0 }),
            config,
            limiter: Default::default(),
            log_limiter: Default::default(),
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
        let new = r.session.and_then(|s| s.crash).is_some_and(|c| i.crash(r.homeport, r.game, c.kind_only()));
        i.say(report_line(&r, new));
        200
    }

    /// Takes one log a player chose to send: the status to answer with.
    /// `ip` only counts it (hashed, for an hour).
    pub fn take_log(&self, ip: IpAddr, body: &[u8], now: i64) -> u16 {
        {
            let who = self.secret.hash_one(crate::warmshare::RateLimiter::bucket(ip));
            let mut l = lock(&self.log_limiter);
            l.retain(|_, (start, _)| start.elapsed() < LOG_WINDOW);
            if l.len() >= 10_000 && !l.contains_key(&who) {
                return 429;
            }
            let e = l.entry(who).or_insert((Instant::now(), 0));
            e.1 += 1;
            if e.1 > MAX_LOGS_PER_ADDRESS {
                return 429;
            }
        }
        let Ok(u) = swrc_profiles::gamestats::LogUpload::parse(body) else { return 400 };
        let mut i = lock(&self.inner);
        self.turn(&mut i, now);
        if i.logs_today >= MAX_LOGS_A_DAY || i.logs.len() >= MAX_LOGS_WAITING {
            return 503;
        }
        i.logs_today += 1;
        // Scrubbed again here: the client's scrub may be an old one's.
        let log = swrc_profiles::scrub::scrub(&u.log, &swrc_profiles::scrub::Known::default());
        let line = format!("📎 log · {}", report_line(&u.report, false));
        i.logs.push_back((line, log));
        200
    }

    /// The next log waiting to be posted.
    fn next_log(&self) -> Option<(String, String)> {
        lock(&self.inner).logs.front().cloned()
    }

    fn log_posted(&self, id: Option<u64>) {
        let mut i = lock(&self.inner);
        i.logs.pop_front();
        if let Some(id) = id {
            let day = i.day;
            i.state.posted.push((day, id));
        }
        i.changed = true;
    }

    /// Posts the next waiting log, if any (true when one was posted).
    fn post_log(&self) -> Result<bool, String> {
        let Some(file) = &self.config.webhook else { return Ok(false) };
        let Some((line, log)) = self.next_log() else { return Ok(false) };
        let Ok(text) = std::fs::read_to_string(file) else { return Ok(false) };
        let url = webhook(&text).ok_or("the webhook file doesn't hold a Discord webhook's address")?;
        let id = send_file(url, &line, &log, &self.config.dir)?;
        self.log_posted(id);
        Ok(true)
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
        i.logs_today = 0;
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
    /// the lines to post.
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

    /// These lines (the first ones waiting) were posted, as message `id`.
    fn posted(&self, lines: &[(i64, String)], id: Option<u64>) {
        let mut i = lock(&self.inner);
        if i.state.waiting.starts_with(lines) {
            i.state.waiting.drain(..lines.len());
        }
        if let Some(id) = id {
            let day = i.day;
            i.state.posted.push((day, id));
            let n = i.state.posted.len().saturating_sub(MAX_POSTED);
            i.state.posted.drain(..n);
        }
        let _ = self.write_state(&i.state);
    }

    /// Posted messages `KEEP_DAYS` old or more, oldest first.
    fn expired(&self, now: i64) -> Vec<u64> {
        lock(&self.inner).state.posted.iter().filter(|(d, _)| now - d >= KEEP_DAYS).map(|p| p.1).collect()
    }

    fn deleted(&self, id: u64) {
        let mut i = lock(&self.inner);
        i.state.posted.retain(|p| p.1 != id);
        let _ = self.write_state(&i.state);
    }

    /// Posts what waits, in `budget` messages at most; an error (never the
    /// address) ends the round. The number of messages sent.
    pub fn post(&self, waiting: &[(i64, String)], budget: usize) -> Result<usize, String> {
        let Some(file) = &self.config.webhook else { return Ok(0) };
        let (mut at, mut sent) = (0, 0);
        while at < waiting.len() && sent < budget {
            // Read each time: the owner can change or remove it.
            let Ok(text) = std::fs::read_to_string(file) else { return Ok(sent) };
            let url = webhook(&text).ok_or("the webhook file doesn't hold a Discord webhook's address")?;
            if sent > 0 {
                std::thread::sleep(Duration::from_secs(2));
            }
            let n = lines_in_next(&waiting[at..], budget - sent);
            let lines = &waiting[at..at + n];
            let message: Vec<&str> = lines.iter().map(|l| l.1.as_str()).collect();
            let id = send(url, &message.join("\n"))?;
            self.posted(lines, id);
            at += n;
            sent += 1;
        }
        Ok(sent)
    }

    /// Deletes up to `most` messages posted `KEEP_DAYS` ago or more.
    fn delete_old(&self, now: i64, most: usize) -> Result<(), String> {
        let Some(file) = &self.config.webhook else { return Ok(()) };
        for id in self.expired(now).into_iter().take(most) {
            let Ok(text) = std::fs::read_to_string(file) else { return Ok(()) };
            let url = webhook(&text).ok_or("the webhook file doesn't hold a Discord webhook's address")?;
            delete(url, id)?;
            self.deleted(id);
            std::thread::sleep(Duration::from_secs(2));
        }
        Ok(())
    }

    /// Runs `tick` and `post` for good, on a thread of its own.
    pub fn run(&self) {
        let mut quiet_until = Instant::now();
        let mut minute: VecDeque<Instant> = VecDeque::new();
        loop {
            let waiting = self.tick(today());
            while minute.front().is_some_and(|t| t.elapsed() >= Duration::from_secs(60)) {
                minute.pop_front();
            }
            if Instant::now() >= quiet_until {
                let mut budget = PER_MINUTE.saturating_sub(minute.len());
                // A log first (one a round), then the lines.
                let logged = if budget > 0 { self.post_log() } else { Ok(false) };
                if logged == Ok(true) {
                    minute.push_back(Instant::now());
                    budget -= 1;
                }
                let done = logged.and_then(|_| if waiting.is_empty() || budget == 0 { Ok(0) } else { self.post(&waiting, budget) });
                let done = done.and_then(|n| {
                    minute.extend(std::iter::repeat_n(Instant::now(), n));
                    // Old messages go when nothing else waits.
                    if n == 0 && waiting.is_empty() { self.delete_old(today(), 3) } else { Ok(()) }
                });
                if let Err(e) = done {
                    crate::log(format!("stats: not posted ({e}); again in a minute"));
                    quiet_until = Instant::now() + Duration::from_secs(60);
                }
            }
            std::thread::sleep(Duration::from_secs(5));
        }
    }
}

/// How many of the waiting lines go into the next message: one each while
/// the minute has messages enough, else as many as one message holds.
fn lines_in_next(waiting: &[(i64, String)], budget: usize) -> usize {
    if waiting.len() <= budget {
        return 1;
    }
    let mut chars = 0;
    let mut n = 0;
    for l in waiting {
        chars += l.1.chars().count() + 1;
        if n > 0 && chars > MAX_MESSAGE {
            break;
        }
        n += 1;
    }
    n.max(1)
}

impl Inner {
    fn say(&mut self, text: String) {
        if self.state.waiting.len() >= MAX_WAITING {
            self.state.dropped += 1;
            return;
        }
        self.state.waiting.push((self.day, text));
    }

    /// Notes a crash kind: whether it is new.
    fn crash(&mut self, v: Version, game: Game, c: Crash) -> bool {
        if !self.state.seen.insert((v, game, c)) {
            return false;
        }
        while self.state.seen.len() > MAX_SEEN {
            self.state.seen.pop_first();
        }
        true
    }

    fn sum_up(&mut self, day: i64, reports: &[Report]) {
        self.state.summed = day;
        let dropped = std::mem::take(&mut self.state.dropped);
        if !reports.is_empty() {
            self.say(summary(day, reports, dropped));
        }
    }
}

fn crash_words(c: Crash) -> String {
    let at = c.address.map(|a| format!(" at {:x}", a.0)).unwrap_or_default();
    let place = match c.place {
        Place::Game => "the game",
        Place::Homeport => "Homeport",
        Place::Other => "another program's code",
    };
    let trace: Vec<String> = c.trace.iter().flatten().map(|a| format!("{:x}", a.0)).collect();
    let trace = if trace.is_empty() { String::new() } else { format!(" (from {})", trace.join(" < ")) };
    let part = c.part.map(|p| format!(", part: {}", p.text())).unwrap_or_default();
    format!("{} in {place}{at}{trace}{part}", c.kind.text())
}

/// The technical details of consent 3's failures, readable.
fn failure_details(f: &swrc_profiles::gamestats::Failure) -> String {
    let mut p = Vec::new();
    if let Some(e) = f.exit {
        p.push(if (129..=192).contains(&e) { format!("signal {}", e - 128) } else if e as u32 >= 0xC000_0000 { format!("exit 0x{:08X}", e as u32) } else { format!("exit {e}") });
    }
    if let Some(c) = f.compiler {
        p.push(match f.compiler_major {
            Some(m) => format!("{} {m}", c.text()),
            None => c.text().to_string(),
        });
    }
    if let Some(n) = f.file {
        p.push(format!("file swrc_funcs_{n}.c"));
    }
    match (f.memory_free_gb, f.memory_low_gb) {
        (Some(free), Some(low)) => p.push(format!("memory {free} GB free (lowest {low} GB)")),
        (Some(free), None) => p.push(format!("memory {free} GB free")),
        (None, Some(low)) => p.push(format!("memory lowest {low} GB free")),
        (None, None) => {}
    }
    if let Some(m) = f.step_peak_gb {
        p.push(format!("the step used up to {m} GB"));
    }
    if let Some(d) = f.disk_free_gb {
        p.push(format!("drive {d} GB free"));
    }
    if p.is_empty() { String::new() } else { format!(" [{}]", p.join(", ")) }
}

fn os_words(o: swrc_profiles::gamestats::Os) -> String {
    let mut t = o.name.text().to_string();
    if o.name == swrc_profiles::gamestats::OsName::Windows {
        if let Some(b) = o.build {
            t = format!("Windows {} (build {b})", if b >= 22000 { 11 } else { 10 });
        }
    } else if let Some(m) = o.major {
        t += &match o.minor {
            Some(n) => format!(" {m}.{n}"),
            None => format!(" {m}"),
        };
    }
    if let (Some(a), Some(b)) = (o.kernel_major, o.kernel_minor) {
        t += &format!(", Linux {a}.{b}");
    }
    t
}

fn system_words(s: System) -> &'static str {
    match s {
        System::Windows => "Windows",
        System::Linux => "Linux",
        System::SteamDeck => "Steam Deck",
    }
}

/// `between_freezes`: from 0.4.4 on the lowest rate leaves freezes of a
/// second or more out (they are the freezes); before, they made it 0.
fn run_words(run: &Run, between_freezes: bool) -> String {
    let mut p = Vec::new();
    match (run.fps_median, run.normal_fps) {
        (Some(m), Some(n)) => p.push(format!("{m} fps of {n}")),
        (Some(m), None) => p.push(format!("{m} fps")),
        _ => p.push("no frame rate".into()),
    }
    if let Some(l) = run.fps_p10 {
        p.push(format!("slowest tenth {l}"));
    }
    if let Some(l) = run.fps_lowest {
        p.push(if between_freezes { format!("lowest {l} between freezes") } else { format!("lowest {l}") });
    }
    if let Some(b) = run.below_90_percent {
        p.push(format!("too slow {b}% of the time"));
    }
    match run.freezes {
        0 => p.push("no freezes".into()),
        n => p.push(format!("{} (longest {:.1} s)", plural(n as usize, "freeze", "freezes"), run.longest_freeze_ms as f32 / 1000.0)),
    }
    p.push(format!("{} made", plural(run.shaders_made as usize, "shader", "shaders")));
    if let Some(m) = run.gpu_memory_mb {
        p.push(format!("{m} MB graphics memory"));
    }
    if let Some(s) = run.first_picture_s {
        p.push(format!("first picture after {s} s"));
    }
    p.join(", ")
}

/// How long, as the sender's version meant it: from 0.4.6 0 is under a
/// minute and 1 one to two; 0.4.5 sent everything under two as 0; before,
/// only two minutes or more (or a crash), floored, then to the nearest 5.
fn minutes_words(m: u32, homeport: Version) -> String {
    match m {
        0 if homeport >= Version(0, 4, 6) => "under 1 min".into(),
        1 => "1–2 min".into(),
        0 if homeport >= Version(0, 4, 5) => "under 2 min".into(),
        0 => "under 3 min".into(),
        m => format!("{m} min"),
    }
}

fn session_words(s: &Session, new_crash: bool, homeport: Version) -> Vec<String> {
    let between_freezes = homeport >= Version(0, 4, 4);
    // From 0.4.6 the game notes its first picture at once: without one it
    // stopped while loading (before, it could just not have noted it yet).
    let no_picture = homeport >= Version(0, 4, 6) && s.run.first_picture_s.is_none();
    // A short session that didn't end as the player closed it is what
    // matters most: marked.
    let short = s.minutes < 2 && s.end != End::Closed;
    let mut p = Vec::new();
    let mut how: Vec<String> = Vec::new();
    if let Some(g) = s.run.gpu {
        how.push(match s.run.driver {
            Some(d) => format!("{g} (driver {d})"),
            None => g.to_string(),
        });
    }
    if let Some(m) = s.run.mode {
        how.push(m.text().into());
    }
    if let Some(sc) = s.run.scale_percent {
        how.push(format!("scale {sc}%"));
    }
    if !how.is_empty() {
        p.push(how.join(", "));
    }
    p.push(format!("{}{}", minutes_words(s.minutes, homeport), if s.mods { ", mods on" } else { "" }));
    if no_picture {
        p.push("stopped before the first frame".into());
    } else {
        p.push(run_words(&s.run, between_freezes));
    }
    let end = match (s.end, s.crash) {
        (_, Some(c)) => format!("crashed: {}{}", crash_words(c), if new_crash { " (**new kind of crash**)" } else { "" }),
        (End::Crashed, None) => "crashed".into(),
        (End::Closed, None) => "closed".into(),
        (End::Killed, None) => "stopped from outside".into(),
    };
    p.push(if short { format!("⚠ **{}**", end.replace("**", "")) } else { end });
    p
}

/// One report as one line of a message.
pub fn report_line(r: &Report, new_crash: bool) -> String {
    let mut p = vec![
        format!("**{} {}**", r.game.name(), r.game.update()),
        format!("Homeport {}", r.homeport),
        system_words(r.system).to_owned(),
        format!("{}, {} GB", r.cpu, r.memory_gb),
    ];
    if let Some(o) = r.os {
        p.push(os_words(o));
    }
    if let Some(s) = &r.session {
        p.extend(session_words(s, new_crash, r.homeport));
    }
    if let Some(pr) = &r.prepare {
        let how = match pr.failed {
            Some(f) => {
                let sizes = match (f.need_gb, f.free_gb) {
                    (Some(n), Some(free)) => format!(" (needs {n} GB, {free} free)"),
                    _ => String::new(),
                };
                // "failed at version check: wrong update", "failed at
                // recompile: out of memory (sigkill)".
                let code = f.code.map(|c| format!(" ({})", c.text())).unwrap_or_default();
                format!("failed at {}: {}{code}{sizes}{}", f.step.text(), f.error.text(), failure_details(&f))
            }
            None if pr.ok => "done".into(),
            None => "not finished".into(),
        };
        p.push(format!("Prepare, {} min, {how}", pr.minutes));
    }
    let mut line = p.join(" · ");
    // For us: what the player was told, and the likely fix (from the fixed
    // words only), after each failure and each new kind of crash.
    let hint = match (&r.prepare, &r.session) {
        (Some(pr), _) if pr.failed.is_some_and(|f| f.error != swrc_profiles::gamestats::PrepareError::Cancelled) => {
            pr.failed.map(|f| swrc_profiles::hints::failure(f.step, f.error, f.code))
        }
        (_, Some(s)) if new_crash => s.crash.map(|c| swrc_profiles::hints::crash(c.kind)),
        _ => None,
    };
    if let Some(h) = hint {
        line += &format!("  ↳ told: {} · fix: {}", h.told, h.fix);
    }
    // Never past a message, whatever the lists grow to.
    if line.chars().count() > MAX_MESSAGE { line.chars().take(MAX_MESSAGE - 1).collect::<String>() + "…" } else { line }
}

fn plural(n: usize, one: &str, more: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { more })
}

/// One day's total, one line.
pub fn summary(day: i64, reports: &[Report], dropped: u32) -> String {
    const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    let (y, m, d) = date(day);
    let sessions: Vec<&Session> = reports.iter().filter_map(|r| r.session.as_ref()).collect();
    let crashed = sessions.iter().filter(|s| s.crash.is_some() || s.end == End::Crashed).count();
    let failed = reports.iter().filter(|r| r.prepare.is_some_and(|p| p.failed.is_some())).count();
    let mut t = format!(
        "**Day total, {d} {} {y} (UTC)**: {}, {}, {} ({failed} failed)",
        MONTHS[(m as usize - 1).min(11)],
        plural(sessions.len(), "session", "sessions"),
        plural(crashed, "crash", "crashes"),
        plural(reports.len() - sessions.len(), "Prepare", "Prepares"),
    );
    if dropped > 0 {
        t += &format!(". {dropped} reports weren't posted (too many at once); they are in the server's file.");
    }
    t
}

/// The webhook's address in a file's text: Discord's own, or a test's on
/// this computer. Anything else isn't posted to.
fn webhook(text: &str) -> Option<&str> {
    let url = text.trim();
    let plain = url.bytes().all(|b| b.is_ascii_alphanumeric() || b":/._-".contains(&b));
    let known = ["https://discord.com/api/webhooks/", "https://discordapp.com/api/webhooks/", "http://127.0.0.1:"].iter().any(|p| url.starts_with(p));
    (plain && known).then_some(url)
}

/// Runs curl with `config` on its standard input (the address goes in
/// there: arguments can be read by other programs). The answer's body and
/// status.
fn curl(config: &str) -> Result<(String, String), String> {
    let mut c = Command::new("curl");
    c.args(["-q", "-s", "-w", "\n%{http_code}", "--proto", "=http,https", "--connect-timeout", "10", "--max-time", "30", "--config", "-"]);
    let mut child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|_| "no curl here")?;
    if let Some(mut i) = child.stdin.take() {
        let _ = i.write_all(config.as_bytes());
    }
    let out = child.wait_with_output().map_err(|_| "curl stopped")?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let (body, code) = text.rsplit_once('\n').unwrap_or(("", &text));
    let code = code.trim();
    if code.len() == 3 && code.bytes().all(|b| b.is_ascii_digit()) && code != "000" {
        Ok((body.to_owned(), code.to_owned()))
    } else {
        Err(format!("curl error {}", out.status.code().unwrap_or(-1)))
    }
}

/// Posts one message; Discord's id for it, to delete it later.
fn send(url: &str, text: &str) -> Result<Option<u64>, String> {
    // allowed_mentions: nothing in a message can call people.
    let body = serde_json::json!({ "content": text, "allowed_mentions": { "parse": [] } }).to_string();
    let quoted = body.replace('\\', "\\\\").replace('"', "\\\"");
    let config = format!("url = \"{url}?wait=true\"\nheader = \"Content-Type: application/json\"\ndata-raw = \"{quoted}\"\n");
    match curl(&config)? {
        (body, code) if code == "200" || code == "204" => Ok(message_id(&body)),
        (_, code) => Err(format!("Discord answered {code}")),
    }
}

/// Posts a report's line with a log beside it as a text file; Discord's id
/// for the message. The file is written in `dir` for curl and removed.
fn send_file(url: &str, text: &str, log: &str, dir: &Path) -> Result<Option<u64>, String> {
    let payload = serde_json::json!({ "content": text, "allowed_mentions": { "parse": [] } }).to_string();
    let file = dir.join(".log-upload.txt");
    std::fs::write(&file, log).map_err(|_| "can't write the log for curl".to_string())?;
    let quote = |t: &str| t.replace('\\', "\\\\").replace('"', "\\\"");
    // form-string: taken as it is (no @file or <file of the sender's words).
    let config = format!(
        "url = \"{url}?wait=true\"\nform-string = \"payload_json={}\"\nform = \"files[0]=@{};filename=homeport-log.txt;type=text/plain\"\n",
        quote(&payload),
        quote(&file.to_string_lossy())
    );
    let answer = curl(&config);
    let _ = std::fs::remove_file(&file);
    match answer? {
        (body, code) if code == "200" || code == "204" => Ok(message_id(&body)),
        (_, code) => Err(format!("Discord answered {code} to a log")),
    }
}

/// The message's own id in Discord's answer.
fn message_id(body: &str) -> Option<u64> {
    let v: serde_json::Value = serde_json::from_str(body).ok()?;
    v.get("id")?.as_str()?.parse().ok()
}

/// Deletes one message this webhook posted (gone already counts as done).
fn delete(url: &str, id: u64) -> Result<(), String> {
    let config = format!("url = \"{url}/messages/{id}\"\nrequest = \"DELETE\"\n");
    match curl(&config)? {
        (_, code) if code == "204" || code == "404" => Ok(()),
        (_, code) => Err(format!("Discord answered {code} to a delete")),
    }
}

/// For tests and looking into something: a day's raw file.
pub fn day_file(dir: &Path, day: i64) -> PathBuf {
    dir.join(file_name(day))
}

#[cfg(test)]
mod tests {
    use super::*;
    use swrc_profiles::gamestats::{Code, Cpu, CrashKind, Failure, Gpu, Prepare, PrepareError, Step};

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

    fn prepare_failed() -> Report {
        let mut p = report(System::Linux, None);
        p.session = None;
        p.prepare = Some(Prepare { minutes: 20, ok: false, failed: Some(Failure::new(Step::Build, PrepareError::Disk)) });
        p
    }

    #[test]
    fn dates() {
        assert_eq!(date(0), (1970, 1, 1));
        assert_eq!(date(11_016), (2000, 2, 29));
        assert_eq!(date(20_810), (2026, 12, 23));
        assert_eq!(file_name(20_810), "2026-12-23.jsonl");
    }

    #[test]
    fn each_report_is_one_line_with_how_it_ran_and_ended() {
        let d = dir("each");
        let s = open(&d, DAY);
        assert_eq!(s.take(report(System::SteamDeck, Some(0x8001234)).to_json().as_bytes(), DAY), 200);
        assert_eq!(s.take(report(System::SteamDeck, Some(0x8001234)).to_json().as_bytes(), DAY), 200);
        let mut w = report(System::Windows, None);
        w.session.as_mut().unwrap().run.gpu = Some(Gpu::OtherAmd);
        s.take(w.to_json().as_bytes(), DAY);
        let w = s.tick(DAY);
        assert_eq!(w.len(), 3, "{w:?}");
        let first = &w[0].1;
        assert!(first.starts_with("**Pokémon Shield 1.3.2** · Homeport 0.4.3 · Steam Deck · AMD Ryzen 7 5000, 32 GB · "), "{first}");
        assert!(first.contains(" min") && first.contains("30 fps of 30") && first.contains("made"), "{first}");
        assert!(first.contains("crashed: bad memory access in the game at 8001234 (**new kind of crash**)  ↳ told: the game crashed"), "{first}");
        // The same kind again: not new (also after a restart).
        assert!(w[1].1.ends_with("at 8001234"), "{}", w[1].1);
        assert!(w[2].1.contains("Windows") && w[2].1.contains("other AMD") && w[2].1.ends_with("closed"), "{}", w[2].1);
        drop(s);
        let s = open(&d, DAY);
        s.take(report(System::SteamDeck, Some(0x8001234)).to_json().as_bytes(), DAY);
        assert!(!s.tick(DAY).last().unwrap().1.contains("new kind"));
        let _ = std::fs::remove_dir_all(d);
    }

    /// Short sessions as each version meant them; one that crashed or was
    /// stopped is marked, one without a first picture says so.
    #[test]
    fn short_sessions_say_how_short_and_how_they_ended() {
        let line = |v: Version, minutes: u32, end: End, picture: Option<u32>| {
            let mut r = report(System::Windows, None);
            r.homeport = v;
            let s = r.session.as_mut().unwrap();
            (s.minutes, s.end, s.crash, s.run.first_picture_s) = (minutes, end, None, picture);
            let r = Report::parse(r.to_json().as_bytes()).expect("taken");
            report_line(&r, false)
        };
        let new = Version(0, 4, 6);
        let t = line(new, 0, End::Killed, None);
        assert!(t.contains("under 1 min · stopped before the first frame · ⚠ **stopped from outside**"), "{t}");
        let t = line(new, 1, End::Crashed, Some(4));
        assert!(t.contains("1–2 min · ") && t.contains("first picture after 4 s") && t.ends_with("⚠ **crashed**"), "{t}");
        let t = line(new, 1, End::Closed, Some(4));
        assert!(t.ends_with("closed") && !t.contains('⚠'), "{t}");
        assert!(line(Version(0, 4, 5), 0, End::Closed, None).contains("under 2 min · 30 fps"), "0.4.5: no word on the picture");
        assert!(line(Version(0, 4, 4), 0, End::Closed, Some(1)).contains("under 3 min"));
        assert!(line(new, 45, End::Killed, Some(9)).ends_with(" stopped from outside") && !line(new, 45, End::Killed, Some(9)).contains('⚠'));
        // Before 0.4.6 a 1 was never sent: refused as before by old servers,
        // taken here.
        let mut r = report(System::Windows, None);
        r.session.as_mut().unwrap().minutes = 2;
        assert!(Report::parse(serde_json::to_string(&r).unwrap().as_bytes()).is_err(), "2 is no bucket");
    }

    #[test]
    fn a_prepare_report_says_how_it_went() {
        let t = report_line(&prepare_failed(), false);
        assert!(t.contains("Linux") && t.contains("Prepare, 20 min, failed at build: disk full  ↳ told: drive filled up mid-step · fix: player: free space"), "{t}");
    }

    #[test]
    fn many_at_once_share_messages_and_none_is_dropped() {
        let line = |n: usize| (DAY, format!("{n:0>150}"));
        let few: Vec<_> = (0..5).map(line).collect();
        assert_eq!(lines_in_next(&few, 20), 1);
        let many: Vec<_> = (0..100).map(line).collect();
        // 100 waiting, 20 messages left this minute: as many as fit.
        let n = lines_in_next(&many, 20);
        assert_eq!(n, MAX_MESSAGE / 151);
        let joined: Vec<&str> = many[..n].iter().map(|l| l.1.as_str()).collect();
        assert!(joined.join("\n").chars().count() <= MAX_MESSAGE);
        // Packed until what is left fits the minute, then one each.
        let (mut at, mut budget, mut messages) = (0, 20, 0);
        while at < many.len() && budget > 0 {
            at += lines_in_next(&many[at..], budget);
            budget -= 1;
            messages += 1;
        }
        assert_eq!(at, many.len(), "all 100 posted in {messages} messages");
        // A full queue drops a line, counts it and says so in the day total.
        let d = dir("full");
        let s = open(&d, DAY);
        lock(&s.inner).state.waiting = vec![(DAY, "x".into()); MAX_WAITING];
        s.take(report(System::Windows, None).to_json().as_bytes(), DAY);
        assert_eq!(lock(&s.inner).state.dropped, 1);
        lock(&s.inner).state.waiting.clear();
        let w = s.tick(DAY + 1);
        assert!(w[0].1.contains("1 reports weren't posted"), "{w:?}");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn the_day_total_is_one_line_and_the_raw_file_says_no_order_or_time() {
        let d = dir("day");
        let s = open(&d, DAY);
        for n in 0..6 {
            s.take(report(System::SteamDeck, (n == 0).then_some(0x10)).to_json().as_bytes(), DAY);
        }
        s.take(prepare_failed().to_json().as_bytes(), DAY);
        let w = s.tick(DAY);
        s.posted(&w, None);
        let raw = std::fs::read_to_string(day_file(&d, DAY)).unwrap();
        let lines: Vec<&str> = raw.lines().collect();
        assert_eq!(lines.len(), 7);
        assert!(lines.is_sorted());
        // The next day (also when the server was off at midnight).
        drop(s);
        let s = open(&d, DAY + 2);
        let w = s.tick(DAY + 2);
        assert_eq!(w.len(), 1, "{w:?}");
        assert_eq!(w[0].1, "**Day total, 4 October 2024 (UTC)**: 6 sessions, 1 crash, 1 Prepare (1 failed)");
        // Summed up once.
        drop(s);
        assert_eq!(open(&d, DAY + 2).tick(DAY + 2).len(), 1);
        // The raw file goes after 30 days, not before.
        open(&d, DAY + 30).tick(DAY + 30);
        assert!(day_file(&d, DAY).exists());
        open(&d, DAY + 31).tick(DAY + 31);
        assert!(!day_file(&d, DAY).exists());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn posted_messages_are_deleted_after_30_days() {
        let d = dir("posted");
        let s = open(&d, DAY);
        s.take(report(System::Windows, None).to_json().as_bytes(), DAY);
        let w = s.tick(DAY);
        s.posted(&w, Some(1234));
        assert!(s.tick(DAY).is_empty());
        assert!(s.expired(DAY + 29).is_empty());
        assert_eq!(s.expired(DAY + 30), vec![1234]);
        drop(s);
        let s = open(&d, DAY + 30);
        assert_eq!(s.expired(DAY + 30), vec![1234], "kept across a restart");
        s.deleted(1234);
        assert!(s.expired(DAY + 40).is_empty());
        assert_eq!(message_id(r#"{"type":0,"channel_id":"5","author":{"id":"7"},"id":"1585729591786340423"}"#), Some(1585729591786340423));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn every_game_fits_one_short_line() {
        for t in swrc_profiles::support::TESTED {
            let mut r = report(System::Windows, Some(0xffff_ffff_ffff));
            r.game = Game::of(t.title_id, t.allowed()[0].0);
            r.session.as_mut().unwrap().run.gpu = Some(Gpu::OtherNvidia);
            let l = report_line(&r, true);
            assert!(l.chars().count() < 600 && !l.contains('\n'), "{l}");
        }
    }

    /// "Send the log": taken from a player (scrubbed again), limited per
    /// address, posted as a file beside the report's line to a stand-in
    /// for Discord on this computer.
    #[test]
    #[cfg_attr(windows, ignore = "opens a port (Windows asks about the firewall): run it in WSL")]
    fn a_sent_log_is_scrubbed_again_limited_and_posted_as_a_file() {
        use std::io::{Read, Write as _};
        let d = dir("logs");
        let discord = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let hook = d.join("webhook");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(&hook, format!("http://127.0.0.1:{}/api/webhooks/1/x\n", discord.local_addr().unwrap().port())).unwrap();
        let s = Stats::open(Config { dir: d.join("stats"), webhook: Some(hook) }, DAY).unwrap();
        let mut r = report(System::Linux, None);
        r.session = None;
        r.prepare = Some(Prepare { minutes: 4, ok: false, failed: Some(Failure::new(Step::Recompile, PrepareError::Memory)) });
        let up = |log: &str| serde_json::to_vec(&swrc_profiles::gamestats::LogUpload { report: r, log: log.into() }).unwrap();
        let ip: IpAddr = "192.0.2.7".parse().unwrap();
        assert_eq!(s.take_log(ip, b"{}", DAY), 400);
        assert_eq!(s.take_log(ip, &up("opening /home/zebedee/Games/Smash.nsp failed at 10.20.30.40"), DAY), 200);
        assert_eq!(s.take_log(ip, &up("second"), DAY), 200);
        assert_eq!(s.take_log(ip, &up("third"), DAY), 429, "three an hour, the refused one counted");
        assert_eq!(s.take_log("192.0.2.8".parse().unwrap(), &up("other address"), DAY), 200);
        let got = std::thread::spawn(move || {
            let (mut c, _) = discord.accept().unwrap();
            c.set_read_timeout(Some(Duration::from_millis(800))).unwrap();
            let (mut all, mut b) = (Vec::new(), [0u8; 8192]);
            while let Ok(n) = c.read(&mut b) {
                if n == 0 {
                    break;
                }
                all.extend_from_slice(&b[..n]);
            }
            let _ = c.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 12\r\nConnection: close\r\n\r\n{\"id\":\"77\"}");
            String::from_utf8_lossy(&all).into_owned()
        });
        assert_eq!(s.post_log(), Ok(true));
        let sent = got.join().unwrap();
        assert!(sent.contains("homeport-log.txt") && sent.contains("payload_json"), "{sent}");
        assert!(sent.contains("opening <path> failed at <ip>") && !sent.contains("zebedee") && !sent.contains("10.20.30.40"), "{sent}");
        assert!(sent.contains("📎 log · **Pokémon Shield 1.3.2**") && sent.contains("failed at recompile: out of memory"), "{sent}");
        assert!(!d.join("stats").join(".log-upload.txt").exists());
        assert!(lock(&s.inner).state.posted.iter().any(|p| p.1 == 77));
        let _ = std::fs::remove_dir_all(d);
    }

    /// 0.4.6's reasons: the version check with the version found, a code
    /// from the fixed list; an unknown word or code is refused.
    #[test]
    fn exact_reasons_read_as_words() {
        let d = dir("reasons");
        let s = open(&d, DAY);
        let mut r = report(System::SteamDeck, None);
        r.homeport = Version(0, 4, 5);
        r.session = None;
        r.game = Game::of(0x01004a4010fea000, 0);
        r.prepare = Some(Prepare { minutes: 0, ok: false, failed: Some(Failure::new(Step::Version, PrepareError::MissingUpdate)) });
        assert_eq!(s.take(r.to_json().as_bytes(), DAY), 200);
        r.game = Game::OTHER;
        r.prepare = Some(Prepare { minutes: 4, ok: false, failed: Some(Failure { code: Some(Code::Sigkill), ..Failure::new(Step::Recompile, PrepareError::Memory) }) });
        assert_eq!(s.take(r.to_json().as_bytes(), DAY), 200);
        for bad in [r.to_json().replace("sigkill", "sigzebedee"), r.to_json().replace("out of memory", "out of zebedee")] {
            assert_eq!(s.take(bad.as_bytes(), DAY), 400, "{bad}");
        }
        let w: Vec<String> = s.tick(DAY).into_iter().map(|l| l.1).collect();
        assert_eq!(w.len(), 2, "{w:?}");
        assert!(w[0].starts_with("**Bayonetta 3 1.0.0 (no update)** · Homeport 0.4.5 · Steam Deck"), "{}", w[0]);
        assert!(w[0].contains("Prepare, 0 min, failed at version check: missing update  ↳ told: needs update X, has none"), "{}", w[0]);
        assert!(w[1].contains("Prepare, 4 min, failed at recompile: out of memory (sigkill)  ↳ told: out of memory (killed)"), "{}", w[1]);
        let _ = std::fs::remove_dir_all(d);
    }

    /// 0.4.4 names a game Homeport doesn't support by its title ID and
    /// version; 0.4.3's reports are taken as before.
    #[test]
    fn an_unsupported_game_is_named_by_its_title_id_and_version() {
        let d = dir("unsupported");
        let s = open(&d, DAY);
        let mut r = report(System::Windows, None);
        r.homeport = Version(0, 4, 4);
        r.session = None;
        r.prepare = Some(Prepare { minutes: 0, ok: false, failed: Some(Failure::new(Step::Other, PrepareError::NotSupported)) });
        r.game = Game::of(0x0100_dead_beef_0000, 65536);
        assert_eq!(s.take(r.to_json().as_bytes(), DAY), 200);
        r.game = Game::of(0x01008db008c2c000, 77);
        assert_eq!(s.take(r.to_json().as_bytes(), DAY), 200);
        let old = r#"{"v":1,"homeport":"0.4.3","system":"windows","cpu":"other","memory_gb":16,"game":{"id":"other","update":"other"},"prepare":{"minutes":0,"ok":false,"failed":{"step":"other","error":"not supported"}}}"#;
        assert_eq!(s.take(old.as_bytes(), DAY), 200);
        let old = r#"{"v":1,"homeport":"0.4.3","system":"steam deck","cpu":"steam deck","memory_gb":16,"game":{"id":"01008db008c2c000","update":"1.3.2"},"session":{"minutes":45,"mods":false,"run":{"freezes":0,"longest_freeze_ms":0,"shaders_made":0},"end":"closed"}}"#;
        assert_eq!(s.take(old.as_bytes(), DAY), 200);
        for bad in ["0100DEADBEEF0000", "0100deadbeef000", "@everyone", "0000000000000000"] {
            let body = r.to_json().replace("01008db008c2c000", bad);
            assert_eq!(s.take(body.as_bytes(), DAY), 400, "{body}");
        }
        assert_eq!(s.take(r.to_json().replace("\"version\":77", "\"version\":\"77 zebedee\"").as_bytes(), DAY), 400);
        let w: Vec<String> = s.tick(DAY).into_iter().map(|l| l.1).collect();
        assert_eq!(w.len(), 4, "{w:?}");
        assert!(w[0].starts_with("**Unsupported game 0100deadbeef0000 v65536** · Homeport 0.4.4 · Windows ·"), "{}", w[0]);
        assert!(w[0].contains("failed at other: not supported  ↳ told: game not supported"), "{}", w[0]);
        assert!(w[1].starts_with("**Pokémon Shield unsupported v77** · Homeport 0.4.4"), "{}", w[1]);
        assert!(w[2].starts_with("**Other game other** · Homeport 0.4.3"), "{}", w[2]);
        assert!(w[3].starts_with("**Pokémon Shield 1.3.2** · Homeport 0.4.3 · Steam Deck"), "{}", w[3]);
        // The crash kinds seen (with their games) are read back after a restart.
        let mut c = report(System::Windows, Some(0x10));
        c.game = Game::of(0x0100_dead_beef_0000, 65536);
        assert_eq!(s.take(c.to_json().as_bytes(), DAY), 200);
        s.tick(DAY);
        drop(s);
        let s = open(&d, DAY);
        assert!(lock(&s.inner).state.seen.iter().any(|(_, g, _)| *g == c.game));
        let _ = std::fs::remove_dir_all(d);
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
