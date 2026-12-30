//! Services the Nintendo SDK opens while a retail title starts, and that
//! homebrew rarely touches: logging (`lm`), fatal errors (`fatal:u`), the
//! system shared fonts (`pl:u`), user accounts (`acc:u0`/`acc:u1`), network
//! state (`nifm:u`, always offline), parental controls (`pctl*`), play
//! reports (`prepo:*`), add-on content (`aoc:u`), friends (`friend:*`),
//! battery state (`psm`), error reports (`erpt:c`) and random numbers
//! (`csrng`), plus TLS (`ssl`), always offline. Local wireless (`ldn:u`) and
//! sockets (`bsd:*`) are registered here and live in `ldn.rs` / `bsd.rs`.
//!
//! Behaviour is that of a console with one local user, no network, no
//! parental restrictions and no add-on content.

use super::{Ctx, Reply, Service, unknown, write_out};
use crate::ipc::Request;
use crate::kernel::{Event, Object, SharedMemory};
use std::path::PathBuf;
use std::sync::Arc;

fn event() -> Object {
    Object::Event(Arc::new(Event::default()))
}

/// A reply with eight zero bytes of output: callers that read a bool, count
/// or ID from a command these services merely acknowledge get zero.
fn ok_zero() -> Reply {
    Reply::ok().u64(0)
}

/// A service whose commands all succeed with zero output (play reports,
/// friends, error reports...). `events` lists commands that return an event.
pub struct Acknowledge {
    pub name: &'static str,
    pub events: &'static [u32],
}

impl Service for Acknowledge {
    fn name(&self) -> &str {
        self.name
    }
    fn call(&mut self, _ctx: &mut Ctx, req: &Request) -> Reply {
        let mut r = ok_zero();
        if self.events.contains(&req.cmd) {
            r.copy.push(event());
        }
        r
    }
}

/// Formats a result code as the console shows it (2XXX-YYYY).
pub fn error_code(result: u32) -> String {
    format!("2{:03}-{:04}", result & 0x1FF, (result >> 9) & 0x1FFF)
}

// ---------------------------------------------------------------- btm:u

/// Bluetooth LE for applications (`btm:u`), with no device ever found:
/// Pokémon Scarlet and Violet open it at start for the Poké Ball Plus and
/// GO Plus +, and nn::btm aborts when GetCore hands back no IBtmUserCore,
/// or when an Acquire*Event command says it failed (its bool is 0). Command
/// numbers from libnx (btmu.c); the abort from PokeV-Recomp's history (MIT).
struct Btm {
    name: &'static str,
}

impl Service for Btm {
    fn name(&self) -> &str {
        self.name
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match (self.name, req.cmd) {
            // GetCore -> IBtmUserCore
            ("btm:u", 0) => Reply::ok().move_service(Box::new(Btm { name: "IBtmUserCore" })),
            // AcquireBle{Scan,Connection,Pairing,ServiceDiscovery,MtuConfig}Event
            // -> (bool success, event)
            ("IBtmUserCore", 0 | 17 | 21 | 26 | 33) => {
                let mut r = Reply::ok().u32(1);
                r.copy.push(event());
                r
            }
            // Scans start and stop, lists are empty, nothing is paired.
            ("IBtmUserCore", _) => ok_zero(),
            (n, c) => unknown(ctx, n, c),
        }
    }
}

// ---------------------------------------------------------------- lm

pub struct Lm;

impl Service for Lm {
    fn name(&self) -> &str {
        "lm"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // OpenLogger(pid) -> ILogger
            0 => Reply::ok().move_service(Box::new(Logger)),
            c => unknown(ctx, "lm", c),
        }
    }
}

struct Logger;

impl Service for Logger {
    fn name(&self) -> &str {
        "lm ILogger"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // Log(packet)
            0 => {
                if let Some(b) = req.in_buffer(0)
                    && let Ok(bytes) = ctx.mem.read_vec(b.addr, b.size as usize)
                    && let Some(text) = log_packet_text(&bytes)
                {
                    for line in text.lines().filter(|l| !l.trim().is_empty()) {
                        ctx.log.push(format!("[lm] {line}"));
                    }
                }
                Reply::ok()
            }
            // SetDestination
            1 => Reply::ok(),
            c => unknown(ctx, "lm ILogger", c),
        }
    }
}

/// Extracts the text of an `nn::diag` log packet: a 0x18-byte header (with
/// the payload size at 0x14), then chunks of (key, ULEB128 length, data);
/// key 2 is the message text.
pub fn log_packet_text(b: &[u8]) -> Option<String> {
    let size = u32::from_le_bytes(b.get(0x14..0x18)?.try_into().ok()?) as usize;
    let payload = b.get(0x18..(0x18 + size).min(b.len()))?;
    let mut p = 0;
    let mut text = String::new();
    while p < payload.len() {
        let key = payload[p];
        p += 1;
        let mut len = 0usize;
        let mut shift = 0;
        loop {
            let byte = *payload.get(p)?;
            p += 1;
            len |= ((byte & 0x7F) as usize) << shift;
            shift += 7;
            if byte & 0x80 == 0 || shift > 28 {
                break;
            }
        }
        let data = payload.get(p..p + len)?;
        p += len;
        if key == 2 {
            text.push_str(&String::from_utf8_lossy(data));
        }
    }
    (!text.is_empty()).then_some(text)
}

// ---------------------------------------------------------------- fatal:u

pub struct Fatal;

impl Service for Fatal {
    fn name(&self) -> &str {
        "fatal:u"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // ThrowFatal / ThrowFatalWithPolicy / ThrowFatalWithCpuContext(result, ...)
            0..=2 => {
                let result = req.arg_u32(0);
                ctx.fatal = Some(format!("the program reported fatal error {} (0x{result:x})", error_code(result)));
                Reply::ok()
            }
            c => unknown(ctx, "fatal:u", c),
        }
    }
}

// ---------------------------------------------------------------- pl:u

/// Shared font files, in font-type order, as dumped from a console's system
/// font archives (`nn::pl` font types 0-5).
pub const SHARED_FONTS: [&str; 6] = [
    "nintendo_udsg-r_std_003.bfttf",
    "nintendo_udsg-r_org_zh-cn_003.bfttf",
    "nintendo_udsg-r_ext_zh-cn_003.bfttf",
    "nintendo_udjxh-db_zh-tw_003.bfttf",
    "nintendo_udsg-r_ko_003.bfttf",
    "nintendo_ext_003.bfttf",
];
pub const SHARED_FONT_MEMORY_SIZE: u64 = 0x110_0000;

/// The shared font memory: the fonts back to back, each an 8-byte BFTTF
/// header followed by the font decrypted to plain TrueType, as the console
/// loads them (titles and homebrew hand that data to their font engines).
/// A BFTTF's words are XORed with a key; the first header word is
/// BFTTF_MAGIC ^ key.
pub struct SharedFonts {
    pub memory: Vec<u8>,
    /// (offset of the font data, size) per font type; size 0 when missing.
    pub regions: [(u32, u32); 6],
}

