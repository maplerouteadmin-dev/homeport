//! Time zone rules: the tzcode `struct state` games pass back to
//! ITimeZoneService (TimeZoneRule, 0x4000 bytes), parsed from TZif files
//! (the firmware's time zone archive, or the host's zoneinfo) or POSIX TZ
//! strings, and the host's own zone (Windows or Linux).

use super::{civil_from_days, days_from_civil};
use std::path::Path;

/// sizeof(TimeZoneRule).
pub const RULE_SIZE: usize = 0x4000;
const MAX_TIMES: usize = 1000;
const MAX_TYPES: usize = 128;
const MAX_CHARS: usize = 512;
// Field offsets of TimeZoneRule (Ryujinx's TimeZoneRule, switchbrew).
const ATS: usize = 0x10;
const TYPES: usize = ATS + 8 * MAX_TIMES;
const TTIS: usize = TYPES + MAX_TIMES;
const CHARS: usize = TTIS + 0x10 * MAX_TYPES;
const DEFAULT_TYPE: usize = CHARS + MAX_CHARS;
/// Transitions from a POSIX TZ string are spelled out up to this year.
const LAST_YEAR: i64 = 2200;

/// ttinfo: one kind of local time.
#[derive(Clone, Debug, PartialEq)]
pub struct TypeInfo {
    /// Seconds east of UTC.
    pub gmtoff: i32,
    pub isdst: bool,
    /// Index of the abbreviation in `chars`.
    pub abbr: usize,
    pub isstd: bool,
    pub isut: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    /// Transition times (UTC), ascending, and the type in effect from each.
    pub ats: Vec<i64>,
    pub types: Vec<u8>,
    pub ttis: Vec<TypeInfo>,
    /// NUL-separated abbreviations.
    pub chars: Vec<u8>,
    /// The type before the first transition.
    pub default_type: usize,
}

impl Rule {
    pub fn utc() -> Rule {
        Rule::fixed(0, "UTC")
    }

    pub fn fixed(gmtoff: i32, abbr: &str) -> Rule {
        let mut r = Rule {
            ats: Vec::new(),
            types: Vec::new(),
            ttis: Vec::new(),
            chars: Vec::new(),
            default_type: 0,
        };
        r.add_type(gmtoff, false, abbr.as_bytes());
        r
    }

    /// Parses a TZif file (versions 1-4): the 64-bit data when present, and
    /// the footer's POSIX TZ string for the times after the last transition.
    pub fn from_tzif(d: &[u8]) -> Option<Rule> {
        if d.len() < 44 || &d[..4] != b"TZif" {
            return None;
        }
        let counts = |off: usize| -> Option<[usize; 6]> {
            let mut c = [0usize; 6];
            for (i, v) in c.iter_mut().enumerate() {
                *v = u32::from_be_bytes(d.get(off + 20 + 4 * i..off + 24 + 4 * i)?.try_into().ok()?) as usize;
            }
            Some(c)
        };
        let size = |c: &[usize; 6], t: usize| {
            let [isut, isstd, leap, time, ty, chars] = *c;
            44 + time * t + time + ty * 6 + chars + leap * (t + 4) + isstd + isut
        };
        let mut c = counts(0)?;
        let (mut off, mut t) = (0, 4);
        if d[4] >= b'2' && d.len() >= size(&c, 4) + 44 && &d[size(&c, 4)..size(&c, 4) + 4] == b"TZif" {
            off = size(&c, 4);
            t = 8;
            c = counts(off)?;
        } else if d[4] >= b'2' && d.len() >= size(&c, 8) {
            // The firmware's files: one block, already 64-bit, then the footer.
            t = 8;
        }
        let [isut, isstd, leap, time, ty, chars] = c;
        if ty == 0 || ty > MAX_TYPES || time > MAX_TIMES || chars >= MAX_CHARS || d.len() < off + size(&c, t) {
            return None;
        }
        let mut p = off + 44;
        let mut r = Rule {
            ats: Vec::with_capacity(time),
            types: Vec::new(),
            ttis: Vec::new(),
            chars: Vec::new(),
            default_type: 0,
        };
        for i in 0..time {
            let b = &d[p + i * t..p + (i + 1) * t];
            r.ats.push(if t == 8 {
                i64::from_be_bytes(b.try_into().ok()?)
            } else {
                i32::from_be_bytes(b.try_into().ok()?) as i64
            });
        }
        p += time * t;
        r.types = d[p..p + time].to_vec();
        p += time;
        for i in 0..ty {
            let b = &d[p + 6 * i..p + 6 * i + 6];
            r.ttis.push(TypeInfo {
                gmtoff: i32::from_be_bytes(b[..4].try_into().ok()?),
                isdst: b[4] != 0,
                abbr: b[5] as usize,
                isstd: false,
                isut: false,
            });
        }
        p += 6 * ty;
        r.chars = d[p..p + chars].to_vec();
        p += chars + leap * (t + 4);
        for (i, tt) in r.ttis.iter_mut().enumerate() {
            tt.isstd = i < isstd && d[p + i] != 0;
            tt.isut = i < isut && d[p + isstd + i] != 0;
        }
        p += isstd + isut;
        if r.types.iter().any(|&x| x as usize >= ty) || r.ttis.iter().any(|x| x.abbr >= chars.max(1)) {
            return None;
        }
        if r.chars.last() != Some(&0) {
            r.chars.push(0);
        }
        if t == 8 && d.get(p) == Some(&b'\n') {
            let rest = &d[p + 1..];
            if let Some(end) = rest.iter().position(|&b| b == b'\n') {
                let footer = String::from_utf8_lossy(&rest[..end]).into_owned();
                if !footer.is_empty() {
                    r.extend_posix(&footer);
                }
            }
        }
        Some(r)
    }

