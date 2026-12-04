//! `time:u` / `time:a` / `time:s` (switchbrew "PSC services" / time).
//!
//! The clock is the host's UTC time anchored at runtime start; the steady clock
//! counts seconds since then, matching the 19.2 MHz system tick. Posix time
//! stays UTC as on the console; the device location and its time zone rule
//! are the player's (see `tz`), so local times match the host's.

mod tz;

use super::{Ctx, Reply, Service, unknown, write_out};
use crate::ipc::Request;
use crate::kernel::SharedMemory;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use tz::{Rule, Zone};

/// Source id shared by the steady clock and every system clock context.
const SOURCE_ID: [u8; 16] = *b"swrc-steadyclock";
const SHMEM_SIZE: u64 = 0x1000;
/// The firmware's time zone database (system data archive).
const TZ_ARCHIVE: &str = "010000000000080e.romfs";
/// time module results (module 116).
const TIME_NOT_FOUND: u32 = (200 << 9) | 116;
const TIME_ZONE_NOT_FOUND: u32 = (989 << 9) | 116;

pub struct Clock {
    /// Unix time (seconds) when the runtime started.
    epoch: i64,
    start: Instant,
    zone: Zone,
    /// The zone in use has been logged.
    logged: AtomicBool,
}

impl Default for Clock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock {
    /// The host's zone, without the firmware's time zone data.
    pub fn new() -> Self {
        Self::with_zone(Zone::host(None))
    }
    /// The host's zone, with the firmware's time zone data when `swrc fonts`
    /// put it beside the shared fonts (`<fonts>/sysdata/`).
    pub fn with_fonts(fonts: Option<&Path>) -> Self {
        let archive = fonts.and_then(|f| tz::Archive::open(&f.join("sysdata").join(TZ_ARCHIVE)));
        Self::with_zone(Zone::host(archive))
    }
    fn with_zone(zone: Zone) -> Self {
        let epoch = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
        // SWRC_DAYS=n: the game's clock runs n days ahead (or behind) of the
        // PC's (testing seasons; a game may react to the jump as to a
        // console's clock being changed).
        let epoch = epoch + crate::envs::var("SWRC_DAYS").and_then(|v| v.parse::<i64>().ok()).unwrap_or(0) * 86400;
        Clock {
            epoch,
            start: Instant::now(),
            zone,
            logged: AtomicBool::new(false),
        }
    }
    fn location_name(&self) -> [u8; 0x24] {
        let mut name = [0u8; 0x24];
        let n = self.zone.name.len().min(0x23);
        name[..n].copy_from_slice(&self.zone.name.as_bytes()[..n]);
        name
    }
    fn log_zone(&self, ctx: &mut Ctx) {
        if !self.logged.swap(true, Ordering::Relaxed) {
            ctx.log.push(format!("[swrc] time: time zone {}", self.zone.note));
        }
    }
    pub fn steady_seconds(&self) -> i64 {
        self.start.elapsed().as_secs() as i64
    }
    pub fn now(&self) -> i64 {
        self.epoch + self.steady_seconds()
    }
    /// SteadyClockTimePoint { s64 time_point; Uuid source_id }.
    fn time_point(&self, t: i64) -> Vec<u8> {
        let mut v = t.to_le_bytes().to_vec();
        v.extend_from_slice(&SOURCE_ID);
        v
    }
    /// SystemClockContext { s64 offset; SteadyClockTimePoint timestamp }.
    fn context(&self) -> Vec<u8> {
        let mut v = self.epoch.to_le_bytes().to_vec();
        v.extend_from_slice(&self.time_point(0));
        v
    }
    /// Shared memory read by libnx on 9.0.0+: each object is a u32 seqlock
    /// counter, padding, then two copies selected by the counter's low bit.
    fn shared_memory(&self) -> Vec<u8> {
        let mut m = vec![0u8; SHMEM_SIZE as usize];
        let mut put = |off: usize, obj: &[u8]| {
            m[off + 8..off + 8 + obj.len()].copy_from_slice(obj);
            m[off + 8 + obj.len()..off + 8 + 2 * obj.len()].copy_from_slice(obj);
        };
        // Standard steady clock: base time 0 ns, so time = ticks since start.
        put(0x00, &self.time_point(0));
        put(0x38, &self.context());
        put(0x80, &self.context());
        put(0xC8, &[0u8]);
        // ContinuousAdjustmentTimePoint (firmware 15+, as Ryujinx writes
        // it): clock offset (ns of the tick it was taken at: 0, the steady
        // clock's start), multiplier 1, divisor shift 0, then a
        // SystemClockContext { offset 0, steady time point 0 + source id }.
        // Newer SDKs (Animal Crossing 3.0.x) take the time from here; left
        // zero, every date read as 1970 ("set a date between 2000 and 2060").
        let mut adj = vec![0u8; 0x38];
        adj[0x08..0x10].copy_from_slice(&1i64.to_le_bytes());
        adj[0x20..0x38].copy_from_slice(&self.time_point(0));
        put(0xD0, &adj);
        m
    }
}

