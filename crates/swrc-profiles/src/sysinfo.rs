//! The system block at the top of prepare.log and last_run.log: what we
//! used to ask every player for (system and version, processor, memory,
//! graphics cards and their drivers, the games drive, the display's refresh
//! rate, Homeport's version, the C compiler). It stays in the player's log
//! unless they send it. No names: a path shows the home folder as `~`.
//!
//! Homeport and the game launcher each fill in the graphics cards
//! themselves (they see them through Vulkan); the rest is read here.

use std::path::Path;

/// A graphics card as Vulkan lists it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Gpu {
    pub name: String,
    /// The driver and its version ("NVIDIA 566.36", "Mesa 24.3.1").
    pub driver: String,
    pub kind: GpuKind,
    /// The one games render on.
    pub used: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum GpuKind {
    Discrete,
    Integrated,
    #[default]
    Other,
}

impl GpuKind {
    fn text(self) -> &'static str {
        match self {
            GpuKind::Discrete => "discrete",
            GpuKind::Integrated => "built-in",
            GpuKind::Other => "other",
        }
    }
}

/// Marks the card a game renders on, as the game launcher chooses it
/// (`vk::Device::new`): the first discrete one, else the first built-in,
/// else the first. Leaves a list that already has one marked alone.
pub fn mark_used(gpus: &mut [Gpu]) {
    if gpus.iter().any(|g| g.used) {
        return;
    }
    if let Some(best) = gpus.iter().map(|g| g.kind).min()
        && let Some(g) = gpus.iter_mut().find(|g| g.kind == best)
    {
        g.used = true;
    }
}

/// The drive a game's folder is on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Drive {
    /// The folder, home as `~`.
    pub folder: String,
    /// "SSD (NVMe)", "hard disk (SATA)", "SD card", "network drive (nfs)".
    pub kind: String,
    pub free: Option<u64>,
    pub total: Option<u64>,
}

/// Everything in the block.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    /// "0.4.9" (Homeport), or swrc's build line.
    pub homeport: String,
    pub os: String,
    pub cpu: String,
    pub cores: Option<usize>,
    pub threads: usize,
    /// Total and free (available) memory, bytes.
    pub memory: Option<(u64, u64)>,
    pub gpus: Vec<Gpu>,
    pub drive: Option<Drive>,
    pub refresh_hz: Option<u32>,
    pub compiler: String,
}

/// The block's first line: a log that has it says the system once.
pub const HEADING: &str = "── System ──";
const END: &str = "────────────";

fn gb(b: u64) -> String {
    format!("{:.1} GB", b as f64 / (1u64 << 30) as f64)
}

/// The block, its lines ending in '\n'.
pub fn block(f: &Facts) -> String {
    let mut out = format!("{HEADING}\n");
    let mut line = |k: &str, v: String| out.push_str(&format!("{k}: {v}\n"));
    line("Homeport", or_unknown(&f.homeport));
    line("System", or_unknown(&f.os));
    let cores = match f.cores {
        Some(c) => format!("{c} cores, {} threads", f.threads),
        None => format!("{} threads", f.threads),
    };
    line("Processor", format!("{} ({cores})", or_unknown(&f.cpu)));
    line(
        "Memory",
        match f.memory {
            Some((total, free)) => format!("{} total, {} free", gb(total), gb(free)),
            None => "unknown".into(),
        },
    );
    if f.gpus.is_empty() {
        line("Graphics", "none found through Vulkan".into());
    }
    for g in &f.gpus {
        let driver = if g.driver.is_empty() { "driver unknown".to_string() } else { format!("driver {}", g.driver) };
        line("Graphics", format!("{} ({}, {driver}){}", g.name, g.kind.text(), if g.used { ", used for games" } else { "" }));
    }
    match &f.drive {
        Some(d) => {
            let room = match (d.free, d.total) {
                (Some(free), Some(total)) => format!(", {} free of {}", gb(free), gb(total)),
                (Some(free), None) => format!(", {} free", gb(free)),
                _ => String::new(),
            };
            line("Games drive", format!("{} ({}){room}", d.folder, or_unknown(&d.kind)));
        }
        None => line("Games drive", "unknown".into()),
    }
    line("Display", f.refresh_hz.map_or_else(|| "refresh rate unknown".into(), |hz| format!("{hz} Hz")));
    // Not "Compiler: ": that line is the build's own (game stats read it).
    line("C compiler", or_unknown(&f.compiler));
    out.push_str(END);
    out.push('\n');
    out
}