    /// A rule from a POSIX TZ string alone, e.g. `EST5EDT,M3.2.0,M11.1.0`.
    pub fn from_posix(s: &str) -> Option<Rule> {
        let p = Posix::parse(s)?;
        let mut r = Rule::fixed(p.std_off, &p.std_name);
        r.extend_posix(s);
        Some(r)
    }

    /// Finds or adds a type; None when the rule is full.
    fn add_type(&mut self, gmtoff: i32, isdst: bool, abbr: &[u8]) -> Option<u8> {
        if let Some(i) = self.ttis.iter().position(|t| t.gmtoff == gmtoff && t.isdst == isdst && self.abbr_of(t) == abbr) {
            return Some(i as u8);
        }
        if self.ttis.len() >= MAX_TYPES {
            return None;
        }
        let at = match self.chars.windows(abbr.len() + 1).position(|w| &w[..abbr.len()] == abbr && w[abbr.len()] == 0) {
            Some(i) if i == 0 || self.chars[i - 1] == 0 => i,
            _ => {
                if self.chars.len() + abbr.len() + 1 > MAX_CHARS {
                    return None;
                }
                let i = self.chars.len();
                self.chars.extend_from_slice(abbr);
                self.chars.push(0);
                i
            }
        };
        self.ttis.push(TypeInfo {
            gmtoff,
            isdst,
            abbr: at,
            isstd: false,
            isut: false,
        });
        Some((self.ttis.len() - 1) as u8)
    }

    /// Appends the transitions a POSIX TZ string gives after the last one,
    /// up to LAST_YEAR (as tzcode does with a TZif footer).
    fn extend_posix(&mut self, s: &str) {
        let Some(p) = Posix::parse(s) else { return };
        let Some(std) = self.add_type(p.std_off, false, p.std_name.as_bytes()) else {
            return;
        };
        // Without daylight saving the last transition's type stays.
        let Some(dst) = &p.dst else { return };
        let Some(dsti) = self.add_type(dst.off, true, dst.name.as_bytes()) else {
            return;
        };
        let last = self.ats.last().copied();
        let first_year = last.map(|t| civil_from_days(t.div_euclid(86_400)).0).unwrap_or(1970);
        for y in first_year..=LAST_YEAR {
            let start = dst.start.day(y) * 86_400 + dst.start_time as i64 - p.std_off as i64;
            let end = dst.end.day(y) * 86_400 + dst.end_time as i64 - dst.off as i64;
            let mut pair = [(start, dsti), (end, std)];
            pair.sort_by_key(|x| x.0);
            for (t, ty) in pair {
                if last.is_none_or(|l| t > l) && self.ats.last().is_none_or(|&l| t > l) {
                    if self.ats.len() >= MAX_TIMES {
                        return;
                    }
                    self.ats.push(t);
                    self.types.push(ty);
                }
            }
        }
    }

    pub fn abbr_of(&self, t: &TypeInfo) -> &[u8] {
        let s = self.chars.get(t.abbr..).unwrap_or(&[]);
        &s[..s.iter().position(|&b| b == 0).unwrap_or(s.len())]
    }

    /// The type in effect at UTC time `t`.
    pub fn type_at(&self, t: i64) -> &TypeInfo {
        let n = self.ats.partition_point(|&a| a <= t);
        let i = if n == 0 { self.default_type } else { self.types[n - 1] as usize };
        &self.ttis[i.min(self.ttis.len() - 1)]
    }

    /// The UTC times whose local time is `local` (seconds since the epoch as
    /// if local were UTC): one, two when the clock went back, and in a gap
    /// skipped when it went forward, the time with the earlier offset.
    pub fn to_posix(&self, local: i64) -> Vec<i64> {
        let mut out: Vec<i64> = Vec::new();
        for tt in &self.ttis {
            let t = local - tt.gmtoff as i64;
            if self.type_at(t).gmtoff == tt.gmtoff && !out.contains(&t) {
                out.push(t);
            }
        }
        out.sort();
        if out.is_empty() {
            let before = self.type_at(local - self.ttis.iter().map(|t| t.gmtoff).max().unwrap_or(0) as i64 - 86_400);
            out.push(local - before.gmtoff as i64);
        }
        out.truncate(2);
        out
    }