impl SharedFonts {
    /// Loads the fonts present in `dir`; missing files leave empty fonts.
    pub fn load(dir: Option<&std::path::Path>) -> SharedFonts {
        let mut memory = Vec::new();
        let mut regions = [(0, 0); 6];
        for (i, name) in SHARED_FONTS.iter().enumerate() {
            let Some(bytes) = dir.and_then(|d| std::fs::read(d.join(name)).ok()) else {
                continue;
            };
            if bytes.len() < 8 || memory.len() + bytes.len() > SHARED_FONT_MEMORY_SIZE as usize {
                continue;
            }
            regions[i] = ((memory.len() + 8) as u32, (bytes.len() - 8) as u32);
            memory.extend_from_slice(&decrypt_bfttf(&bytes));
        }
        SharedFonts { memory, regions }
    }
    pub fn any(&self) -> bool {
        self.regions.iter().any(|r| r.1 > 0)
    }
}

/// Decrypted first header word of every BFTTF.
pub const BFTTF_MAGIC: u32 = 0x1802_9A7F;

/// Decrypts a BFTTF's data words in place, keeping its 8-byte header.
pub fn decrypt_bfttf(bytes: &[u8]) -> Vec<u8> {
    let mut out = bytes.to_vec();
    // Shorter than its header (a damaged font file): as it is, not a panic.
    let Some(h) = bytes.get(..4).filter(|_| bytes.len() >= 8) else { return out };
    let key = u32::from_le_bytes(h.try_into().unwrap()) ^ BFTTF_MAGIC;
    for w in out[8..].as_chunks_mut::<4>().0 {
        *w = (u32::from_le_bytes(*w) ^ key).to_le_bytes();
    }
    out
}

pub struct Pl {
    pub fonts: Arc<SharedFonts>,
}

impl Service for Pl {
    fn name(&self) -> &str {
        "pl:u"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        let ty = (req.arg_u32(0) as usize).min(5);
        match req.cmd {
            // RequestLoad(type)
            0 => Reply::ok(),
            // GetLoadState(type) -> 1 (loaded)
            1 => Reply::ok().u32(1),
            // GetSize(type) / GetSharedMemoryAddressOffset(type)
            2 => Reply::ok().u32(self.fonts.regions[ty].1),
            3 => Reply::ok().u32(self.fonts.regions[ty].0),
            // GetSharedMemoryNativeHandle
            4 => {
                if !self.fonts.any() {
                    ctx.log
                        .push("[swrc] pl:u: no shared fonts (dump the .bfttf files from your console and pass --shared-fonts)".into());
                }
                let mut r = Reply::ok();
                r.copy.push(SharedMemory::object(SHARED_FONT_MEMORY_SIZE, self.fonts.memory.clone()));
                r
            }
            // GetSharedFontInOrderOfPriority(language) -> (loaded, count); types, offsets, sizes
            5 => {
                let words = |f: &dyn Fn(usize) -> u32| -> Vec<u8> { (0..6).flat_map(|i| f(i).to_le_bytes()).collect() };
                let _ = write_out(ctx, req, 0, &words(&|i| i as u32));
                let _ = write_out(ctx, req, 1, &words(&|i| self.fonts.regions[i].0));
                let _ = write_out(ctx, req, 2, &words(&|i| self.fonts.regions[i].1));
                Reply::ok().u32(1).u32(6)
            }
            c => unknown(ctx, "pl:u", c),
        }
    }
}

// ---------------------------------------------------------------- acc

/// The first local user (every save made before there were more).
pub const USER_ID: [u8; 16] = *b"swrc-local-user1";
pub const USER_NAME: &str = "Player";

/// A console user: an id that stays the same and a name (up to 32 bytes).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct User {
    pub uid: [u8; 16],
    pub name: String,
    /// The user's picture (a JPEG; empty: the plain default one).
    pub picture: std::sync::Arc<Vec<u8>>,
    /// The profile's colour (0RGB) and character look (swrc-profiles
    /// avatar.rs), for the Mii made from it (services::mii).
    pub colour: u32,
    pub look: u32,
}

/// The id of local user `n` (1-based): "swrc-local-user1", ...2 and so on
/// (from 10 the number takes the last two characters).
pub fn user_id(n: usize) -> [u8; 16] {
    let mut id = *b"swrc-local-user1";
    let digits = format!("{n}");
    let d = digits.as_bytes();
    id[16 - d.len()..].copy_from_slice(d);
    id
}

struct Users {
    list: Vec<User>,
    current: usize,
}

static USERS: std::sync::RwLock<Option<Users>> = std::sync::RwLock::new(None);

/// Sets the console's users and who is playing (the host, before the game
/// starts). Without this there is one, "Player".
pub fn set_users(list: Vec<User>, current: usize) {
    if list.is_empty() {
        return;
    }
    let current = current.min(list.len() - 1);
    *USERS.write().unwrap_or_else(|e| e.into_inner()) = Some(Users { list, current });
}

/// The console's users.
pub fn users() -> Vec<User> {
    USERS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|u| u.list.clone())
        .unwrap_or_else(|| {
            vec![User {
                uid: USER_ID,
                name: USER_NAME.to_string(),
                picture: Default::default(),
                colour: 0x3c78dc,
                look: 0,
            }]
        })
}

/// The user playing (chosen at start).
pub fn current_user() -> [u8; 16] {
    USERS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|u| u.list[u.current].uid)
        .unwrap_or(USER_ID)
}

fn profile_base(user: &User) -> Vec<u8> {
    let mut b = vec![0u8; 0x38];
    b[..16].copy_from_slice(&user.uid);
    let name = user.name.as_bytes();
    let n = name.len().min(32);
    b[0x18..0x18 + n].copy_from_slice(&name[..n]);
    b
}

pub struct Acc {
    pub name: &'static str,
}

impl Service for Acc {
    fn name(&self) -> &str {
        self.name
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        let users = users();
        let asked = users.iter().find(|u| req.args.get(..16) == Some(&u.uid[..])).cloned();
        match req.cmd {
            // GetUserCount
            0 => Reply::ok().u32(users.len() as u32),
            // GetUserExistence(uid)
            1 => {
                if asked.is_none() {
                    ctx.log.push(format!(
                        "[swrc] acc: the game asked about a user that isn't here ({:02x?})",
                        req.args.get(..16).unwrap_or(&[])
                    ));
                }
                Reply::ok().u32(asked.is_some() as u32)
            }
            // ListAllUsers / ListQualifiedUsers: everyone; ListOpenUsers /
            // ListOpenContextStoredUsers: the one playing.
            2 | 3 | 131 | 141 => {
                let mut list = vec![0u8; 16 * 8];
                if req.cmd == 131 && !crate::quirks::lists_stored_users(ctx.program_id) {
                    let _ = write_out(ctx, req, 0, &list);
                    return Reply::ok();
                }
                if matches!(req.cmd, 2 | 141) {
                    for (i, u) in users.iter().take(8).enumerate() {
                        list[16 * i..16 * i + 16].copy_from_slice(&u.uid);
                    }
                } else {
                    list[..16].copy_from_slice(&current_user());
                }
                let _ = write_out(ctx, req, 0, &list);
                Reply::ok()
            }
            // GetLastOpenedUser / TrySelectUserWithoutInteraction
            4 | 51 => Reply::ok().with_data(&current_user()),
            // GetProfile(uid) -> IProfile
            5 => match asked {
                Some(user) => Reply::ok().move_service(Box::new(Profile { user })),
                // acc's ResultUserNotFound (124/100).
                None => Reply::err(124 | (100 << 9)),
            },
            // IsUserRegistrationRequestPermitted / IsUserAccountSwitchLocked
            50 | 150 => Reply::ok().u32(0),
            // InitializeApplicationInfoV0 / InitializeApplicationInfo / ...Restricted
            100 | 140 | 160 => Reply::ok(),
            // GetBaasAccountManagerForApplication(uid); LoadOpenContext(uid),
            // the same for a user 131 lists (nn::account::PopOpenUsers)
            101 | 130 => Reply::ok().move_service(Box::new(NetworkAccount)),
            // StoreSaveDataThumbnail / ClearSaveDataThumbnail
            110 | 111 => Reply::ok(),
            c => unknown(ctx, self.name, c),
        }
    }
}