/// The (first) system block in a log, with its end line.
pub fn find_block(log: &str) -> Option<&str> {
    let start = log.find(HEADING)?;
    let rest = &log[start..];
    let end = rest.find(&format!("\n{END}")).map(|e| e + 1 + END.len())?;
    Some(&rest[..end])
}

fn or_unknown(s: &str) -> String {
    if s.trim().is_empty() { "unknown".into() } else { s.trim().to_string() }
}

/// `path` with the home folder as `~`, and the account's name, should it
/// still be in it, as `<user>`.
pub fn tilde(path: &str) -> String {
    let env = |k: &str| std::env::var(k).ok().filter(|v| v.trim().len() >= 3);
    tilde_with(path, env("USERPROFILE").or_else(|| env("HOME")).as_deref(), env("USERNAME").or_else(|| env("USER")).as_deref())
}

fn tilde_with(path: &str, home: Option<&str>, user: Option<&str>) -> String {
    let mut out = path.to_string();
    if let Some(home) = home.map(|h| h.trim_end_matches(['/', '\\'])).filter(|h| !h.is_empty()) {
        // Windows paths: either slash, any case.
        let norm = |s: &str| if cfg!(windows) || s.contains('\\') { s.replace('\\', "/").to_ascii_lowercase() } else { s.to_string() };
        let (p, h) = (norm(&out), norm(home));
        if p == h {
            out = "~".into();
        } else if p.starts_with(&h) && p[h.len()..].starts_with('/') {
            out = format!("~{}", &out[home.len()..]);
        }
    }
    if let Some(u) = user.filter(|u| u.len() >= 3) {
        // Only as a whole folder name ("C:\Users\<user>\...").
        let parts: Vec<String> = out.split_inclusive(['/', '\\']).map(|part| {
            let name = part.trim_end_matches(['/', '\\']);
            if name.eq_ignore_ascii_case(u) { part.replacen(name, "<user>", 1) } else { part.to_string() }
        }).collect();
        out = parts.concat();
    }
    out
}

/// The facts this computer has (all but the graphics cards and the
/// compiler, which the caller adds). `folder`: the game's folder (or the
/// games folder).
pub fn here(homeport: &str, folder: Option<&Path>) -> Facts {
    let (cpu, cores) = cpu();
    Facts {
        homeport: homeport.to_string(),
        os: os(),
        cpu,
        cores,
        threads: std::thread::available_parallelism().map_or(0, |n| n.get()),
        memory: memory(),
        gpus: Vec::new(),
        drive: folder.map(drive),
        refresh_hz: refresh_hz(),
        compiler: String::new(),
    }
}

/// The system's name and version: "Windows 11 Pro 24H2 (build 26100.2605)",
/// "SteamOS 3.6.20 (Linux 6.5.0-valve22-1-neptune), Steam Deck OLED, Game Mode".
pub fn os() -> String {
    #[cfg(windows)]
    {
        windows_os()
    }
    #[cfg(not(windows))]
    {
        let release = std::fs::read_to_string("/etc/os-release").or_else(|_| std::fs::read_to_string("/usr/lib/os-release")).unwrap_or_default();
        let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
        let board = std::fs::read_to_string("/sys/devices/virtual/dmi/id/board_name").unwrap_or_default();
        let product = std::fs::read_to_string("/sys/devices/virtual/dmi/id/product_name").unwrap_or_default();
        let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        linux_os(&release, kernel.trim(), board.trim(), product.trim(), &desktop, std::env::var_os("SteamGamepadUI").is_some())
    }
}