    /// The rule as the SDK's TimeZoneRule (tzcode `struct state`).
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut b = vec![0u8; RULE_SIZE];
        let n = self.ats.len().min(MAX_TIMES);
        b[0..4].copy_from_slice(&(n as i32).to_le_bytes());
        b[4..8].copy_from_slice(&(self.ttis.len() as i32).to_le_bytes());
        b[8..12].copy_from_slice(&(self.chars.len() as i32).to_le_bytes());
        for i in 0..n {
            b[ATS + 8 * i..ATS + 8 * i + 8].copy_from_slice(&self.ats[i].to_le_bytes());
            b[TYPES + i] = self.types[i];
        }
        for (i, t) in self.ttis.iter().take(MAX_TYPES).enumerate() {
            let o = TTIS + 0x10 * i;
            b[o..o + 4].copy_from_slice(&t.gmtoff.to_le_bytes());
            b[o + 4] = t.isdst as u8;
            b[o + 8..o + 12].copy_from_slice(&(t.abbr as i32).to_le_bytes());
            b[o + 12] = t.isstd as u8;
            b[o + 13] = t.isut as u8;
        }
        let c = self.chars.len().min(MAX_CHARS);
        b[CHARS..CHARS + c].copy_from_slice(&self.chars[..c]);
        b[DEFAULT_TYPE..DEFAULT_TYPE + 4].copy_from_slice(&(self.default_type as i32).to_le_bytes());
        b
    }

    /// Reads a TimeZoneRule a game passes back; None when it is not a valid one.
    pub fn from_bytes(b: &[u8]) -> Option<Rule> {
        if b.len() < DEFAULT_TYPE + 4 {
            return None;
        }
        let i32_at = |o: usize| i32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        let (n, ty, chars, def) = (i32_at(0), i32_at(4), i32_at(8), i32_at(DEFAULT_TYPE));
        if !(0..=MAX_TIMES as i32).contains(&n) || !(1..=MAX_TYPES as i32).contains(&ty) || !(0..=MAX_CHARS as i32).contains(&chars) {
            return None;
        }
        let (n, ty, chars) = (n as usize, ty as usize, chars as usize);
        let ats = (0..n)
            .map(|i| i64::from_le_bytes(b[ATS + 8 * i..ATS + 8 * i + 8].try_into().unwrap()))
            .collect();
        let types = b[TYPES..TYPES + n].to_vec();
        if types.iter().any(|&t| t as usize >= ty) {
            return None;
        }
        let ttis = (0..ty)
            .map(|i| {
                let o = TTIS + 0x10 * i;
                TypeInfo {
                    gmtoff: i32_at(o),
                    isdst: b[o + 4] != 0,
                    abbr: i32_at(o + 8).max(0) as usize,
                    isstd: b[o + 12] != 0,
                    isut: b[o + 13] != 0,
                }
            })
            .collect();
        let default_type = if (0..ty as i32).contains(&def) { def as usize } else { 0 };
        Some(Rule {
            ats,
            types,
            ttis,
            chars: b[CHARS..CHARS + chars].to_vec(),
            default_type,
        })
    }
}

/// A day rule of a POSIX TZ string.
#[derive(Clone, Copy, Debug)]
enum Day {
    /// Jn: 1-365, February 29 never counted.
    Julian(i64),
    /// n: 0-365.
    Zero(i64),
    /// Mm.w.d: day d (0 = Sunday) of week w (5 = the last) of month m.
    Month(u32, i64, i64),
}

impl Day {
    /// Days since 1970-01-01 of this day in `year`.
    fn day(self, year: i64) -> i64 {
        let jan1 = days_from_civil(year, 1, 1);
        match self {
            Day::Zero(n) => jan1 + n,
            Day::Julian(n) => {
                let leap = days_from_civil(year, 3, 1) - days_from_civil(year, 2, 28) == 2;
                jan1 + n - 1 + i64::from(leap && n >= 60)
            }
            Day::Month(m, w, d) => {
                let first = days_from_civil(year, m, 1);
                let next = if m == 12 {
                    days_from_civil(year + 1, 1, 1)
                } else {
                    days_from_civil(year, m + 1, 1)
                };
                let dow = (first + 4).rem_euclid(7);
                let mut day = first + (d - dow).rem_euclid(7) + (w - 1) * 7;
                while day >= next {
                    day -= 7;
                }
                day
            }
        }
    }
}

struct Dst {
    name: String,
    off: i32,
    start: Day,
    start_time: i32,
    end: Day,
    end_time: i32,
}

/// A parsed POSIX TZ string (offsets here are seconds east of UTC).
struct Posix {
    std_name: String,
    std_off: i32,
    dst: Option<Dst>,
}

struct Cursor<'a>(&'a [u8]);

impl Cursor<'_> {
    fn peek(&self) -> Option<u8> {
        self.0.first().copied()
    }
    fn eat(&mut self, c: u8) -> bool {
        if self.peek() == Some(c) {
            self.0 = &self.0[1..];
            true
        } else {
            false
        }
    }
    fn name(&mut self) -> Option<String> {
        let n = if self.eat(b'<') {
            let end = self.0.iter().position(|&b| b == b'>')?;
            let n = &self.0[..end];
            self.0 = &self.0[end + 1..];
            n
        } else {
            let end = self.0.iter().position(|b| !b.is_ascii_alphabetic()).unwrap_or(self.0.len());
            let n = &self.0[..end];
            self.0 = &self.0[end..];
            n
        };
        (n.len() >= 3).then(|| String::from_utf8_lossy(n).into_owned())
    }
    fn num(&mut self) -> Option<i64> {
        let end = self.0.iter().position(|b| !b.is_ascii_digit()).unwrap_or(self.0.len());
        if end == 0 {
            return None;
        }
        let v = std::str::from_utf8(&self.0[..end]).ok()?.parse().ok()?;
        self.0 = &self.0[end..];
        Some(v)
    }
    /// [+-]hh[:mm[:ss]] in seconds.
    fn time(&mut self) -> Option<i32> {
        let neg = self.eat(b'-');
        if !neg {
            self.eat(b'+');
        }
        let h = self.num()?;
        if h > 167 {
            return None;
        }
        let mut s = h * 3600;
        if self.eat(b':') {
            s += self.num()? * 60;
            if self.eat(b':') {
                s += self.num()?;
            }
        }
        Some(if neg { -s } else { s } as i32)
    }
    fn day(&mut self) -> Option<(Day, i32)> {
        let d = if self.eat(b'M') {
            let m = self.num()?;
            self.eat(b'.').then_some(())?;
            let w = self.num()?;
            self.eat(b'.').then_some(())?;
            let d = self.num()?;
            if !(1..=12).contains(&m) || !(1..=5).contains(&w) || d > 6 {
                return None;
            }
            Day::Month(m as u32, w, d)
        } else if self.eat(b'J') {
            let n = self.num()?;
            if !(1..=365).contains(&n) {
                return None;
            }
            Day::Julian(n)
        } else {
            let n = self.num()?;
            if n > 365 {
                return None;
            }
            Day::Zero(n)
        };
        let t = if self.eat(b'/') { self.time()? } else { 7200 };
        Some((d, t))
    }
}