/// The network service account (BAAS) of the current user. The ID token
/// is what Homeport's online server checks (swrc_profiles::online_id).
struct NetworkAccount;

impl NetworkAccount {
    /// A stable 64-bit account ID for the current user (FNV-1a of its uid).
    fn account_id() -> u64 {
        // OpenCourse World knows the player by the token in the WebSocket
        // handshake, not by this ID: its console client answers one fixed ID
        // for everyone, and the game's Course World only finds "me" (Maker
        // ID, the Maker avatar already made) when it gets that same ID.
        if super::ocw::active().is_some() {
            return super::ocw::ACCOUNT_ID;
        }
        current_user().iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3))
    }

    /// The ID token handed to the game (a JWT on a console). Homeport gives
    /// `SWRC_ONLINE_PLAYER` (a secret of this player's computers for this
    /// server) and `SWRC_ONLINE_KEY` (the invite's key).
    fn id_token() -> Vec<u8> {
        // OpenCourse World: no ID token at all, as its console client leaves it.
        if super::ocw::active().is_some() {
            return Vec::new();
        }
        let var = |k: &str| std::env::var(k).ok().map(|v| v.trim().to_owned()).unwrap_or_default();
        online_token(Self::account_id(), &var("SWRC_ONLINE_PLAYER"), &var("SWRC_ONLINE_KEY")).text().into_bytes()
    }
}

/// The token of `account`: its proof is an HMAC of the account number with
/// the player's secret, so it's another one for every profile.
fn online_token(account: u64, player: &str, key: &str) -> swrc_profiles::online_id::Token {
    let (mut proof, mut invite) = (String::new(), String::new());
    if !player.is_empty() {
        let k = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, player.as_bytes());
        proof = ring::hmac::sign(&k, format!("homeport account {account:016x}").as_bytes()).as_ref().iter().map(|b| format!("{b:02x}")).collect();
        if swrc_profiles::online_id::valid_key(key) {
            invite = key.to_owned();
        }
    }
    swrc_profiles::online_id::Token { account, proof, key: invite }
}

impl Service for NetworkAccount {
    fn name(&self) -> &str {
        "acc IManagerForApplication"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // CheckAvailability: the account may use the network.
            0 => Reply::ok(),
            // GetAccountId
            1 => Reply::ok().u64(Self::account_id()),
            // EnsureIdTokenCacheAsync -> IAsyncContext (done at once)
            2 => Reply::ok().move_service(Box::new(AsyncDone)),
            // LoadIdTokenCache(out buffer) -> size (4 on newer firmware)
            3 | 4 => {
                let token = Self::id_token();
                match write_out(ctx, req, 0, &token) {
                    Ok(n) => Reply::ok().u32(n as u32),
                    Err(e) => Reply::err(e),
                }
            }
            // GetNintendoAccountUserResourceCacheForApplication and the
            // like: acknowledged with zeros.
            _ => ok_zero(),
        }
    }
}

/// The current user's network account ID.
pub fn network_account_id() -> u64 {
    NetworkAccount::account_id()
}

/// An `IAsyncContext` whose work is already finished, successfully.
struct AsyncDone;

impl Service for AsyncDone {
    fn name(&self) -> &str {
        "acc IAsyncContext"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // GetSystemEvent: already signalled.
            0 => {
                let e = Arc::new(Event::default());
                e.signal();
                let mut r = Reply::ok();
                r.copy.push(Object::Event(e));
                r
            }
            // Cancel
            1 => Reply::ok(),
            // HasDone
            2 => Reply::ok().u32(1),
            // GetResult
            3 => Reply::ok(),
            c => unknown(ctx, "acc IAsyncContext", c),
        }
    }
}

struct Profile {
    user: User,
}

/// The user's profile picture: an original plain avatar (assets/profile.jpg).
const PROFILE_IMAGE: &[u8] = include_bytes!("../../assets/profile.jpg");

impl Profile {
    fn picture(&self) -> &[u8] {
        if self.user.picture.is_empty() { PROFILE_IMAGE } else { &self.user.picture }
    }
}

impl Service for Profile {
    fn name(&self) -> &str {
        "acc IProfile"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // Get -> ProfileBase, and UserData into the buffer
            0 => {
                let _ = write_out(ctx, req, 0, &[0u8; 0x80]);
                Reply::ok().with_data(&profile_base(&self.user))
            }
            // GetBase -> ProfileBase
            1 => Reply::ok().with_data(&profile_base(&self.user)),
            // GetImageSize / LoadImage (into the out buffer): every console
            // user has a 256x256 JPEG; games decode it (Animal Crossing's
            // libjpeg gave up on an empty one and longjmp'd out).
            10 => Reply::ok().u32(self.picture().len() as u32),
            11 => {
                let picture = self.user.picture.clone();
                let n = write_out(ctx, req, 0, if picture.is_empty() { PROFILE_IMAGE } else { &picture }).unwrap_or(0);
                Reply::ok().u32(n as u32)
            }
            c => unknown(ctx, "acc IProfile", c),
        }
    }
}

// ---------------------------------------------------------------- nifm

/// 2110-1100, "request failed, network not available" (module 110 is nifm):
/// what a console with no usable network answers.
pub const NOT_CONNECTED: u32 = 110 | (1100 << 9);

pub struct Nifm;

impl Service for Nifm {
    fn name(&self) -> &str {
        "nifm:u"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // CreateGeneralServiceOld / CreateGeneralService(pid)
            4 | 5 => Reply::ok().move_service(Box::new(NifmGeneral)),
            c => unknown(ctx, "nifm:u", c),
        }
    }
}

struct NifmGeneral;