pub struct StaticService {
    name: &'static str,
    clock: Arc<Clock>,
}

impl StaticService {
    pub fn new(name: &'static str, clock: Arc<Clock>) -> Self {
        StaticService { name, clock }
    }
}

impl Service for StaticService {
    fn name(&self) -> &str {
        self.name
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        let c = self.clock.clone();
        match req.cmd {
            0 | 1 | 4 | 5 => Reply::ok().move_service(Box::new(SystemClock { clock: c })),
            2 => Reply::ok().move_service(Box::new(SteadyClock { clock: c })),
            3 => {
                c.log_zone(ctx);
                Reply::ok().move_service(Box::new(TimeZone { clock: c }))
            }
            // GetSharedMemoryNativeHandle
            20 => {
                let mut r = Reply::ok();
                r.copy.push(SharedMemory::object(SHMEM_SIZE, c.shared_memory()));
                r
            }
            // IsStandardUserSystemClockAutomaticCorrectionEnabled / IsStandardNetworkSystemClockAccuracySufficient
            100 | 200 => Reply::ok().u32(0),
            // SetStandardUserSystemClockAutomaticCorrectionEnabled
            101 => Reply::ok(),
            // CalculateMonotonicSystemClockBaseTimePoint(SystemClockContext) -> s64
            300 => Reply::ok().u64((c.now() - c.steady_seconds()) as u64),
            // GetClockSnapshot(u8 type) -> ClockSnapshot (0xD0) in buffer 0:
            // the user and network clocks, their calendar times, the steady
            // clock time point and the location name.
            400 => {
                let ty = req.arg_u32(0) as u8;
                let now = c.now();
                let mut s = Vec::with_capacity(0xD0);
                s.extend_from_slice(&c.context()); // user SystemClockContext
                s.extend_from_slice(&c.context()); // network SystemClockContext
                s.extend_from_slice(&now.to_le_bytes()); // user time
                s.extend_from_slice(&now.to_le_bytes()); // network time
                let cal = calendar_in(&c.zone.rule, now);
                s.extend_from_slice(&cal[..8]); // user CalendarTime
                s.extend_from_slice(&cal[..8]); // network CalendarTime
                s.extend_from_slice(&cal[8..0x20]); // user CalendarAdditionalInfo
                s.extend_from_slice(&cal[8..0x20]); // network CalendarAdditionalInfo
                s.extend_from_slice(&c.time_point(c.steady_seconds()));
                s.extend_from_slice(&c.location_name());
                s.push(0); // automatic correction
                s.push(ty);
                s.resize(0xD0, 0);
                match write_out(ctx, req, 0, &s) {
                    Ok(_) => Reply::ok(),
                    Err(e) => Reply::err(e),
                }
            }
            // CalculateStandardUserSystemClockDifferenceByUser(ClockSnapshot a,
            // ClockSnapshot b) -> TimeSpanType (ns): the user clocks' offset
            // change, 0 across clock sources or with automatic correction.
            500 => {
                let (a, b) = match snapshots(ctx, req) {
                    Ok(v) => v,
                    Err(e) => return Reply::err(e),
                };
                let auto = a[0xCC] != 0 && b[0xCC] != 0;
                let secs = if a[8..0x20] != b[8..0x20] || auto { 0 } else { i64_at(&b, 0) - i64_at(&a, 0) };
                Reply::ok().u64(secs.wrapping_mul(1_000_000_000) as u64)
            }
            // CalculateSpanBetween(ClockSnapshot a, ClockSnapshot b) -> TimeSpanType:
            // the steady clock span, else the network times' difference.
            501 => {
                let (a, b) = match snapshots(ctx, req) {
                    Ok(v) => v,
                    Err(e) => return Reply::err(e),
                };
                let secs = if a[0x98..0xA8] == b[0x98..0xA8] {
                    i64_at(&b, 0x90) - i64_at(&a, 0x90)
                } else if i64_at(&a, 0x48) != 0 && i64_at(&b, 0x48) != 0 {
                    i64_at(&b, 0x48) - i64_at(&a, 0x48)
                } else {
                    return Reply::err(TIME_NOT_FOUND);
                };
                Reply::ok().u64(secs.wrapping_mul(1_000_000_000) as u64)
            }
            c => unknown(ctx, self.name, c),
        }
    }
}