/// From os-release, the kernel's version and the machine's board and
/// product names (a Steam Deck: LCD "Jupiter", OLED "Galileo").
#[cfg_attr(windows, allow(dead_code))]
fn linux_os(release: &str, kernel: &str, board: &str, product: &str, desktop: &str, gamepad_ui: bool) -> String {
    let field = |k: &str| release.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('=')).map(|v| v.trim().trim_matches('"').to_string()).filter(|v| !v.is_empty());
    let name = field("PRETTY_NAME").or_else(|| field("NAME")).unwrap_or_else(|| "Linux".into());
    let name = match field("VERSION_ID").filter(|v| !name.contains(v.as_str())) {
        Some(v) => format!("{name} {v}"),
        None => name,
    };
    let mut out = if kernel.is_empty() { name } else { format!("{name} (Linux {kernel})") };
    let deck = match board {
        "Jupiter" => Some("Steam Deck LCD"),
        "Galileo" => Some("Steam Deck OLED"),
        _ => None,
    };
    if let Some(d) = deck {
        out += &format!(", {d}");
    } else if !product.is_empty() && !product.eq_ignore_ascii_case("To Be Filled By O.E.M.") && !product.eq_ignore_ascii_case("System Product Name") {
        out += &format!(", {product}");
    }
    if desktop.eq_ignore_ascii_case("gamescope") || gamepad_ui {
        out += ", Game Mode";
    } else if deck.is_some() {
        out += ", Desktop Mode";
    }
    out
}

#[cfg(windows)]
fn windows_os() -> String {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new("reg")
        .args(["query", r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion"])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .stderr(std::process::Stdio::null())
        .output();
    windows_os_from(&out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default())
}

/// From `reg query ...\Windows NT\CurrentVersion`.
#[cfg_attr(not(windows), allow(dead_code))]
fn windows_os_from(reg: &str) -> String {
    let value = |k: &str| {
        reg.lines().find_map(|l| {
            let mut it = l.split_whitespace();
            (it.next()? == k).then_some(())?;
            let _type = it.next()?;
            Some(it.collect::<Vec<_>>().join(" "))
        })
    };
    let build: Option<u32> = value("CurrentBuildNumber").and_then(|b| b.parse().ok());
    let ubr = value("UBR").and_then(|u| u32::from_str_radix(u.trim_start_matches("0x"), 16).ok());
    // Windows 11 still calls itself "Windows 10" here.
    let mut name = value("ProductName").unwrap_or_else(|| "Windows".into());
    if build.is_some_and(|b| b >= 22000) {
        name = name.replacen("Windows 10", "Windows 11", 1);
    }
    if let Some(v) = value("DisplayVersion").or_else(|| value("ReleaseId")) {
        name += &format!(" {v}");
    }
    match (build, ubr) {
        (Some(b), Some(u)) => format!("{name} (build {b}.{u})"),
        (Some(b), None) => format!("{name} (build {b})"),
        _ => name,
    }
}

/// The processor's name and its number of cores (None: not known).
pub fn cpu() -> (String, Option<usize>) {
    #[cfg(target_arch = "x86_64")]
    let name = {
        let mut b = Vec::new();
        #[allow(unused_unsafe)]
        // SAFETY: cpuid is on every x86-64 processor.
        unsafe {
            if std::arch::x86_64::__cpuid(0x8000_0000).eax >= 0x8000_0004 {
                for leaf in 0x8000_0002u32..=0x8000_0004 {
                    let r = std::arch::x86_64::__cpuid(leaf);
                    for v in [r.eax, r.ebx, r.ecx, r.edx] {
                        b.extend_from_slice(&v.to_le_bytes());
                    }
                }
            }
        }
        String::from_utf8_lossy(&b).trim_matches(char::from(0)).trim().to_owned()
    };
    #[cfg(not(target_arch = "x86_64"))]
    let name = std::fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|t| t.lines().find(|l| l.starts_with("model name")).and_then(|l| l.split(':').nth(1)).map(|s| s.trim().to_owned()))
        .unwrap_or_default();
    (name, cores())
}

#[cfg(windows)]
fn cores() -> Option<usize> {
    use windows_sys::Win32::System::SystemInformation::{GetLogicalProcessorInformationEx, RelationProcessorCore, SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX};
    let mut len = 0u32;
    // SAFETY: the first call only says the size; the second fills a buffer
    // of that size, walked by each entry's own size.
    unsafe {
        GetLogicalProcessorInformationEx(RelationProcessorCore, std::ptr::null_mut(), &mut len);
        if len == 0 {
            return None;
        }
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        let p = buf.as_mut_ptr() as *mut SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX;
        if GetLogicalProcessorInformationEx(RelationProcessorCore, p, &mut len) == 0 {
            return None;
        }
        let (mut at, mut n) = (0usize, 0usize);
        while at < len as usize {
            let e = (buf.as_ptr() as *const u8).add(at) as *const SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX;
            let size = (*e).Size as usize;
            if size == 0 {
                break;
            }
            n += 1;
            at += size;
        }
        (n > 0).then_some(n)
    }
}

#[cfg(not(windows))]
fn cores() -> Option<usize> {
    linux_cores(&std::fs::read_to_string("/proc/cpuinfo").ok()?)
}

/// Distinct (package, core) pairs in /proc/cpuinfo.
#[cfg_attr(windows, allow(dead_code))]
fn linux_cores(cpuinfo: &str) -> Option<usize> {
    let mut seen = std::collections::BTreeSet::new();
    let (mut package, mut core) = (None, None);
    for l in cpuinfo.lines().chain([""]) {
        let mut kv = l.splitn(2, ':').map(str::trim);
        match (kv.next(), kv.next()) {
            (Some("physical id"), Some(v)) => package = Some(v.to_string()),
            (Some("core id"), Some(v)) => core = Some(v.to_string()),
            (Some(""), None) => {
                if let Some(c) = core.take() {
                    seen.insert((package.take().unwrap_or_default(), c));
                }
                package = None;
            }
            _ => {}
        }
    }
    (!seen.is_empty()).then_some(seen.len())
}

/// Total and free (available) memory, bytes.
pub fn memory() -> Option<(u64, u64)> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        // SAFETY: a struct of plain numbers, its size set as the call wants.
        let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
        m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        (unsafe { GlobalMemoryStatusEx(&mut m) } != 0).then_some((m.ullTotalPhys, m.ullAvailPhys))
    }
    #[cfg(not(windows))]
    {
        let t = std::fs::read_to_string("/proc/meminfo").ok()?;
        let kb = |k: &str| t.lines().find_map(|l| l.strip_prefix(k))?.trim().trim_end_matches("kB").trim().parse::<u64>().ok().map(|v| v * 1024);
        Some((kb("MemTotal:")?, kb("MemAvailable:").or_else(|| kb("MemFree:"))?))
    }
}