impl Posix {
    fn parse(s: &str) -> Option<Posix> {
        let mut c = Cursor(s.trim().as_bytes());
        let std_name = c.name()?;
        let std_off = -c.time()?;
        if c.peek().is_none() {
            return Some(Posix { std_name, std_off, dst: None });
        }
        let name = c.name()?;
        let off = match c.peek() {
            None | Some(b',') => std_off + 3600,
            _ => -c.time()?,
        };
        let ((start, start_time), (end, end_time)) = if c.eat(b',') {
            let a = c.day()?;
            c.eat(b',').then_some(())?;
            (a, c.day()?)
        } else {
            ((Day::Month(3, 2, 0), 7200), (Day::Month(11, 1, 0), 7200))
        };
        if c.peek().is_some() {
            return None;
        }
        Some(Posix {
            std_name,
            std_off,
            dst: Some(Dst {
                name,
                off,
                start,
                start_time,
                end,
                end_time,
            }),
        })
    }
}

/// The firmware's time zone archive (system data 010000000000080E, a RomFS
/// that `swrc fonts` keeps as `<fonts>/sysdata/010000000000080e.romfs`):
/// `/zoneinfo/<name>` TZif files and `/binaryList.txt`.
pub struct Archive {
    data: Vec<u8>,
}

impl Archive {
    pub fn open(path: &Path) -> Option<Archive> {
        let data = std::fs::read(path).ok()?;
        (data.len() >= 0x50).then_some(Archive { data })
    }

    fn u32_at(&self, o: usize) -> Option<u32> {
        Some(u32::from_le_bytes(self.data.get(o..o + 4)?.try_into().ok()?))
    }
    fn u64_at(&self, o: usize) -> Option<u64> {
        Some(u64::from_le_bytes(self.data.get(o..o + 8)?.try_into().ok()?))
    }

    /// A file's contents by path ("zoneinfo/Asia/Tokyo").
    pub fn file(&self, path: &str) -> Option<&[u8]> {
        let dir_meta = self.u64_at(0x18)? as usize;
        let file_meta = self.u64_at(0x38)? as usize;
        let data_off = self.u64_at(0x48)? as usize;
        let name_at = |o: usize, len_at: usize| -> Option<&[u8]> {
            let len = self.u32_at(len_at)? as usize;
            self.data.get(o..o + len)
        };
        let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
        let (file, dirs) = parts.split_last()?;
        let mut dir = 0usize;
        for part in dirs {
            let mut child = self.u32_at(dir_meta + dir + 8)?;
            loop {
                if child == u32::MAX {
                    return None;
                }
                let e = dir_meta + child as usize;
                if name_at(e + 0x18, e + 0x14)? == part.as_bytes() {
                    dir = child as usize;
                    break;
                }
                child = self.u32_at(e + 4)?;
            }
        }
        let mut f = self.u32_at(dir_meta + dir + 12)?;
        while f != u32::MAX {
            let e = file_meta + f as usize;
            if name_at(e + 0x20, e + 0x1C)? == file.as_bytes() {
                let off = data_off + self.u64_at(e + 8)? as usize;
                let size = self.u64_at(e + 0x10)? as usize;
                return self.data.get(off..off + size);
            }
            f = self.u32_at(e + 4)?;
        }
        None
    }

    /// The location names the console offers (binaryList.txt).
    pub fn names(&self) -> Vec<String> {
        let Some(list) = self.file("binaryList.txt") else { return Vec::new() };
        String::from_utf8_lossy(list)
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect()
    }

    pub fn rule(&self, name: &str) -> Option<Rule> {
        if name.contains("..") {
            return None;
        }
        Rule::from_tzif(self.file(&format!("zoneinfo/{name}"))?)
    }

    /// The tzdata version (e.g. "2018c"), when the archive names it.
    pub fn version(&self) -> Option<String> {
        let v = self.file("version.txt")?;
        let v = String::from_utf8_lossy(v).trim().to_string();
        (!v.is_empty() && v.len() < 16).then_some(v)
    }
}

/// The device's zone: its location name and rule, and the firmware's
/// archive for the other locations.
pub struct Zone {
    pub name: String,
    pub rule: Rule,
    pub archive: Option<Archive>,
    /// How the zone was chosen (logged once).
    pub note: String,
}

impl Zone {
    pub fn utc() -> Zone {
        Zone {
            name: "UTC".into(),
            rule: Rule::utc(),
            archive: None,
            note: "UTC".into(),
        }
    }

    /// The player's zone: SWRC_TIMEZONE, else the host's; rules from the
    /// firmware's archive when it has the location, else from the host.
    pub fn host(archive: Option<Archive>) -> Zone {
        let host = HostZone::detect();
        let name = host.name.clone();
        let from_archive = name.as_deref().and_then(|n| archive.as_ref()?.rule(n));
        let (rule, source) = if let Some(r) = from_archive {
            (Some(r), "firmware time zone data")
        } else if let Some(r) = host.rule {
            (Some(r), host.source)
        } else {
            (None, "")
        };
        let Some(rule) = rule else {
            let mut z = Zone::utc();
            z.archive = archive;
            z.note = match name {
                Some(n) => format!("UTC (no rule for {n}: run `swrc fonts` for the console's time zone data)"),
                None => "UTC (the host's time zone is unknown)".into(),
            };
            return z;
        };
        let name = name.unwrap_or_else(|| fixed_name(&rule));
        let note = format!("{name} (rule from {source})");
        Zone { name, rule, archive, note }
    }