fn i64_at(b: &[u8], o: usize) -> i64 {
    i64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

/// The two ClockSnapshots (0xD0 each) in input buffers 0 and 1.
fn snapshots(ctx: &mut Ctx, req: &Request) -> Result<(Vec<u8>, Vec<u8>), u32> {
    let read = |i: usize| -> Result<Vec<u8>, u32> {
        let b = req.in_buffer(i).ok_or(crate::result::INVALID_POINTER)?;
        let mut v = ctx.mem.read_vec(b.addr, (b.size as usize).min(0xD0))?;
        v.resize(0xD0, 0);
        Ok(v)
    };
    Ok((read(0)?, read(1)?))
}

struct SystemClock {
    clock: Arc<Clock>,
}

impl Service for SystemClock {
    fn name(&self) -> &str {
        "ISystemClock"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            0 => Reply::ok().u64(self.clock.now() as u64),
            1 | 3 => Reply::ok(),
            2 => Reply::ok().with_data(&self.clock.context()),
            c => unknown(ctx, "ISystemClock", c),
        }
    }
}

struct SteadyClock {
    clock: Arc<Clock>,
}

impl Service for SteadyClock {
    fn name(&self) -> &str {
        "ISteadyClock"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            0 => Reply::ok().with_data(&self.clock.time_point(self.clock.steady_seconds())),
            // GetTestOffset / GetInternalOffset
            2 | 200 => Reply::ok().u64(0),
            3 | 201 => Reply::ok(),
            // GetRtcValue
            100 => Reply::ok().u64(self.clock.now() as u64),
            // IsRtcResetDetected / GetSetupResultValue
            101 | 102 => Reply::ok().u32(0),
            c => unknown(ctx, "ISteadyClock", c),
        }
    }
}

/// Days since 1970-01-01 to (year, month, day); Howard Hinnant's civil_from_days.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// CalendarTime (8 bytes) followed by CalendarAdditionalInfo (0x18 bytes), UTC.
pub fn calendar(t: i64) -> Vec<u8> {
    calendar_in(&Rule::utc(), t)
}