impl Service for NifmGeneral {
    fn name(&self) -> &str {
        "nifm IGeneralService"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // GetClientId
            1 => {
                let _ = write_out(ctx, req, 0, &1u32.to_le_bytes());
                Reply::ok()
            }
            // CreateRequest(requirement preset) -> IRequest
            4 => Reply::ok().move_service(Box::new(NifmRequest::default())),
            // Online (work in progress, SWRC_NIFM_ONLINE=1): connected by
            // wire, with this machine's address.
            // GetCurrentIpAddress
            12 if online() => Reply::ok().u32(u32::from_ne_bytes(local_ipv4().octets())),
            // GetCurrentNetworkProfile: a wired profile (all defaults).
            5 if online() => {
                let profile = [0u8; 0x117];
                match write_out(ctx, req, 0, &profile) {
                    Ok(_) => Reply::ok(),
                    Err(e) => Reply::err(e),
                }
            }
            // GetCurrentIpConfigInfo: automatic address and DNS.
            15 if online() => {
                let ip = local_ipv4().octets();
                let mut d = vec![1u8];
                d.extend_from_slice(&ip);
                d.extend_from_slice(&[255, 255, 255, 0]);
                d.extend_from_slice(&[ip[0], ip[1], ip[2], 1]);
                d.push(1);
                d.extend_from_slice(&[1, 1, 1, 1, 8, 8, 8, 8]);
                Reply::ok().with_data(&d)
            }
            // GetInternetConnectionStatus: wired, full strength, connected.
            18 if online() => Reply::ok().with_data(&[2, 3, 4, 0]),
            20..=23 if online() => Reply::ok().u32(1),
            // GetCurrentNetworkProfile / GetCurrentIpAddress / GetCurrentIpConfigInfo / GetInternetConnectionStatus
            5 | 12 | 15 | 18 => Reply::err(NOT_CONNECTED),
            // IsWirelessCommunicationEnabled / IsEthernetCommunicationEnabled / IsAnyInternetRequestAccepted / IsAnyForegroundRequestAccepted
            20..=23 => Reply::ok().u32(0),
            c if ctx.lenient => unknown(ctx, "nifm IGeneralService", c),
            _ => ok_zero(),
        }
    }
}

/// Online play's name and push services.
pub fn register_online(r: &mut super::Registry) {
    for name in ["nsd:u", "nsd:a"] {
        r.register(name, move || Box::new(super::online::Nsd { name }));
    }
    r.register("sfdnsres", || Box::new(super::online::Sfdnsres));
    r.register("npns:u", || Box::new(super::online::Npns::new()));
}

/// Online play's bring-up: the network reads as connected
/// (`SWRC_NIFM_ONLINE=1`), or OpenCourse World mode is on (Super Mario
/// Maker 2 only, `ocw.rs`). Off by default: games see no network.
pub fn online() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("SWRC_NIFM_ONLINE").is_ok_and(|v| v.trim() == "1")) || super::ocw::active().is_some()
}

/// This machine's address on its network: the one its sockets use when one
/// is set (`SWRC_LDN_IP` or the network settings file, so the addresses the
/// game hands out are ones it can be reached on), else the route out (no
/// packet sent).
fn local_ipv4() -> std::net::Ipv4Addr {
    static SET: std::sync::OnceLock<Option<std::net::Ipv4Addr>> = std::sync::OnceLock::new();
    if let Some(ip) = *SET.get_or_init(|| crate::net::NetSettings::from_env().ip) {
        return ip;
    }
    // Online play: the address towards the server (over a VPN such as
    // Tailscale, that network's); else the default route's.
    let towards = std::env::var("SWRC_ONLINE_SERVER")
        .ok()
        .and_then(|v| v.trim().parse::<std::net::Ipv4Addr>().ok())
        .filter(|ip| !ip.is_loopback() && !ip.is_unspecified())
        .map(|ip| std::net::SocketAddr::from((ip, 9)))
        .unwrap_or_else(|| "192.0.2.1:9".parse().unwrap());
    std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| {
            s.connect(towards)?;
            s.local_addr()
        })
        .ok()
        .and_then(|a| match a.ip() {
            std::net::IpAddr::V4(v4) => Some(v4),
            _ => None,
        })
        .unwrap_or(std::net::Ipv4Addr::LOCALHOST)
}

/// A network request on a console with no usable network: it is never
/// accepted. Submitting it completes at once (the state-change events fire)
/// with state Free and the result "network not available", which is how
/// `nn::nifm::SubmitNetworkRequestAndWait` callers learn they are offline.
#[derive(Default)]
struct NifmRequest {
    events: [Arc<Event>; 2],
}

impl Service for NifmRequest {
    fn name(&self) -> &str {
        "nifm IRequest"
    }
    fn call(&mut self, _ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // GetRequestState: Accepted when online, else Free.
            0 => Reply::ok().u32(if online() { 3 } else { 1 }),
            // GetResult
            1 if online() => Reply::ok(),
            1 => Reply::err(NOT_CONNECTED),
            // GetSystemEventReadableHandles -> two events
            2 => {
                let mut r = Reply::ok();
                for e in &self.events {
                    r.copy.push(Object::Event(e.clone()));
                }
                r
            }
            // Submit: rejected straight away.
            4 => {
                for e in &self.events {
                    e.signal();
                }
                Reply::ok()
            }
            // GetAppletInfo(theme colour, buffer) -> (applet ID, mode,
            // size): offline there is no applet to show.
            21 if !online() => applet_info_offline(),
            // Cancel and the requirement setters.
            _ => Reply::ok(),
        }
    }
}

/// nifm IRequest GetAppletInfo with no network: fails with "network not
/// available", so nn::nifm makes no applet. Success with no values (the old
/// answer) left the reply buffer's leftover word 0x49434653 ("SFCI") as the
/// applet ID, and a library applet was created with it on every check;
/// games never close those, so the SDK's table of eight library applet
/// handles filled up and the ninth check stopped the game (nn::applet
/// assertion, svcBreak): Groove Coaster's Records screen, Kingdom Hearts'
/// Cloud Version question, Mario Tennis Aces' Online Play. Answering like
/// Ryujinx (success, the error viewer 0xE, mode 0, size 0) is no better:
/// Tennis creates the applet without starting or closing it, and stopped
/// at the ninth just the same. Online (`online()`, OpenCourse World
/// included) keeps the success answer.
fn applet_info_offline() -> Reply {
    Reply::err(NOT_CONNECTED)
}

// ---------------------------------------------------------------- pctl

pub struct Pctl {
    pub name: &'static str,
}

impl Service for Pctl {
    fn name(&self) -> &str {
        self.name
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // CreateService(pid) / CreateServiceWithoutInitialize(pid)
            0 | 1 => Reply::ok().move_service(Box::new(ParentalControl)),
            c => unknown(ctx, self.name, c),
        }
    }
}

struct ParentalControl;

impl Service for ParentalControl {
    fn name(&self) -> &str {
        "pctl IParentalControlService"
    }
    fn call(&mut self, _ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // IsStereoVisionPermitted
            1065 => Reply::ok().u32(1),
            // GetPinCodeChangedEvent / GetUnlinkedEvent / GetSynchronizationEvent...
            1432 | 1456 | 1473 => {
                let mut r = ok_zero();
                r.copy.push(event());
                r
            }
            // Everything is permitted: checks and confirmations succeed and
            // queries (IsRestrictionEnabled, GetSafetyLevel...) read 0.
            _ => ok_zero(),
        }
    }
}

// ---------------------------------------------------------------- ngc:u