/// The drive of `folder` (or of the nearest folder above it that exists).
pub fn drive(folder: &Path) -> Drive {
    let shown = tilde(&folder.display().to_string());
    let Some(there) = folder.ancestors().find(|p| p.exists()) else {
        return Drive { folder: shown, ..Default::default() };
    };
    let (free, total) = space(there).map_or((None, None), |(f, t)| (Some(f), Some(t)));
    Drive { folder: shown, kind: drive_kind(there).unwrap_or_default(), free, total }
}

#[cfg(windows)]
fn wide(p: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    p.as_os_str().encode_wide().chain([0]).collect()
}

/// Free space (for this user) and size of the drive, bytes.
#[cfg(windows)]
fn space(p: &Path) -> Option<(u64, u64)> {
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let (mut free, mut total) = (0u64, 0u64);
    // SAFETY: a NUL-ended path and two numbers to fill.
    (unsafe { GetDiskFreeSpaceExW(wide(p).as_ptr(), &mut free, &mut total, std::ptr::null_mut()) } != 0).then_some((free, total))
}

#[cfg(unix)]
fn space(p: &Path) -> Option<(u64, u64)> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(p.as_os_str().as_bytes()).ok()?;
    // SAFETY: a NUL-ended path and a struct of plain numbers to fill.
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return None;
    }
    let unit = s.f_frsize as u64;
    Some((s.f_bavail as u64 * unit, s.f_blocks as u64 * unit))
}

#[cfg(not(any(unix, windows)))]
fn space(_: &Path) -> Option<(u64, u64)> {
    None
}