    /// The rule of a location: the device's, or the archive's.
    pub fn rule_for(&self, name: &str) -> Option<Rule> {
        if name == self.name {
            return Some(self.rule.clone());
        }
        if let Some(r) = self.archive.as_ref().and_then(|a| a.rule(name)) {
            return Some(r);
        }
        matches!(name, "UTC" | "Etc/UTC" | "GMT" | "Etc/GMT" | "Universal" | "Zulu").then(Rule::utc)
    }

    pub fn names(&self) -> Vec<String> {
        let mut v = self.archive.as_ref().map(Archive::names).unwrap_or_default();
        if v.is_empty() {
            v.push(self.name.clone());
        }
        v
    }

    pub fn version(&self) -> String {
        self.archive.as_ref().and_then(Archive::version).unwrap_or_else(|| "2024a".into())
    }
}

/// "Etc/GMT-9" for a zone at UTC+9 now (tzdata's inverted sign), "UTC" when
/// it is not a whole number of hours.
fn fixed_name(rule: &Rule) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let off = rule.ttis.iter().find(|t| !t.isdst).map(|t| t.gmtoff).unwrap_or(rule.type_at(now).gmtoff);
    match off {
        0 => "UTC".into(),
        o if o % 3600 == 0 => format!("Etc/GMT{:+}", -o / 3600),
        _ => "UTC".into(),
    }
}

/// What the host says about its zone.
struct HostZone {
    /// IANA name.
    name: Option<String>,
    rule: Option<Rule>,
    source: &'static str,
}

impl HostZone {
    fn detect() -> HostZone {
        if let Ok(v) = std::env::var("SWRC_TIMEZONE") {
            let v = v.trim().to_string();
            if !v.is_empty() {
                return HostZone::named(v);
            }
        }
        Self::os()
    }

    /// A name (IANA or a POSIX TZ string) given by the player or $TZ.
    fn named(v: String) -> HostZone {
        let v = v.trim_start_matches(':').to_string();
        if Path::new(&v).is_absolute() {
            let rule = std::fs::read(&v).ok().and_then(|d| Rule::from_tzif(&d));
            return HostZone {
                name: zoneinfo_name(&v),
                rule,
                source: "the host's zoneinfo",
            };
        }
        if let Some(rule) = host_zoneinfo(&v) {
            return HostZone {
                name: Some(v),
                rule: Some(rule),
                source: "the host's zoneinfo",
            };
        }
        if !v.contains('/')
            && v.bytes().any(|b| b.is_ascii_digit())
            && let Some(rule) = Rule::from_posix(&v)
        {
            return HostZone {
                name: None,
                rule: Some(rule),
                source: "the TZ string",
            };
        }
        if matches!(v.as_str(), "UTC" | "Etc/UTC" | "GMT" | "Etc/GMT") {
            return HostZone {
                name: Some(v),
                rule: Some(Rule::utc()),
                source: "UTC",
            };
        }
        HostZone {
            name: Some(v),
            rule: None,
            source: "",
        }
    }

    #[cfg(windows)]
    fn os() -> HostZone {
        windows_zone()
    }

    #[cfg(not(windows))]
    fn os() -> HostZone {
        if let Ok(tz) = std::env::var("TZ")
            && !tz.trim().is_empty()
        {
            return HostZone::named(tz);
        }
        let link = std::fs::read_link("/etc/localtime").ok();
        let name = link.as_ref().and_then(|p| zoneinfo_name(&p.to_string_lossy())).or_else(|| {
            std::fs::read_to_string("/etc/timezone")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        });
        let rule = std::fs::read("/etc/localtime").ok().and_then(|d| Rule::from_tzif(&d));
        HostZone {
            name,
            rule,
            source: "/etc/localtime",
        }
    }
}

/// "America/New_York" from "/usr/share/zoneinfo/America/New_York".
fn zoneinfo_name(path: &str) -> Option<String> {
    let path = path.replace('\\', "/");
    let i = path.find("zoneinfo/")?;
    let n = path[i + 9..].trim_start_matches("posix/").trim_start_matches("right/");
    (!n.is_empty()).then(|| n.to_string())
}

fn host_zoneinfo(name: &str) -> Option<Rule> {
    if cfg!(windows) || name.contains("..") || name.is_empty() {
        return None;
    }
    let d = std::fs::read(Path::new("/usr/share/zoneinfo").join(name)).ok()?;
    Rule::from_tzif(&d)
}