/// The profanity filter (nn::ngc, newer SDKs: Animal Crossing 3.0.x checks
/// names and messages with it). Nothing is filtered: every word passes and
/// masked text comes back as it went in.
pub struct Ngc;

impl Service for Ngc {
    fn name(&self) -> &str {
        "ngc:u"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // GetContentVersion -> u32
            0 => Reply::ok().u32(1),
            // Check(flags, text) -> u32 mask of the patterns hit: none
            1 => Reply::ok().u32(0),
            // Mask(flags, text in) -> (u32 words masked, text out): the same text
            2 => {
                let text = match req.in_buffer(0) {
                    Some(b) => match ctx.mem.read_vec(b.addr, b.size as usize) {
                        Ok(v) => v,
                        Err(e) => return Reply::err(e),
                    },
                    None => Vec::new(),
                };
                match write_out(ctx, req, 0, &text) {
                    Ok(_) => Reply::ok().u32(0),
                    Err(e) => Reply::err(e),
                }
            }
            // Reload
            3 => Reply::ok(),
            c => unknown(ctx, "ngc:u", c),
        }
    }
}

// ---------------------------------------------------------------- aoc:u

/// Add-on content: the DLC found beside the game (services::dlc_files).
pub struct Aoc {
    pub ids: Arc<Vec<u64>>,
}

impl Aoc {
    /// The game's DLC indices (content ID - base ID).
    fn indices(&self, program_id: u64) -> Vec<u32> {
        let base = program_id.wrapping_add(0x1000);
        self.ids
            .iter()
            .filter(|id| **id > base && **id - base < 0x1000)
            .map(|id| (id - base) as u32)
            .collect()
    }
}

impl Service for Aoc {
    fn name(&self) -> &str {
        "aoc:u"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // CountAddOnContent(ByApplicationId)
            0 | 2 => Reply::ok().u32(self.indices(ctx.program_id).len() as u32),
            // ListAddOnContent(ByApplicationId)(offset, count) -> u32 indices
            1 | 3 => {
                let all = self.indices(ctx.program_id);
                let (offset, count) = (req.arg_u32(0) as usize, req.arg_u32(4) as usize);
                let list: Vec<u32> = all.into_iter().skip(offset).take(count).collect();
                if let Some(b) = req.out_buffer(0) {
                    let bytes: Vec<u8> = list.iter().take(b.size as usize / 4).flat_map(|i| i.to_le_bytes()).collect();
                    if let Err(e) = ctx.mem.write(b.addr, &bytes) {
                        return Reply::err(e);
                    }
                }
                Reply::ok().u32(list.len() as u32)
            }
            // GetAddOnContentBaseId(ByApplicationId)
            4 | 5 => Reply::ok().u64(ctx.program_id.wrapping_add(0x1000)),
            // PrepareAddOnContent(ByApplicationId)
            6 | 7 => Reply::ok(),
            // NotifyMountAddOnContent / NotifyUnmountAddOnContent /
            // CheckAddOnContentMountStatus (newer SDKs): nothing to track.
            11 | 12 | 50 => Reply::ok(),
            // GetAddOnContentListChangedEvent(WithProcessId)
            8 | 10 => {
                let mut r = Reply::ok();
                r.copy.push(event());
                r
            }
            // CreateEcPurchasedEventManager / CreatePermanentEcPurchasedEventManager
            100 | 101 => Reply::ok().move_service(Box::new(Acknowledge {
                name: "aoc IPurchaseEventManager",
                events: &[2],
            })),
            c => unknown(ctx, "aoc:u", c),
        }
    }
}

// ---------------------------------------------------------------- friend

pub struct Friend {
    pub name: &'static str,
}

impl Service for Friend {
    fn name(&self) -> &str {
        self.name
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // CreateFriendService
            0 => Reply::ok().move_service(Box::new(FriendService {
                completes: crate::quirks::completes_friend_calls(ctx.program_id),
                seen: Default::default(),
                done: None,
            })),
            // CreateNotificationService(uid)
            1 => Reply::ok().move_service(Box::new(Acknowledge {
                name: "friend INotificationService",
                events: &[0],
            })),
            // CreateDaemonSuspendSessionService
            2 => Reply::ok().move_service(Box::new(Acknowledge {
                name: "friend IDaemonSuspendSessionService",
                events: &[],
            })),
            c => unknown(ctx, self.name, c),
        }
    }
}

/// IFriendService: everything succeeds with zero output, except the play
/// history key, which online sessions (Pia) trade between players before
/// they record each other as "players you've met".
#[derive(Default)]
pub struct FriendService {
    seen: std::collections::HashSet<u32>,
    /// Signal `done` when the session closes.
    completes: bool,
    done: Option<Arc<Event>>,
}

impl Drop for FriendService {
    /// nn::friends makes each of its asynchronous calls on a session of its
    /// own, keeps the result, closes the session, and only then expects the
    /// event that tells the title it is done.
    fn drop(&mut self) {
        if self.completes
            && let Some(e) = &self.done
        {
            e.signal();
        }
    }
}

impl Service for FriendService {
    fn name(&self) -> &str {
        "friend IFriendService"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        if self.seen.insert(req.cmd) {
            ctx.log.push(format!("[swrc] friend IFriendService: command {}", req.cmd));
        }
        match req.cmd {
            // GetPlayHistoryRegistrationKey(bool local, uid) and the variant
            // with a network account id -> 0x40-byte key: u8 type 1, u8 key
            // index, padding, the account id, then bytes the console's
            // friends service would sign (never checked by the game).
            10700 | 10701 => {
                let mut key = [0u8; 0x40];
                key[0] = 1;
                let user = current_user();
                key[8..16].copy_from_slice(&user[..8]);
                key[16..32].copy_from_slice(&user);
                for (i, b) in key[32..].iter_mut().enumerate() {
                    *b = user[i % 16] ^ (0x5a + i as u8);
                }
                let _ = write_out(ctx, req, 0, &key);
                Reply::ok()
            }
            // GetCompletionEvent
            0 => {
                let e = self.done.get_or_insert_default().clone();
                let mut r = ok_zero();
                r.copy.push(Object::Event(e));
                r
            }
            _ => ok_zero(),
        }
    }
}

// ---------------------------------------------------------------- nim:eca

/// The eShop's web API for applications (nn::ec::ShopServiceAccessor), with
/// no shop behind it: an accessor is made, and each request ends at once
/// with an error. Civilization VII makes one at start; handed no object, it
/// crashed.
enum ShopService {
    AccessServerInterface,
    AccessServer,
    Accessor,
    Async,
}