/// CalendarTime and CalendarAdditionalInfo of posix time `t` in a zone.
fn calendar_in(rule: &Rule, t: i64) -> Vec<u8> {
    let tt = rule.type_at(t);
    let t = t + tt.gmtoff as i64;
    let days = t.div_euclid(86_400);
    let secs = t.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let mut v = Vec::with_capacity(0x20);
    v.extend_from_slice(&(y as u16).to_le_bytes());
    v.extend_from_slice(&[m as u8, d as u8, (secs / 3600) as u8, (secs / 60 % 60) as u8, (secs % 60) as u8, 0]);
    let dow = (days + 4).rem_euclid(7) as u32; // 1970-01-01 was a Thursday
    let doy = (days - days_from_civil(y, 1, 1)) as u32;
    v.extend_from_slice(&dow.to_le_bytes());
    v.extend_from_slice(&doy.to_le_bytes());
    let mut abbr = [0u8; 8];
    let a = rule.abbr_of(tt);
    let n = a.len().min(7);
    abbr[..n].copy_from_slice(&a[..n]);
    v.extend_from_slice(&abbr);
    v.extend_from_slice(&u32::from(tt.isdst).to_le_bytes());
    v.extend_from_slice(&tt.gmtoff.to_le_bytes());
    v
}

fn posix_from_calendar(b: &[u8]) -> i64 {
    if b.len() < 7 {
        return 0;
    }
    let y = u16::from_le_bytes([b[0], b[1]]) as i64;
    days_from_civil(y, b[2] as u32, b[3] as u32) * 86_400 + b[4] as i64 * 3600 + b[5] as i64 * 60 + b[6] as i64
}

struct TimeZone {
    clock: Arc<Clock>,
}

impl TimeZone {
    /// The TimeZoneRule in input buffer `i`; the device's when the buffer
    /// holds none.
    fn rule_in(&self, ctx: &mut Ctx, req: &Request, i: usize) -> Rule {
        req.in_buffer(i)
            .and_then(|b| ctx.mem.read_vec(b.addr, (b.size as usize).min(tz::RULE_SIZE)).ok())
            .and_then(|b| Rule::from_bytes(&b))
            .unwrap_or_else(|| self.clock.zone.rule.clone())
    }
}

/// A LocationName (0x24 bytes, NUL-terminated) as a string.
fn location(b: &[u8]) -> String {
    let b = &b[..b.len().min(0x24)];
    String::from_utf8_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())]).into_owned()
}