/// The host zone on Windows: the zone's IANA name from its key name, and its
/// rule from the current offsets and daylight saving dates.
#[cfg(windows)]
fn windows_zone() -> HostZone {
    use windows_sys::Win32::System::Time::{DYNAMIC_TIME_ZONE_INFORMATION, GetDynamicTimeZoneInformation, TIME_ZONE_ID_INVALID};
    // SAFETY: plain-data out parameter.
    let mut tz: DYNAMIC_TIME_ZONE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetDynamicTimeZoneInformation(&mut tz) } == TIME_ZONE_ID_INVALID {
        return HostZone {
            name: None,
            rule: None,
            source: "",
        };
    }
    let len = tz.TimeZoneKeyName.iter().position(|&c| c == 0).unwrap_or(tz.TimeZoneKeyName.len());
    let key = String::from_utf16_lossy(&tz.TimeZoneKeyName[..len]);
    let name = windows_iana(&key).map(str::to_string);
    let posix = windows_posix(
        tz.Bias + tz.StandardBias,
        tz.Bias + tz.DaylightBias,
        (tz.DynamicDaylightTimeDisabled == 0 && tz.DaylightDate.wMonth != 0).then_some((
            [
                tz.DaylightDate.wMonth,
                tz.DaylightDate.wDay,
                tz.DaylightDate.wDayOfWeek,
                tz.DaylightDate.wHour,
                tz.DaylightDate.wMinute,
                tz.DaylightDate.wSecond,
                tz.DaylightDate.wMilliseconds,
            ],
            [
                tz.StandardDate.wMonth,
                tz.StandardDate.wDay,
                tz.StandardDate.wDayOfWeek,
                tz.StandardDate.wHour,
                tz.StandardDate.wMinute,
                tz.StandardDate.wSecond,
                tz.StandardDate.wMilliseconds,
            ],
        )),
    );
    HostZone {
        name,
        rule: Rule::from_posix(&posix),
        source: "Windows' time zone settings",
    }
}

/// A POSIX TZ string from Windows' biases (minutes west of UTC, as POSIX)
/// and daylight dates ([month, week, weekday, hour, minute, second, ms]).
#[cfg_attr(not(windows), allow(dead_code))]
fn windows_posix(std_bias: i32, dst_bias: i32, dates: Option<([u16; 7], [u16; 7])>) -> String {
    let offset = |m: i32| {
        let s = if m < 0 { "-" } else { "" };
        format!("{s}{}:{:02}", m.abs() / 60, m.abs() % 60)
    };
    let abbr = |m: i32| {
        let e = -m;
        let s = if e < 0 { '-' } else { '+' };
        format!("<{s}{:02}{:02}>", e.abs() / 60, e.abs() % 60)
    };
    let mut s = format!("{}{}", abbr(std_bias), offset(std_bias));
    if let Some((dst, std)) = dates {
        let day = |d: [u16; 7]| {
            let secs = d[3] as u32 * 3600 + d[4] as u32 * 60 + d[5] as u32 + u32::from(d[6] >= 500);
            format!("M{}.{}.{}/{}:{:02}:{:02}", d[0], d[1].clamp(1, 5), d[2], secs / 3600, secs / 60 % 60, secs % 60)
        };
        s += &format!("{}{},{},{}", abbr(dst_bias), offset(dst_bias), day(dst), day(std));
    }
    s
}