impl Service for ShopService {
    fn name(&self) -> &str {
        match self {
            ShopService::AccessServerInterface => "nim:eca",
            ShopService::AccessServer => "nim IShopServiceAccessServer",
            ShopService::Accessor => "nim IShopServiceAccessor",
            ShopService::Async => "nim IShopServiceAsync",
        }
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match (&self, req.cmd) {
            // CreateServerInterface, and its newer form
            (ShopService::AccessServerInterface, 0 | 5) => Reply::ok().move_service(Box::new(ShopService::AccessServer)),
            // IsLargeResourceAvailable: no
            (ShopService::AccessServerInterface, 4) => ok_zero(),
            // CreateAccessorInterface
            (ShopService::AccessServer, 0) => Reply::ok().move_service(Box::new(ShopService::Accessor)),
            // CreateAsyncInterface -> the request and its completion event
            (ShopService::Accessor, 0) => {
                let e = Arc::new(Event::default());
                e.signal();
                let mut r = Reply::ok().move_service(Box::new(ShopService::Async));
                r.copy.push(Object::Event(e));
                r
            }
            // Cancel, Request, Prepare
            (ShopService::Async, 0 | 4 | 5) => Reply::ok(),
            // GetSize, Read: nim's "the server answered with an error",
            // which nn::ec looks up with GetErrorCode (none).
            (ShopService::Async, 1 | 2) => Reply::err(137 | (1453 << 9)),
            (ShopService::Async, 3) => ok_zero(),
            (_, c) => {
                let name = self.name().to_owned();
                unknown(ctx, &name, c)
            }
        }
    }
}

// ---------------------------------------------------------------- psm

pub struct Psm;

impl Service for Psm {
    fn name(&self) -> &str {
        "psm"
    }
    fn call(&mut self, _ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // GetBatteryChargePercentage -> 100
            0 => Reply::ok().u32(100),
            // GetChargerType -> 1 (charger connected)
            1 => Reply::ok().u32(1),
            // OpenSession -> IPsmSession (BindStateChangeEvent = 0)
            7 => Reply::ok().move_service(Box::new(Acknowledge {
                name: "psm IPsmSession",
                events: &[0],
            })),
            _ => ok_zero(),
        }
    }
}

// ---------------------------------------------------------------- csrng

pub struct Csrng;

impl Service for Csrng {
    fn name(&self) -> &str {
        "csrng"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // GenerateRandomBytes -> buffer
            0 => {
                let Some(b) = req.out_buffer(0) else {
                    return Reply::err(crate::result::INVALID_POINTER);
                };
                let bytes = random_bytes(b.size as usize);
                let _ = write_out(ctx, req, 0, &bytes);
                Reply::ok()
            }
            c => unknown(ctx, "csrng", c),
        }
    }
}

/// Bytes from the host's hashed randomness (std's per-process random keys).
fn random_bytes(n: usize) -> Vec<u8> {
    use std::hash::{BuildHasher, Hasher};
    // SWRC_SEED: a fixed stream (xorshift64*), continued across calls.
    if let Some(seed) = crate::envs::var("SWRC_SEED").and_then(|v| v.parse::<u64>().ok()) {
        static STATE: std::sync::Mutex<u64> = std::sync::Mutex::new(0);
        let mut st = STATE.lock().unwrap();
        if *st == 0 {
            *st = seed.wrapping_mul(0xD1B5_4A32_D192_ED03) | 1;
        }
        let mut out = Vec::with_capacity(n + 8);
        while out.len() < n {
            let mut x = *st;
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            *st = x;
            out.extend_from_slice(&x.wrapping_mul(0x2545_F491_4F6C_DD1D).to_le_bytes());
        }
        out.truncate(n);
        return out;
    }
    let state = std::collections::hash_map::RandomState::new();
    let mut out = Vec::with_capacity(n + 8);
    let mut i = 0u64;
    while out.len() < n {
        let mut h = state.build_hasher();
        h.write_u64(i);
        h.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
        );
        out.extend_from_slice(&h.finish().to_le_bytes());
        i += 1;
    }
    out.truncate(n);
    out
}

/// mm:u: clock requests for the multimedia engines (the movie decoder asks
/// for the video decoder's clock). Requests are granted: Initialize gives
/// an id, SetAndWait succeeds, Get reports the rate last set.
#[derive(Default)]
struct Mm {
    rate: u32,
}

impl Service for Mm {
    fn name(&self) -> &str {
        "mm:u"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // InitializeOld, FinalizeOld, Finalize
            0 | 1 | 5 => Reply::ok(),
            // SetAndWaitOld(module, rate, ...) / SetAndWait(id, rate, ...)
            2 | 6 => {
                self.rate = req.arg_u32(4);
                Reply::ok()
            }
            // GetOld / Get -> rate
            3 | 7 => Reply::ok().u32(self.rate),
            // Initialize -> request id
            4 => Reply::ok().u32(1),
            c => unknown(ctx, "mm:u", c),
        }
    }
}

/// bcat:u (content Nintendo delivers to the console: events, seasonal
/// items): an empty delivery store, as on a console that never connected.
/// The services open; there are no delivered directories, and opening a file
/// or directory reports NotFound (BCAT module 122, as Ryujinx answers).
struct Bcat {
    name: &'static str,
}

const BCAT_NOT_FOUND: u32 = 122 | (1 << 9);

impl Service for Bcat {
    fn name(&self) -> &str {
        self.name
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match (self.name, req.cmd) {
            // CreateBcatService(pid) -> IBcatService
            ("bcat:u", 0) => Reply::ok().move_service(Box::new(Bcat { name: "IBcatService" })),
            // CreateDeliveryCacheStorageService(pid) / ...WithApplicationId
            ("bcat:u", 1 | 2) => Reply::ok().move_service(Box::new(Bcat {
                name: "IDeliveryCacheStorageService",
            })),
            // CreateFileService / CreateDirectoryService
            ("IDeliveryCacheStorageService", 0) => Reply::ok().move_service(Box::new(Bcat {
                name: "IDeliveryCacheFileService",
            })),
            ("IDeliveryCacheStorageService", 1) => Reply::ok().move_service(Box::new(Bcat {
                name: "IDeliveryCacheDirectoryService",
            })),
            // EnumerateDeliveryCacheDirectory -> count (none)
            ("IDeliveryCacheStorageService", 10) => Reply::ok().u32(0),
            // Open(name): nothing was delivered
            ("IDeliveryCacheFileService" | "IDeliveryCacheDirectoryService", 0) => Reply::err(BCAT_NOT_FOUND),
            // Read / GetSize / GetDigest, Read / GetCount: never opened
            ("IDeliveryCacheFileService", 1..=3) => Reply::err(BCAT_NOT_FOUND),
            ("IDeliveryCacheDirectoryService", 1) => Reply::err(BCAT_NOT_FOUND),
            ("IDeliveryCacheDirectoryService", 2) => Reply::ok().u32(0),
            // RequestSyncDeliveryCache / ...WithDirectoryName ->
            // IDeliveryCacheProgressService, finished at once with nothing new.
            ("IBcatService", 10100 | 10101) => Reply::ok().move_service(Box::new(Bcat {
                name: "IDeliveryCacheProgressService",
            })),
            // IBcatService: other requests are accepted (no network).
            ("IBcatService", _) => Reply::ok(),
            // GetEvent: already signalled (the sync is done).
            ("IDeliveryCacheProgressService", 0) => {
                let e = Arc::new(Event::default());
                e.signal();
                let mut r = Reply::ok();
                r.copy.push(Object::Event(e));
                r
            }
            // GetImpl: status Done (9), result success, nothing downloaded.
            ("IDeliveryCacheProgressService", 1) => {
                let mut progress = [0u8; 0x200];
                progress[0..4].copy_from_slice(&9u32.to_le_bytes());
                match write_out(ctx, req, 0, &progress) {
                    Ok(_) => Reply::ok(),
                    Err(e) => Reply::err(e),
                }
            }
            (n, c) => unknown(ctx, n, c),
        }
    }
}