/// What kind of drive: a network drive, an SD card or USB drive, an SSD or
/// hard disk and how it is connected.
#[cfg(windows)]
fn drive_kind(p: &Path) -> Option<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, GetDriveTypeW, GetVolumePathNameW, OPEN_EXISTING};
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::System::Ioctl::{
        DEVICE_SEEK_PENALTY_DESCRIPTOR, IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery, STORAGE_DEVICE_DESCRIPTOR, STORAGE_PROPERTY_QUERY, StorageDeviceProperty,
        StorageDeviceSeekPenaltyProperty,
    };
    let mut root = [0u16; 261];
    // SAFETY: a NUL-ended path and a buffer of the size given.
    if unsafe { GetVolumePathNameW(wide(p).as_ptr(), root.as_mut_ptr(), root.len() as u32) } == 0 {
        return None;
    }
    // 2 removable, 3 fixed, 4 network, 5 CD, 6 RAM disk.
    match unsafe { GetDriveTypeW(root.as_ptr()) } {
        4 => return Some("network drive".into()),
        5 => return Some("CD or DVD".into()),
        6 => return Some("RAM disk".into()),
        _ => {}
    }
    let len = root.iter().position(|c| *c == 0).unwrap_or(0);
    let letter = String::from_utf16_lossy(&root[..len]);
    // "C:\" → \\.\C: (a folder mounted in another drive has no letter).
    let letter = letter.trim_end_matches('\\');
    if letter.len() != 2 || !letter.ends_with(':') {
        return None;
    }
    let device: Vec<u16> = format!(r"\\.\{letter}").encode_utf16().chain([0]).collect();
    // SAFETY: opened without access rights (asks the device only), closed below.
    let h = unsafe { CreateFileW(device.as_ptr(), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut()) };
    if h == INVALID_HANDLE_VALUE || h.is_null() {
        return None;
    }
    let ask = |id, out: *mut core::ffi::c_void, size: usize| {
        let q = STORAGE_PROPERTY_QUERY { PropertyId: id, QueryType: PropertyStandardQuery, AdditionalParameters: [0] };
        let mut got = 0u32;
        // SAFETY: an input struct and an output buffer of the sizes given.
        unsafe {
            DeviceIoControl(h, IOCTL_STORAGE_QUERY_PROPERTY, &q as *const _ as *const _, std::mem::size_of::<STORAGE_PROPERTY_QUERY>() as u32, out, size as u32, &mut got, std::ptr::null_mut()) != 0
        }
    };
    // SAFETY: plain numbers.
    let mut seek: DEVICE_SEEK_PENALTY_DESCRIPTOR = unsafe { std::mem::zeroed() };
    let hdd = ask(StorageDeviceSeekPenaltyProperty, &mut seek as *mut _ as *mut _, std::mem::size_of_val(&seek)).then_some(seek.IncursSeekPenalty != 0);
    let mut dev = [0u64; 128];
    let bus = ask(StorageDeviceProperty, dev.as_mut_ptr() as *mut _, std::mem::size_of_val(&dev)).then(|| {
        // SAFETY: the buffer starts with the descriptor the call filled.
        unsafe { (*(dev.as_ptr() as *const STORAGE_DEVICE_DESCRIPTOR)).BusType }
    });
    unsafe { CloseHandle(h) };
    // STORAGE_BUS_TYPE.
    let bus = bus.and_then(|b| match b {
        7 => Some("USB"),
        8 => Some("RAID"),
        10 => Some("SAS"),
        11 => Some("SATA"),
        12 | 13 => Some("SD card"),
        14 | 15 => Some("virtual"),
        16 => Some("Storage Spaces"),
        17 => Some("NVMe"),
        _ => None,
    });
    Some(kind_words(hdd, bus))
}

#[cfg_attr(not(windows), allow(dead_code))]
fn kind_words(hdd: Option<bool>, bus: Option<&str>) -> String {
    let kind = match hdd {
        Some(true) => "hard disk",
        Some(false) => "SSD",
        None => "drive",
    };
    match bus {
        Some("SD card") => "SD card".into(),
        Some(b) => format!("{kind}, {b}"),
        None => kind.into(),
    }
}