impl Service for TimeZone {
    fn name(&self) -> &str {
        "ITimeZoneService"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        let zone = &self.clock.zone;
        match req.cmd {
            // GetDeviceLocationName -> LocationName (0x24)
            0 => Reply::ok().with_data(&self.clock.location_name()),
            // SetDeviceLocationName: the location stays the player's.
            1 => Reply::ok(),
            // GetTotalLocationNameCount
            2 => Reply::ok().u32(zone.names().len() as u32),
            // LoadLocationNameList(index) -> buffer of names, count
            3 => {
                let from = req.arg_u32(0) as usize;
                let mut out = Vec::new();
                for n in zone.names().iter().skip(from) {
                    let mut e = [0u8; 0x24];
                    let k = n.len().min(0x23);
                    e[..k].copy_from_slice(&n.as_bytes()[..k]);
                    out.extend_from_slice(&e);
                }
                match write_out(ctx, req, 0, &out) {
                    Ok(n) => Reply::ok().u32((n / 0x24) as u32),
                    Err(e) => Reply::err(e),
                }
            }
            // LoadTimeZoneRule(LocationName) -> TimeZoneRule (0x4000) in buffer 0
            4 => {
                let name = location(&req.args);
                let Some(rule) = zone.rule_for(&name) else {
                    ctx.log.push(format!("[swrc] time: no time zone rule for {name:?}"));
                    return Reply::err(TIME_ZONE_NOT_FOUND);
                };
                match write_out(ctx, req, 0, &rule.to_bytes()) {
                    Ok(_) => Reply::ok(),
                    Err(e) => Reply::err(e),
                }
            }
            // GetTimeZoneRuleVersion -> 0x10
            5 => {
                let mut v = [0u8; 0x10];
                let s = zone.version();
                let n = s.len().min(0xF);
                v[..n].copy_from_slice(&s.as_bytes()[..n]);
                Reply::ok().with_data(&v)
            }
            // ToCalendarTime(time, rule) / ToCalendarTimeWithMyRule(time)
            100 => {
                // SWRC_TIMELOG=1: the times games turn into dates.
                if crate::env_flag!("SWRC_TIMELOG") {
                    ctx.log.push(format!("[time] ToCalendarTime({})", req.arg_u64(0) as i64));
                }
                let rule = self.rule_in(ctx, req, 0);
                Reply::ok().with_data(&calendar_in(&rule, req.arg_u64(0) as i64))
            }
            101 => Reply::ok().with_data(&calendar_in(&zone.rule, req.arg_u64(0) as i64)),
            // ToPosixTime(calendar, rule) / ToPosixTimeWithMyRule(calendar) -> times[], count
            201 | 202 => {
                let rule = if req.cmd == 201 { self.rule_in(ctx, req, 0) } else { zone.rule.clone() };
                let times = rule.to_posix(posix_from_calendar(&req.args));
                let bytes: Vec<u8> = times.iter().flat_map(|t| t.to_le_bytes()).collect();
                match write_out(ctx, req, 0, &bytes) {
                    Ok(n) => Reply::ok().u32((n / 8) as u32),
                    Err(e) => Reply::err(e),
                }
            }
            c => unknown(ctx, "ITimeZoneService", c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn calendar_conversion() {
        // 2024-02-29 13:45:30 UTC, a Thursday, day 59 of the year
        let t = 1_709_214_330;
        let c = calendar(t);
        assert_eq!(u16::from_le_bytes([c[0], c[1]]), 2024);
        assert_eq!(&c[2..7], &[2, 29, 13, 45, 30]);
        assert_eq!(u32::from_le_bytes(c[8..12].try_into().unwrap()), 4);
        assert_eq!(u32::from_le_bytes(c[12..16].try_into().unwrap()), 59);
        assert_eq!(posix_from_calendar(&c), t);
        assert_eq!(calendar(0)[..7], [0xB2, 0x07, 1, 1, 0, 0, 0]);
    }

    #[test]
    fn local_calendar() {
        // 2024-07-01 12:00 UTC in New York is 08:00 EDT, -4 h.
        let ny = Rule::from_posix("EST5EDT,M3.2.0,M11.1.0").unwrap();
        let t = 1_719_835_200;
        let c = calendar_in(&ny, t);
        assert_eq!(&c[2..7], &[7, 1, 8, 0, 0]);
        assert_eq!(&c[0x10..0x14], b"EDT\0");
        assert_eq!(u32::from_le_bytes(c[0x18..0x1C].try_into().unwrap()), 1);
        assert_eq!(i32::from_le_bytes(c[0x1C..0x20].try_into().unwrap()), -14_400);
        assert_eq!(ny.to_posix(posix_from_calendar(&c)), vec![t]);
        // Through the SDK's rule layout, as ToCalendarTime gets it back.
        let back = Rule::from_bytes(&ny.to_bytes()).unwrap();
        assert_eq!(calendar_in(&back, t), c);
        // Tokyo at 23:30 UTC is the next day, 08:30.
        let jst = Rule::from_posix("JST-9").unwrap();
        assert_eq!(&calendar_in(&jst, 1_719_790_200)[2..7], &[7, 1, 8, 30, 0]);
    }

    #[test]
    fn utc_fallback() {
        let z = Zone::utc();
        assert_eq!(z.name, "UTC");
        assert_eq!(z.rule_for("UTC"), Some(Rule::utc()));
        assert_eq!(z.rule_for("Mars/Olympus_Mons"), None);
        assert_eq!(z.names(), vec!["UTC".to_string()]);
        let c = Clock::with_zone(z);
        assert_eq!(&c.location_name()[..4], b"UTC\0");
        assert_eq!(calendar_in(&c.zone.rule, 1_709_214_330), calendar(1_709_214_330));
        assert_eq!(&calendar(0)[0x10..0x14], b"UTC\0");
    }
}