/// Registers every service in this module.
pub fn register(r: &mut super::Registry, shared_fonts: Option<PathBuf>, dlc: Vec<(u64, PathBuf)>) {
    r.register("lm", || Box::new(Lm));
    r.register("ngc:u", || Box::new(Ngc));
    r.register("fatal:u", || Box::new(Fatal));
    let fonts = Arc::new(SharedFonts::load(shared_fonts.as_deref()));
    // The software keyboard draws with the console's standard font.
    let (off, size) = fonts.regions[0];
    if size > 0 {
        crate::swkbd::set_font(fonts.memory[off as usize..(off + size) as usize].to_vec());
    }
    r.register("pl:u", move || Box::new(Pl { fonts: fonts.clone() }));
    for name in ["acc:u0", "acc:u1"] {
        r.register(name, move || Box::new(Acc { name }));
    }
    r.register("nifm:u", || Box::new(Nifm));
    for name in ["pctl", "pctl:a", "pctl:s", "pctl:r"] {
        r.register(name, move || Box::new(Pctl { name }));
    }
    for name in ["prepo:u", "prepo:a", "prepo:a2", "prepo:s"] {
        r.register(name, move || Box::new(Acknowledge { name, events: &[] }));
    }
    let ids = Arc::new(dlc.iter().map(|(id, _)| *id).collect::<Vec<u64>>());
    r.register("aoc:u", move || Box::new(Aoc { ids: ids.clone() }));
    for name in ["friend:u", "friend:a"] {
        r.register(name, move || Box::new(Friend { name }));
    }
    r.register("psm", || Box::new(Psm));
    r.register("nim:eca", || Box::new(ShopService::AccessServerInterface));
    r.register("mm:u", || Box::new(Mm::default()));
    r.register("bcat:u", || Box::new(Bcat { name: "bcat:u" }));
    r.register("erpt:c", || Box::new(Acknowledge { name: "erpt:c", events: &[] }));
    r.register("csrng", || Box::new(Csrng));
    let net = r.system.net.clone();
    r.register("ldn:u", move || Box::new(super::ldn::Ldn { net: net.clone() }));
    for name in ["nfp:user", "nfc:user"] {
        r.register(name, move || Box::new(NfpUser { name }));
    }
    // "ssl:s" on newer firmware (SDK 20).
    // Online play's name services (bring-up: only when online).
    if online() {
        register_online(r);
    }
    for name in ["ssl", "ssl:s"] {
        let net = r.system.net.clone();
        r.register(name, move || Box::new(super::ssl::Ssl { name, net: net.clone() }));
    }
    r.register("btm:u", || Box::new(Btm { name: "btm:u" }));
    r.register("bt", || Box::new(Acknowledge { name: "bt", events: &[9] }));
    for name in ["bsd:u", "bsd:s"] {
        let net = r.system.net.clone();
        r.register(name, move || {
            Box::new(super::bsd::Bsd {
                name,
                net: net.clone(),
                seen: Default::default(),
            })
        });
    }
}

// ---------------------------------------------------------------- nfp:user

/// amiibo (`nfp:user`) and NFC (`nfc:user`). With no amiibo set up (none in
/// the player's amiibo folder, crate::amiibo) as on a console with no NFC
/// reader: the interface is created and initialized, lists no devices, and
/// its events never fire. Animal Crossing creates it at start and read
/// through a null interface when the stub returned none. With amiibo, nfp:user
/// has one reader (crate::amiibo::Device) that holds the one the player taps.
struct NfpUser {
    name: &'static str,
}

impl Service for NfpUser {
    fn name(&self) -> &str {
        self.name
    }
    fn call(&mut self, _ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // CreateUserInterface -> IUser
            0 => Reply::ok().move_service(Box::new(NfpIUser {
                name: if self.name == "nfp:user" { "nfp IUser" } else { "nfc IUser" },
                state: 0,
                amiibo: false,
                npad: 0,
            })),
            _ => Reply::ok(),
        }
    }
}

struct NfpIUser {
    name: &'static str,
    /// 0: not initialized, 1: initialized.
    state: u32,
    /// The amiibo reader is on (nfp:user with amiibo set up).
    amiibo: bool,
    /// The reader's controller (its device handle too).
    npad: u32,
}

impl Service for NfpIUser {
    fn name(&self) -> &str {
        self.name
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        let event = || {
            let mut r = Reply::ok();
            r.copy.push(Object::Event(Arc::new(Event::default())));
            r
        };
        match req.cmd {
            // Initialize / Finalize
            0 => {
                self.state = 1;
                self.amiibo = self.name == "nfp IUser" && crate::amiibo::open(ctx.program_id);
                Reply::ok()
            }
            1 => {
                self.state = 0;
                if self.amiibo
                    && let Some(d) = crate::amiibo::reader().as_mut()
                {
                    d.finalize();
                }
                Reply::ok()
            }
            // GetState
            19 => Reply::ok().u32(self.state),
            _ if self.amiibo => self.amiibo_call(ctx, req),
            // ListDevices -> count: none.
            2 => {
                let _ = write_out(ctx, req, 0, &[]);
                Reply::ok().u32(0)
            }
            // AttachActivateEvent / AttachDeactivateEvent / AttachAvailabilityChangeEvent
            17 | 18 | 23 => event(),
            // Anything about a device: there is none (2115-0064, "device not found").
            _ => Reply::err(115 | (64 << 9)),
        }
    }
}