#[cfg(not(windows))]
fn drive_kind(p: &Path) -> Option<String> {
    let real = std::fs::canonicalize(p).ok()?;
    let mounts = std::fs::read_to_string("/proc/self/mountinfo").ok()?;
    let (fstype, source) = mount_of(&mounts, &real.to_string_lossy())?;
    let block = source.strip_prefix("/dev/").map(|d| {
        let name = d.rsplit('/').next().unwrap_or(d).to_string();
        // A partition's disk is the folder above it in /sys/class/block.
        let disk = std::fs::canonicalize(format!("/sys/class/block/{name}"))
            .ok()
            .filter(|p| p.join("partition").exists())
            .and_then(|p| p.parent().and_then(|d| d.file_name()).map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or(name);
        let rotational = std::fs::read_to_string(format!("/sys/block/{disk}/queue/rotational")).ok().map(|r| r.trim() == "1");
        let removable = std::fs::read_to_string(format!("/sys/block/{disk}/removable")).ok().is_some_and(|r| r.trim() == "1");
        let usb = std::fs::canonicalize(format!("/sys/block/{disk}")).is_ok_and(|p| p.to_string_lossy().contains("/usb"));
        (disk, rotational, removable, usb)
    });
    Some(linux_kind(&fstype, block.as_ref().map(|(d, r, rm, u)| (d.as_str(), *r, *rm, *u))))
}

/// The file system type and source of the mount `path` is on (the longest
/// mount point that holds it), from /proc/self/mountinfo.
#[cfg_attr(windows, allow(dead_code))]
fn mount_of(mountinfo: &str, path: &str) -> Option<(String, String)> {
    let mut best: Option<(usize, String, String)> = None;
    for l in mountinfo.lines() {
        // id parent major:minor root mountpoint options [optional...] - fstype source superoptions
        let Some((left, right)) = l.split_once(" - ") else { continue };
        let Some(point) = left.split(' ').nth(4).map(|p| p.replace("\\040", " ")) else { continue };
        let mut r = right.split(' ');
        let (fstype, source) = (r.next().unwrap_or("").to_string(), r.next().unwrap_or("").to_string());
        let inside = path == point || point == "/" || path.starts_with(&format!("{point}/"));
        if inside && best.as_ref().is_none_or(|(n, _, _)| point.len() >= *n) {
            best = Some((point.len(), fstype, source));
        }
    }
    best.map(|(_, f, s)| (f, s))
}

/// `block`: the disk's name, whether it spins, is removable, is on USB.
#[cfg_attr(windows, allow(dead_code))]
fn linux_kind(fstype: &str, block: Option<(&str, Option<bool>, bool, bool)>) -> String {
    const NETWORK: &[&str] = &["nfs", "nfs4", "cifs", "smb3", "smbfs", "fuse.sshfs", "9p", "fuse.rclone", "afs"];
    if NETWORK.contains(&fstype) {
        return format!("network drive ({fstype})");
    }
    let Some((disk, rotational, removable, usb)) = block else {
        return fstype.to_string();
    };
    let kind = if disk.starts_with("mmcblk") {
        "SD card".to_string()
    } else {
        let what = match rotational {
            Some(true) => "hard disk",
            Some(false) => "SSD",
            None => "drive",
        };
        let how = if usb {
            ", USB"
        } else if disk.starts_with("nvme") {
            ", NVMe"
        } else if removable {
            ", removable"
        } else {
            ""
        };
        format!("{what}{how}")
    };
    format!("{kind}, {fstype}")
}

/// The main display's refresh rate.
#[cfg(windows)]
pub fn refresh_hz() -> Option<u32> {
    use windows_sys::Win32::Graphics::Gdi::{DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW};
    // SAFETY: a struct of plain numbers, its size set as the call wants.
    let mut m: DEVMODEW = unsafe { std::mem::zeroed() };
    m.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
    (unsafe { EnumDisplaySettingsW(std::ptr::null(), ENUM_CURRENT_SETTINGS, &mut m) } != 0 && m.dmDisplayFrequency > 1).then_some(m.dmDisplayFrequency)
}

/// The display's refresh rate as X (or Xwayland, or gamescope's) says it.
#[cfg(not(windows))]
pub fn refresh_hz() -> Option<u32> {
    std::env::var_os("DISPLAY")?;
    let out = std::process::Command::new("xrandr").arg("--current").stderr(std::process::Stdio::null()).output().ok()?;
    xrandr_rate(&String::from_utf8_lossy(&out.stdout))
}

/// The rate marked current ('*') in `xrandr --current`.
#[cfg_attr(windows, allow(dead_code))]
fn xrandr_rate(text: &str) -> Option<u32> {
    text.lines().find_map(|l| {
        let w = l.split_whitespace().find(|w| w.contains('*'))?;
        let n: f64 = w.trim_end_matches(['*', '+']).parse().ok()?;
        Some(n.round() as u32)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_block_says_everything_once() {
        let f = Facts {
            homeport: "0.4.9".into(),
            os: "Windows 11 Pro 24H2 (build 26100.2605)".into(),
            cpu: "AMD Ryzen 7 5800X 8-Core Processor".into(),
            cores: Some(8),
            threads: 16,
            memory: Some((32 << 30, 9 << 30)),
            gpus: vec![
                Gpu { name: "AMD Radeon(TM) Graphics".into(), driver: "AMD proprietary driver 2.0.302".into(), kind: GpuKind::Integrated, used: false },
                Gpu { name: "NVIDIA GeForce RTX 3070".into(), driver: "NVIDIA 566.36".into(), kind: GpuKind::Discrete, used: true },
            ],
            drive: Some(Drive { folder: "~/Homeport Games/Shield".into(), kind: "SSD, NVMe".into(), free: Some(120 << 30), total: Some(931 << 30) }),
            refresh_hz: Some(144),
            compiler: "clang-cl 22.1".into(),
        };
        let b = block(&f);
        assert!(b.starts_with(HEADING));
        for want in [
            "Homeport: 0.4.9\n",
            "System: Windows 11 Pro 24H2 (build 26100.2605)\n",
            "Processor: AMD Ryzen 7 5800X 8-Core Processor (8 cores, 16 threads)\n",
            "Memory: 32.0 GB total, 9.0 GB free\n",
            "Graphics: AMD Radeon(TM) Graphics (built-in, driver AMD proprietary driver 2.0.302)\n",
            "Graphics: NVIDIA GeForce RTX 3070 (discrete, driver NVIDIA 566.36), used for games\n",
            "Games drive: ~/Homeport Games/Shield (SSD, NVMe), 120.0 GB free of 931.0 GB\n",
            "Display: 144 Hz\n",
            "C compiler: clang-cl 22.1\n",
        ] {
            assert!(b.contains(want), "{want:?} not in\n{b}");
        }
        // The build's own "Compiler: " line is what game stats read.
        assert!(!b.lines().any(|l| l.starts_with("Compiler: ")));
        assert_eq!(find_block(&format!("swrc 0.4.9\n{b}[nvn] rendering\n")), Some(b.trim_end()));
        assert_eq!(find_block("no block"), None);
        let empty = block(&Facts::default());
        assert!(empty.contains("Graphics: none found through Vulkan") && empty.contains("Memory: unknown") && empty.contains("Display: refresh rate unknown"), "{empty}");
    }

    #[test]
    fn home_is_a_tilde_and_names_go() {
        assert_eq!(tilde_with(r"C:\Users\Robin\Homeport Games\Kirby", Some(r"C:\Users\Robin"), Some("Robin")), r"~\Homeport Games\Kirby");
        assert_eq!(tilde_with(r"c:\users\robin", Some(r"C:\Users\Robin\"), Some("Robin")), "~");
        assert_eq!(tilde_with("/home/deck/Games", Some("/home/deck"), Some("deck")), "~/Games");
        // Another home folder's name, not this one's ("/home/decker").
        assert_eq!(tilde_with("/home/decker/Games", Some("/home/deck"), None), "/home/decker/Games");
        // Not under home, but the name in it.
        assert_eq!(tilde_with(r"D:\Robin\Games", Some(r"C:\Users\Robin"), Some("Robin")), r"D:\<user>\Games");
        assert_eq!(tilde_with(r"D:\Robins Games", Some(r"C:\Users\Robin"), Some("Robin")), r"D:\Robins Games");
    }

    #[test]
    fn the_used_card_is_the_first_discrete_one() {
        let g = |kind| Gpu { name: format!("{kind:?}"), kind, ..Default::default() };
        let mut l = vec![g(GpuKind::Other), g(GpuKind::Integrated), g(GpuKind::Discrete), g(GpuKind::Discrete)];
        mark_used(&mut l);
        assert_eq!(l.iter().map(|g| g.used).collect::<Vec<_>>(), [false, false, true, false]);
        let mut l = vec![g(GpuKind::Other), g(GpuKind::Integrated)];
        mark_used(&mut l);
        assert!(l[1].used && !l[0].used);
        mark_used(&mut []);
    }

    #[test]
    fn windows_name_and_build() {
        let reg = "\r\nHKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\r\n    CurrentBuildNumber    REG_SZ    26100\r\n    DisplayVersion    REG_SZ    24H2\r\n    ProductName    REG_SZ    Windows 10 Pro\r\n    UBR    REG_DWORD    0xa2d\r\n";
        assert_eq!(windows_os_from(reg), "Windows 11 Pro 24H2 (build 26100.2605)");
        let old = "    CurrentBuildNumber    REG_SZ    19045\r\n    ProductName    REG_SZ    Windows 10 Home\r\n    ReleaseId    REG_SZ    2009\r\n";
        assert_eq!(windows_os_from(old), "Windows 10 Home 2009 (build 19045)");
    }

    #[test]
    fn linux_names_a_deck_and_its_mode() {
        let rel = "NAME=\"SteamOS\"\nPRETTY_NAME=\"SteamOS\"\nVERSION_ID=3.6.20\nID=steamos\n";
        assert_eq!(linux_os(rel, "6.5.0-valve22-1-neptune", "Galileo", "Galileo", "gamescope", false), "SteamOS 3.6.20 (Linux 6.5.0-valve22-1-neptune), Steam Deck OLED, Game Mode");
        assert_eq!(linux_os(rel, "6.1.52", "Jupiter", "Jupiter", "KDE", false), "SteamOS 3.6.20 (Linux 6.1.52), Steam Deck LCD, Desktop Mode");
        let ubuntu = "PRETTY_NAME=\"Ubuntu 24.04.1 LTS\"\nVERSION_ID=\"24.04\"\n";
        assert_eq!(linux_os(ubuntu, "6.8.0", "X570 AORUS ELITE", "To Be Filled By O.E.M.", "GNOME", false), "Ubuntu 24.04.1 LTS (Linux 6.8.0)");
        assert_eq!(linux_os("", "", "", "ROG Ally RC71L", "", true), "Linux, ROG Ally RC71L, Game Mode");
    }

    #[test]
    fn linux_cores_and_refresh() {
        let two_threads_a_core = "processor\t: 0\nphysical id\t: 0\ncore id\t\t: 0\n\nprocessor\t: 1\nphysical id\t: 0\ncore id\t\t: 0\n\nprocessor\t: 2\nphysical id\t: 0\ncore id\t\t: 1\n\n";
        assert_eq!(linux_cores(two_threads_a_core), Some(2));
        assert_eq!(linux_cores("processor : 0\n"), None);
        let x = "Screen 0: minimum 16 x 16\nXWAYLAND0 connected 1280x800+0+0\n   1280x800      59.99*+  40.00\n";
        assert_eq!(xrandr_rate(x), Some(60));
        assert_eq!(xrandr_rate("nothing"), None);
    }

    #[test]
    fn linux_drive_kinds() {
        let info = "22 1 0:21 / / rw - btrfs /dev/nvme0n1p2 rw\n40 22 179:1 / /run/media/deck/SD\\040Card rw - ext4 /dev/mmcblk0p1 rw\n41 22 0:50 / /mnt/nas rw - nfs4 nas:/games rw\n";
        assert_eq!(mount_of(info, "/home/deck/Games"), Some(("btrfs".into(), "/dev/nvme0n1p2".into())));
        assert_eq!(mount_of(info, "/run/media/deck/SD Card/Homeport"), Some(("ext4".into(), "/dev/mmcblk0p1".into())));
        assert_eq!(mount_of(info, "/mnt/nas/x"), Some(("nfs4".into(), "nas:/games".into())));
        assert_eq!(linux_kind("nfs4", None), "network drive (nfs4)");
        assert_eq!(linux_kind("ext4", Some(("mmcblk0", Some(false), true, false))), "SD card, ext4");
        assert_eq!(linux_kind("btrfs", Some(("nvme0n1", Some(false), false, false))), "SSD, NVMe, btrfs");
        assert_eq!(linux_kind("ext4", Some(("sdb", Some(true), false, true))), "hard disk, USB, ext4");
        assert_eq!(kind_words(Some(false), Some("NVMe")), "SSD, NVMe");
        assert_eq!(kind_words(Some(true), Some("SD card")), "SD card");
        assert_eq!(kind_words(None, None), "drive");
    }

    #[test]
    fn this_computer_fills_in() {
        let f = here("0.4.9", Some(&std::env::temp_dir()));
        assert!(f.threads > 0 && f.memory.is_some_and(|(t, free)| t > 0 && free <= t), "{f:?}");
        assert!(f.drive.as_ref().is_some_and(|d| d.total.is_some()), "{f:?}");
        assert!(!f.os.is_empty());
        let home = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).unwrap_or_default();
        if home.len() >= 3 {
            assert!(!block(&f).contains(&home), "home folder in\n{}", block(&f));
        }
    }
}