/// Windows time zone key names to IANA names (CLDR's windowsZones, the
/// common ones).
#[cfg_attr(not(windows), allow(dead_code))]
fn windows_iana(key: &str) -> Option<&'static str> {
    const MAP: &[(&str, &str)] = &[
        ("Dateline Standard Time", "Etc/GMT+12"),
        ("UTC-11", "Etc/GMT+11"),
        ("Hawaiian Standard Time", "Pacific/Honolulu"),
        ("Alaskan Standard Time", "America/Anchorage"),
        ("Aleutian Standard Time", "America/Adak"),
        ("Yukon Standard Time", "America/Whitehorse"),
        // A zone that stays on UTC-7 all year from 2026 (Windows models
        // it as UTC-8 with year-round daylight time; the console's tzdata
        // predates the change, so a fixed zone).
        ("British Columbia Standard Time", "Etc/GMT+7"),
        ("Cuba Standard Time", "America/Havana"),
        ("Paraguay Standard Time", "America/Asuncion"),
        ("Kaliningrad Standard Time", "Europe/Kaliningrad"),
        ("Arabic Standard Time", "Asia/Baghdad"),
        ("Syria Standard Time", "Asia/Damascus"),
        ("Georgian Standard Time", "Asia/Tbilisi"),
        ("Azerbaijan Standard Time", "Asia/Baku"),
        ("Caucasus Standard Time", "Asia/Yerevan"),
        ("Mauritius Standard Time", "Indian/Mauritius"),
        ("Ekaterinburg Standard Time", "Asia/Yekaterinburg"),
        ("N. Central Asia Standard Time", "Asia/Novosibirsk"),
        ("North Asia Standard Time", "Asia/Krasnoyarsk"),
        ("North Asia East Standard Time", "Asia/Irkutsk"),
        ("Ulaanbaatar Standard Time", "Asia/Ulaanbaatar"),
        ("Yakutsk Standard Time", "Asia/Yakutsk"),
        ("Vladivostok Standard Time", "Asia/Vladivostok"),
        ("Lord Howe Standard Time", "Australia/Lord_Howe"),
        ("Chatham Islands Standard Time", "Pacific/Chatham"),
        ("Samoa Standard Time", "Pacific/Apia"),
        ("Line Islands Standard Time", "Pacific/Kiritimati"),
        ("Pacific Standard Time (Mexico)", "America/Tijuana"),
        ("Pacific Standard Time", "America/Los_Angeles"),
        ("US Mountain Standard Time", "America/Phoenix"),
        ("Mountain Standard Time (Mexico)", "America/Mazatlan"),
        ("Mountain Standard Time", "America/Denver"),
        ("Central America Standard Time", "America/Guatemala"),
        ("Central Standard Time (Mexico)", "America/Mexico_City"),
        ("Central Standard Time", "America/Chicago"),
        ("Canada Central Standard Time", "America/Regina"),
        ("SA Pacific Standard Time", "America/Bogota"),
        ("Eastern Standard Time (Mexico)", "America/Cancun"),
        ("Eastern Standard Time", "America/New_York"),
        ("US Eastern Standard Time", "America/Indiana/Indianapolis"),
        ("Venezuela Standard Time", "America/Caracas"),
        ("Atlantic Standard Time", "America/Halifax"),
        ("SA Western Standard Time", "America/La_Paz"),
        ("Pacific SA Standard Time", "America/Santiago"),
        ("Newfoundland Standard Time", "America/St_Johns"),
        ("E. South America Standard Time", "America/Sao_Paulo"),
        ("Argentina Standard Time", "America/Argentina/Buenos_Aires"),
        ("SA Eastern Standard Time", "America/Cayenne"),
        ("Montevideo Standard Time", "America/Montevideo"),
        ("UTC-02", "Etc/GMT+2"),
        ("Azores Standard Time", "Atlantic/Azores"),
        ("Cape Verde Standard Time", "Atlantic/Cape_Verde"),
        ("UTC", "UTC"),
        ("GMT Standard Time", "Europe/London"),
        ("Greenwich Standard Time", "Atlantic/Reykjavik"),
        ("Morocco Standard Time", "Africa/Casablanca"),
        ("W. Europe Standard Time", "Europe/Berlin"),
        ("Central Europe Standard Time", "Europe/Budapest"),
        ("Romance Standard Time", "Europe/Paris"),
        ("Central European Standard Time", "Europe/Warsaw"),
        ("W. Central Africa Standard Time", "Africa/Lagos"),
        ("GTB Standard Time", "Europe/Bucharest"),
        ("E. Europe Standard Time", "Europe/Chisinau"),
        ("Egypt Standard Time", "Africa/Cairo"),
        ("FLE Standard Time", "Europe/Helsinki"),
        ("Israel Standard Time", "Asia/Jerusalem"),
        ("South Africa Standard Time", "Africa/Johannesburg"),
        ("Jordan Standard Time", "Asia/Amman"),
        ("Middle East Standard Time", "Asia/Beirut"),
        ("Turkey Standard Time", "Europe/Istanbul"),
        ("Arab Standard Time", "Asia/Riyadh"),
        ("Belarus Standard Time", "Europe/Minsk"),
        ("Russian Standard Time", "Europe/Moscow"),
        ("E. Africa Standard Time", "Africa/Nairobi"),
        ("Iran Standard Time", "Asia/Tehran"),
        ("Arabian Standard Time", "Asia/Dubai"),
        ("Afghanistan Standard Time", "Asia/Kabul"),
        ("Pakistan Standard Time", "Asia/Karachi"),
        ("West Asia Standard Time", "Asia/Tashkent"),
        ("India Standard Time", "Asia/Kolkata"),
        ("Sri Lanka Standard Time", "Asia/Colombo"),
        ("Nepal Standard Time", "Asia/Kathmandu"),
        ("Central Asia Standard Time", "Asia/Almaty"),
        ("Bangladesh Standard Time", "Asia/Dhaka"),
        ("Myanmar Standard Time", "Asia/Yangon"),
        ("SE Asia Standard Time", "Asia/Bangkok"),
        ("China Standard Time", "Asia/Shanghai"),
        ("Singapore Standard Time", "Asia/Singapore"),
        ("W. Australia Standard Time", "Australia/Perth"),
        ("Taipei Standard Time", "Asia/Taipei"),
        ("Tokyo Standard Time", "Asia/Tokyo"),
        ("Korea Standard Time", "Asia/Seoul"),
        ("Cen. Australia Standard Time", "Australia/Adelaide"),
        ("AUS Central Standard Time", "Australia/Darwin"),
        ("E. Australia Standard Time", "Australia/Brisbane"),
        ("AUS Eastern Standard Time", "Australia/Sydney"),
        ("West Pacific Standard Time", "Pacific/Port_Moresby"),
        ("Tasmania Standard Time", "Australia/Hobart"),
        ("New Zealand Standard Time", "Pacific/Auckland"),
        ("UTC+12", "Etc/GMT-12"),
        ("Fiji Standard Time", "Pacific/Fiji"),
        ("Tonga Standard Time", "Pacific/Tongatapu"),
    ];
    MAP.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A TZif v2 file: America/New_York's 2020-2021 transitions and its
    /// footer (built here: the firmware's files are not in the repo).
    fn new_york_tzif() -> Vec<u8> {
        let ats: [i64; 4] = [1_583_650_800, 1_604_210_400, 1_615_705_200, 1_636_264_800];
        let types = [1u8, 0, 1, 0];
        let ttis: [(i32, u8, u8); 2] = [(-18_000, 0, 0), (-14_400, 1, 4)];
        let chars = b"EST\0EDT\0";
        let header = |v: u8, time: u32| {
            let mut h = b"TZif".to_vec();
            h.push(v);
            h.extend_from_slice(&[0; 15]);
            for c in [0u32, 0, 0, time, 2, chars.len() as u32] {
                h.extend_from_slice(&c.to_be_bytes());
            }
            h
        };
        // A one-type v1 block, then the v2 block.
        let mut v1 = header(b'2', 0);
        v1[36..40].copy_from_slice(&1u32.to_be_bytes()); // typecnt 1
        v1[40..44].copy_from_slice(&4u32.to_be_bytes()); // charcnt 4
        v1.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
        v1.extend_from_slice(b"UTC\0");
        let mut d2 = v1;
        d2.extend_from_slice(&header(b'2', 4));
        for a in ats {
            d2.extend_from_slice(&a.to_be_bytes());
        }
        d2.extend_from_slice(&types);
        for (off, dst, ab) in ttis {
            d2.extend_from_slice(&off.to_be_bytes());
            d2.extend_from_slice(&[dst, ab]);
        }
        d2.extend_from_slice(chars);
        d2.extend_from_slice(b"\nEST5EDT,M3.2.0,M11.1.0\n");
        d2
    }

    #[test]
    fn tzif_with_dst() {
        let r = Rule::from_tzif(&new_york_tzif()).unwrap();
        assert_eq!(&r.ats[..4], &[1_583_650_800, 1_604_210_400, 1_615_705_200, 1_636_264_800]);
        // The footer spells out the later years: 2024-03-10 07:00 UTC.
        assert!(r.ats.contains(&1_710_054_000));
        assert!(r.ats.contains(&1_730_613_600)); // 2024-11-03 06:00 UTC
        assert_eq!(r.ttis.len(), 2);
        // 2024-07-01 12:00 UTC is 08:00 EDT; 2024-01-15 12:00 UTC is 07:00 EST.
        let summer = r.type_at(1_719_835_200);
        assert_eq!((summer.gmtoff, summer.isdst, r.abbr_of(summer)), (-14_400, true, &b"EDT"[..]));
        assert_eq!(r.type_at(1_705_320_000).gmtoff, -18_000);
        // Round trip through the SDK's layout.
        let b = r.to_bytes();
        assert_eq!(b.len(), RULE_SIZE);
        assert_eq!(Rule::from_bytes(&b).unwrap(), r);
    }

    #[test]
    fn posix_rules() {
        let r = Rule::from_posix("AEST-10AEDT,M10.1.0,M4.1.0/3").unwrap();
        // 2024-01-15 00:00 UTC: Sydney summer, +11.
        assert_eq!(r.type_at(1_705_276_800).gmtoff, 39_600);
        assert_eq!(r.type_at(1_719_835_200).gmtoff, 36_000);
        let jst = Rule::from_posix("JST-9").unwrap();
        assert_eq!((jst.ats.len(), jst.type_at(0).gmtoff), (0, 32_400));
        // Local 2024-11-03 01:30 in New York happens twice; 02:30 on
        // 2024-03-10 never does.
        let ny = Rule::from_posix("EST5EDT,M3.2.0,M11.1.0").unwrap();
        let local = 1_730_597_400; // 2024-11-03 01:30 as if UTC
        assert_eq!(ny.to_posix(local), vec![local + 14_400, local + 18_000]);
        let gap = 1_710_037_800; // 2024-03-10 02:30
        assert_eq!(ny.to_posix(gap), vec![gap + 18_000]);
    }

    #[test]
    fn windows_strings() {
        // Eastern: bias 300, DST -60 from the 2nd Sunday of March 02:00 to
        // the 1st Sunday of November 02:00.
        let s = windows_posix(300, 240, Some(([3, 2, 0, 2, 0, 0, 0], [11, 1, 0, 2, 0, 0, 0])));
        assert_eq!(s, "<-0500>5:00<-0400>4:00,M3.2.0/2:00:00,M11.1.0/2:00:00");
        let r = Rule::from_posix(&s).unwrap();
        assert_eq!(r.type_at(1_719_835_200).gmtoff, -14_400);
        assert_eq!(windows_posix(-330, -330, None), "<+0530>-5:30");
        assert_eq!(Rule::from_posix("<+0530>-5:30").unwrap().type_at(0).gmtoff, 19_800);
        assert_eq!(windows_iana("Tokyo Standard Time"), Some("Asia/Tokyo"));
        assert_eq!(windows_iana("British Columbia Standard Time"), Some("Etc/GMT+7"));
    }

    #[test]
    fn rejects_garbage() {
        assert!(Rule::from_tzif(b"not a tzif").is_none());
        assert!(Rule::from_bytes(&[0u8; RULE_SIZE]).is_none());
        assert!(Rule::from_posix("").is_none());
    }

    /// Prints the zone this host gives (with SWRC_TZ_ARCHIVE's rules).
    #[test]
    #[ignore]
    fn host_zone() {
        let a = std::env::var("SWRC_TZ_ARCHIVE").ok().and_then(|p| Archive::open(Path::new(&p)));
        let z = Zone::host(a);
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
        let tt = z.rule.type_at(now);
        println!(
            "{}: offset {} s, dst {}, {}",
            z.name,
            tt.gmtoff,
            tt.isdst,
            String::from_utf8_lossy(z.rule.abbr_of(tt))
        );
        println!("{}", z.note);
    }

    /// Reads the firmware's archive when SWRC_TZ_ARCHIVE names one
    /// (`<fonts>/sysdata/010000000000080e.romfs`).
    #[test]
    #[ignore]
    fn firmware_archive() {
        let Ok(p) = std::env::var("SWRC_TZ_ARCHIVE") else { return };
        let a = Archive::open(Path::new(&p)).unwrap();
        let names = a.names();
        println!("{} names, version {:?}", names.len(), a.version());
        let r = a.rule("America/New_York").unwrap();
        println!("New York: {} transitions, {} types", r.ats.len(), r.ttis.len());
        assert_eq!(r.type_at(1_719_835_200).gmtoff, -14_400);
        assert_eq!(r.type_at(1_705_320_000).gmtoff, -18_000);
        // After the file's last transition, from its footer.
        assert_eq!(r.type_at(4_102_444_800 + 180 * 86_400).gmtoff, -14_400);
        assert_eq!(a.rule("Asia/Tokyo").unwrap().type_at(1_719_835_200).gmtoff, 32_400);
        let sydney = a.rule("Australia/Sydney").unwrap();
        assert_eq!(sydney.type_at(1_705_276_800).gmtoff, 39_600);
        assert!(names.iter().all(|n| a.rule(n).is_some()));
    }
}