impl NfpIUser {
    /// nfp:user's commands with the amiibo reader (crate::amiibo).
    fn amiibo_call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        use crate::amiibo::res;
        // Each command the game uses, once (for logs of amiibo bring-ups).
        static SEEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        if req.cmd < 64 && SEEN.fetch_or(1 << req.cmd, std::sync::atomic::Ordering::Relaxed) & (1 << req.cmd) == 0 {
            eprintln!("[amiibo] the game calls nfp command {}", req.cmd);
        }
        let input = |ctx: &mut Ctx| match req.in_buffer(0) {
            Some(b) if b.size > 0 => ctx.mem.read_vec(b.addr, b.size as usize).unwrap_or_default(),
            _ => Vec::new(),
        };
        let done = |r: Result<(), u32>| match r {
            Ok(()) => Reply::ok(),
            Err(e) => Reply::err(e),
        };
        let out = |ctx: &mut Ctx, r: Result<&[u8], u32>| match r {
            Ok(b) => {
                let _ = write_out(ctx, req, 0, b);
                Reply::ok()
            }
            Err(e) => Reply::err(e),
        };
        let mii = crate::services::mii::profile_char_info();
        let mut guard = crate::amiibo::reader();
        let Some(d) = guard.as_mut() else { return Reply::err(res::DEVICE_NOT_FOUND) };
        let trace = |what: &str, r: &Reply| {
            if r.result != 0 {
                eprintln!("[amiibo] {what}: {:#x}", r.result);
            } else {
                eprintln!("[amiibo] {what}");
            }
        };
        let r = match req.cmd {
            // ListDevices: the reader, on the console's own controls when
            // they're connected (handheld), else on player 1's controller.
            2 => {
                self.npad = if crate::input::npad_config().connected[crate::input::HANDHELD_INDEX as usize] { 0x20 } else { 0 };
                let _ = write_out(ctx, req, 0, &(self.npad as u64).to_le_bytes());
                return Reply::ok().u32(1);
            }
            // StartDetection / StartDetectionWithFilter / StopDetection
            3 | 25 => done(d.start_detection()),
            4 => done(d.stop_detection()),
            // Mount(handle, model type, target) / Unmount
            5 => done(d.mount(req.arg_u32(8), req.arg_u32(12))),
            6 => done(d.unmount()),
            // OpenApplicationArea(handle, access id)
            7 => done(d.open_app_area(req.arg_u32(8))),
            // GetApplicationArea -> size
            8 => match d.app_area() {
                Ok(a) => {
                    let n = write_out(ctx, req, 0, a).unwrap_or(0);
                    Reply::ok().u32(n as u32)
                }
                Err(e) => Reply::err(e),
            },
            9 => done(d.set_app_area(&input(ctx))),
            10 => done(d.flush()),
            // Restore (from the console's backup): there's nothing to restore.
            11 => Reply::ok(),
            // CreateApplicationArea / RecreateApplicationArea(handle, access id, data)
            12 => done(d.create_app_area(req.arg_u32(8), &input(ctx))),
            24 => done(d.recreate_app_area(req.arg_u32(8), &input(ctx))),
            13 => out(ctx, d.tag_info().as_ref().map(|b| &b[..]).map_err(|e| *e)),
            14 => out(ctx, d.register_info(mii).as_ref().map(|b| &b[..]).map_err(|e| *e)),
            15 => out(ctx, d.common_info().as_ref().map(|b| &b[..]).map_err(|e| *e)),
            16 => out(ctx, d.model_info().as_ref().map(|b| &b[..]).map_err(|e| *e)),
            17 | 18 | 23 => {
                let e = match req.cmd {
                    17 => d.activate.clone(),
                    18 => d.deactivate.clone(),
                    _ => d.availability.clone(),
                };
                let mut r = Reply::ok();
                r.copy.push(Object::Event(e));
                return r;
            }
            20 => return Reply::ok().u32(d.state as u32),
            21 => return Reply::ok().u32(self.npad),
            22 => return Reply::ok().u32(swrc_formats::amiibo::APP_AREA_SIZE as u32),
            _ => return Reply::ok(),
        };
        trace(
            match req.cmd {
                3 | 25 => "StartDetection",
                4 => "StopDetection",
                5 => "Mount",
                6 => "Unmount",
                7 => "OpenApplicationArea",
                8 => "GetApplicationArea",
                9 => "SetApplicationArea",
                10 => "Flush",
                11 => "Restore",
                12 => "CreateApplicationArea",
                24 => "RecreateApplicationArea",
                13 => "GetTagInfo",
                14 => "GetRegisterInfo",
                15 => "GetCommonInfo",
                _ => "GetModelInfo",
            },
            &r,
        );
        r
    }
}

// ---------------------------------------------------------------- ssl

/// TLS (`ssl`, ISslService) on a console with no network. The setup calls
/// `nn::ssl::Initialize` makes succeed; creating a context (the first step
/// of any connection) fails, so callers give up on TLS.
/// ResultNoConnection (module 123 is ssl).
pub const SSL_NO_CONNECTION: u32 = 123 | (208 << 9);


#[cfg(test)]
mod user_tests {
    use super::*;

    #[test]
    fn online_tokens_prove_one_account() {
        let key = "abcdefghijkl012345678901";
        let (a, b, c) = (online_token(7, "secret", key), online_token(8, "secret", key), online_token(7, "other", key));
        assert!(a.proof != b.proof && a.proof != c.proof && a.key == key);
        assert!(swrc_profiles::online_id::Token::read(&a.text()) == Some(a));
        // Started without Homeport, or joined before 0.4.4.
        assert_eq!(online_token(7, "", "").text(), "homeport.0000000000000007.placeholder");
        assert!(online_token(7, "secret", "").key.is_empty());
    }

    #[test]
    fn user_ids_stay_sixteen_bytes() {
        assert_eq!(&user_id(1), b"swrc-local-user1");
        assert_eq!(&user_id(2), b"swrc-local-user2");
        assert_eq!(&user_id(12), b"swrc-local-use12");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_log_packets() {
        let mut p = vec![0u8; 0x18];
        let mut payload = vec![2u8, 5];
        payload.extend_from_slice(b"hello");
        payload.extend_from_slice(&[3, 4, 42, 0, 0, 0]); // line number chunk
        p[0x14..0x18].copy_from_slice(&(payload.len() as u32).to_le_bytes());
        p.extend_from_slice(&payload);
        assert_eq!(log_packet_text(&p).as_deref(), Some("hello"));
        assert_eq!(log_packet_text(&[0u8; 0x18]), None);
    }

    #[test]
    fn offline_requests_have_no_applet() {
        let r = applet_info_offline();
        assert_eq!(r.result, NOT_CONNECTED);
        assert!(r.data.is_empty() && r.moves.is_empty());
    }

    #[test]
    fn formats_error_codes() {
        assert_eq!(error_code(0xA2 | (5 << 9)), "2162-0005");
        assert_eq!(error_code(NOT_CONNECTED), "2110-1100");
        assert_eq!(error_code(SSL_NO_CONNECTION), "2123-0208");
    }

    #[test]
    fn lays_out_shared_fonts() {
        let dir = std::env::temp_dir().join(format!("swrc-fonts-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let key = 0x0618_6249u32;
        let encrypt = |plain: &[u8]| -> Vec<u8> {
            let mut b = (BFTTF_MAGIC ^ key).to_le_bytes().to_vec();
            b.extend(((plain.len() as u32).swap_bytes() ^ key).to_le_bytes());
            for w in plain.chunks(4) {
                b.extend((u32::from_le_bytes(w.try_into().unwrap()) ^ key).to_le_bytes());
            }
            b
        };
        std::fs::write(dir.join(SHARED_FONTS[0]), encrypt(&[0, 1, 0, 0, 9, 9, 9, 9, 7, 7, 7, 7, 5, 5, 5, 5])).unwrap();
        std::fs::write(dir.join(SHARED_FONTS[5]), encrypt(b"SWRCFONT")).unwrap();
        let f = SharedFonts::load(Some(&dir));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(f.regions[0], (8, 16));
        assert_eq!(f.regions[1], (0, 0));
        assert_eq!(f.regions[5], (24 + 8, 8));
        assert_eq!(f.memory.len(), 40);
        // Decrypted: plain TrueType (00 01 00 00) and the plain test text.
        assert_eq!(&f.memory[8..12], &[0, 1, 0, 0]);
        assert_eq!(&f.memory[32..40], b"SWRCFONT");
        assert!(!SharedFonts::load(None).any());
    }
}
