//! Shared warm-up lists, the game's side: when Homeport's setting is on, it
//! starts the game with `SWRC_WARMSHARE_URL` (the server) and
//! `SWRC_WARMSHARE_GAME` (`title/build`), and the warm-up thread first
//! fetches the keys other players' games built for this game build and adds
//! them to the shared keys this computer accepted (`ACCEPTED`), so they
//! are built in the background after this computer's own. The format:
//! `swrc_profiles::warmshare`. Uploading is Homeport's, after the game
//! closes.
//!
//! Never in the game's way: the fetch runs on a thread of its own while the
//! warm-up builds this computer's list (`start_download`), connects within
//! 3 seconds and gives up after 10, and any failure (offline, no DNS, a
//! captive portal's page, no server, an error answer, a slow trickle, a
//! bad body, no curl) is one line in the log and leaves the local list as
//! it was. Keys
//! whose shaders aren't in this game's shader cache are skipped by the
//! warm-up as always; keys whose formats or limits this GPU doesn't support
//! are left out here, before they reach the driver.
//!
//! Since 0.4.9 (second audit, X1):
//! - while `TRUSTED_ONLY` is on (off in 0.4.9), only the keys the server marks
//!   as its own trusted uploads are taken
//!   (`swrc_profiles::warmshare::TRUSTED_ONLY`);
//! - a key's stages must fit together (`stages_fit`), and before it is
//!   built its shaders' SPIR-V must look like SPIR-V for their stage and its
//!   vertex shader's inputs must all have an attribute (`fits`);
//! - accepted keys are kept in a list of their own (`ACCEPTED`), not in the
//!   player's warm-up list, and are only used while sharing is on;
//! - the shared key being built is noted (`JOURNAL`): if the game ends
//!   while it is (a driver crash), the next start drops it and never takes
//!   it again (`REJECTED`), in play as in Prepare.

use crate::vk::pipeline::Key;
use ash::vk;
use swrc_profiles::warmshare::{Shared, address, valid_game};

/// The game build and server, when sharing is on.
fn target() -> Option<(String, String, String)> {
    let url = std::env::var("SWRC_WARMSHARE_URL").ok().filter(|u| u.starts_with("http://") || u.starts_with("https://"))?;
    let game = std::env::var("SWRC_WARMSHARE_GAME").ok()?;
    let (title, build) = game.trim().split_once('/')?;
    if !valid_game(title, build) {
        eprintln!("[warmshare] not a supported game build: no shared list");
        return None;
    }
    Some((url, title.to_string(), build.to_string()))
}

/// Gets a URL's body with the system's curl (gzip-compressed if the server
/// can), within `secs` seconds. At most `MAX_SHARED_BYTES` are kept: curl's
/// `--max-filesize` counts the compressed bytes only, so the unpacked body
/// is read through a cap and curl stopped past it (a small gzip answer can
/// unpack to gigabytes).
fn get(url: &str, secs: u32) -> Result<Vec<u8>, String> {
    use swrc_profiles::warmshare::MAX_SHARED_BYTES;
    let mut c = std::process::Command::new("curl");
    c.args(["-sS", "-f", "--compressed", "--connect-timeout", "3", "--max-filesize", "64000000", "--max-time"])
        .arg(secs.to_string())
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    // No curl (a Linux without it): said as such, once, in the log.
    let mut child = c.spawn().map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { "no curl here".to_owned() } else { format!("curl: {e}") })?;
    let body = child.stdout.take().map(|out| read_capped(out, MAX_SHARED_BYTES));
    let body = match body {
        Some(Ok(b)) => b,
        Some(Err(e)) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
        None => Vec::new(),
    };
    let status = child.wait().map_err(|e| format!("curl: {e}"))?;
    if !status.success() {
        // Only curl's error number: its words name the server.
        return Err(match status.code() {
            Some(7) => "server not reached".into(),
            Some(22) => "server refused".into(),
            Some(28) => "timed out".into(),
            Some(n) => format!("curl error {n}"),
            None => "curl stopped".into(),
        });
    }
    Ok(body)
}

/// Reads all of `r`, or fails once more than `cap` bytes came.
fn read_capped(r: impl std::io::Read, cap: usize) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let mut body = Vec::new();
    r.take(cap as u64 + 1).read_to_end(&mut body).map_err(|e| format!("reading the answer: {e}"))?;
    if body.len() > cap {
        return Err("too large".into());
    }
    Ok(body)
}

/// The shared list for this game build, as keys (None: sharing off or the
/// list couldn't be had).
pub fn download() -> Option<Vec<Key>> {
    let (url, title, build) = target()?;
    download_from(&url, &title, &build)
}

/// The fetch on a thread of its own, when sharing is on (else None, and
/// no thread): `merge` takes what it found.
pub fn start_download() -> Option<std::sync::mpsc::Receiver<Vec<Key>>> {
    target()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("swrc-warmshare".into())
        .spawn(move || {
            if let Some(keys) = download() {
                let _ = tx.send(keys);
            }
        })
        .ok()?;
    Some(rx)
}

fn download_from(url: &str, title: &str, build: &str) -> Option<Vec<Key>> {
    let body = match get(&address(url, title, build), 10) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("[warmshare] shared list not fetched ({e}); playing with this computer's list");
            return None;
        }
    };
    let shared = match Shared::parse(&body, title, build) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[warmshare] shared list not used ({e})");
            return None;
        }
    };
    note_known(&shared.keys);
    let usable = shared.usable();
    if usable.len() < shared.keys.len() {
        eprintln!(
            "[warmshare] shared list: {} of {} keys are from the server's own trusted uploads; only those are taken for now",
            usable.len(),
            shared.keys.len()
        );
    }
    Some(usable.iter().filter_map(|k| serde_json::from_str(k).ok()).filter_map(|v| Key::from_json(&v)).filter(well_formed).collect())
}

/// Sharing is on for this run (Homeport started the game with a server).
pub fn on() -> bool {
    target().is_some()
}

/// The stage keys in the order a pipeline has them: vs, tcs, tes, gs, ps.
fn stage_rank(stage: &str) -> Option<u8> {
    Some(match stage.split('_').next()? {
        "vs" => 0,
        "tcs" => 1,
        "tes" => 2,
        "gs" => 3,
        "ps" => 4,
        _ => return None,
    })
}

/// Whether a key's stages make a pipeline this runtime would have made: one
/// vertex shader first, each stage once and in order, no compute stage,
/// both tessellation stages or neither, and tessellation exactly when the
/// topology is patches, with 1 to 32 points. (Vulkan leaves anything else
/// undefined, and a driver may crash on it: the Mario Tennis map crash was
/// a half-made tessellation pipeline.)
pub fn stages_fit(key: &Key) -> bool {
    let Some(ranks) = key.stages.iter().map(|s| stage_rank(s)).collect::<Option<Vec<u8>>>() else { return false };
    let ordered = ranks.windows(2).all(|w| w[0] < w[1]);
    let has = |r: u8| ranks.contains(&r);
    let tess = has(1) || has(2);
    !ranks.is_empty()
        && ranks[0] == 0
        && ordered
        && has(1) == has(2)
        && tess == (key.topology_class == 3)
        && (!tess || (1..=32).contains(&key.patch_points))
}

/// SPIR-V that is at least shaped like SPIR-V: its magic number, a version
/// up to 1.6, an id bound, and no more words than a shader has.
pub fn spirv_sane(w: &[u32]) -> bool {
    const MAGIC: u32 = 0x0723_0203;
    w.len() >= 5 && w.len() <= 16 << 20 && w[0] == MAGIC && (0x0001_0000..=0x0001_0600).contains(&w[1]) && w[3] > 0 && w[3] < 1 << 24 && w[4] == 0
}

/// Before a shared key is built, with its translated stages: each stage's
/// SPIR-V is sane and for its stage, and every input of the vertex shader
/// has an attribute (this computer's own keys always give it one: a
/// missing input is left to the driver).
pub fn fits(key: &Key, stages: &[(&str, &crate::vk::shader::Translated)]) -> bool {
    stages_fit(key)
        && stages.len() == key.stages.len()
        && stages.iter().all(|(k, t)| spirv_sane(&t.spirv) && t.stage_agrees(k))
        && stages
            .iter()
            .filter(|(k, _)| k.starts_with("vs_"))
            .all(|(_, t)| crate::vk::shader::vertex_inputs(&t.spirv).iter().all(|(loc, _)| key.attribs.iter().any(|a| a.location == *loc)))
}

/// Shared keys this computer accepted, beside the warm-up list: kept apart
/// from the player's own (`pipelines.list`), so a bad one can be dropped
/// without touching those.
pub const ACCEPTED: &str = "pipelines.accepted";
/// Shared keys dropped after a game ended while building them: never taken
/// again.
pub const REJECTED: &str = "pipelines.rejected";
/// The shared keys being built right now, one a line (all threads').
pub const JOURNAL: &str = "shared.journal";
/// The most lines REJECTED keeps.
const MAX_REJECTED: usize = 10_000;

fn cache_file(name: &str) -> std::path::PathBuf {
    crate::vk::pipeline::warm_list_file().with_file_name(name)
}

/// The accepted shared keys (after dropping any the last run ended on).
pub fn accepted() -> Vec<Key> {
    accepted_in(&cache_file(ACCEPTED), &cache_file(REJECTED), &cache_file(JOURNAL))
}

fn keys_in(text: &str) -> Vec<Key> {
    let mut seen = std::collections::HashSet::new();
    text.lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter_map(|v| Key::from_json(&v))
        .filter(|k| seen.insert(k.clone()))
        .collect()
}

fn accepted_in(accepted: &std::path::Path, rejected: &std::path::Path, journal: &std::path::Path) -> Vec<Key> {
    let crashed = keys_in(&std::fs::read_to_string(journal).unwrap_or_default());
    if !crashed.is_empty() {
        eprintln!(
            "[warmshare] the last run ended while building {} shared pipeline(s): dropped from the shared keys here, and not taken again",
            crashed.len()
        );
        reject_in(accepted, rejected, &crashed);
    }
    let _ = std::fs::remove_file(journal);
    let bad: std::collections::HashSet<Key> = keys_in(&std::fs::read_to_string(rejected).unwrap_or_default()).into_iter().collect();
    keys_in(&std::fs::read_to_string(accepted).unwrap_or_default()).into_iter().filter(|k| !bad.contains(k)).collect()
}

/// Drops `keys` from the accepted list and adds them to the rejected one.
fn reject_in(accepted: &std::path::Path, rejected: &std::path::Path, keys: &[Key]) {
    let drop: std::collections::HashSet<&Key> = keys.iter().collect();
    let kept: String = keys_in(&std::fs::read_to_string(accepted).unwrap_or_default())
        .iter()
        .filter(|k| !drop.contains(k))
        .map(|k| format!("{}\n", k.to_json()))
        .collect();
    let tmp = accepted.with_extension("accepted.tmp");
    if std::fs::write(&tmp, kept).is_ok() {
        let _ = std::fs::rename(&tmp, accepted);
    }
    let mut old = keys_in(&std::fs::read_to_string(rejected).unwrap_or_default());
    for k in keys {
        if !old.contains(k) {
            old.push(k.clone());
        }
    }
    let from = old.len().saturating_sub(MAX_REJECTED);
    let _ = std::fs::write(rejected, old[from..].iter().map(|k| format!("{}\n", k.to_json())).collect::<String>());
}

/// Adds shared keys to the accepted list, leaving out the player's own
/// (`own`), those accepted already and those rejected; the new ones.
fn accept_in(accepted: &std::path::Path, rejected: &std::path::Path, keys: &[Key], own: &std::collections::HashSet<Key>) -> Vec<Key> {
    let mut have: std::collections::HashSet<Key> = keys_in(&std::fs::read_to_string(accepted).unwrap_or_default()).into_iter().collect();
    have.extend(keys_in(&std::fs::read_to_string(rejected).unwrap_or_default()));
    let new: Vec<Key> = keys.iter().filter(|k| !own.contains(*k) && have.insert((*k).clone())).cloned().collect();
    if new.is_empty() {
        return new;
    }
    use std::io::Write;
    if let Some(dir) = accepted.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let text: String = new.iter().map(|k| format!("{}\n", k.to_json())).collect();
    match std::fs::OpenOptions::new().create(true).append(true).open(accepted).and_then(|mut f| f.write_all(text.as_bytes())) {
        Ok(()) => new,
        Err(_) => Vec::new(),
    }
}

/// Notes the shared key this thread builds (None: done), in JOURNAL.
pub fn building(key: Option<&Key>) {
    building_in(&cache_file(JOURNAL), key)
}

fn building_in(path: &std::path::Path, key: Option<&Key>) {
    use std::collections::HashMap;
    static NOW: std::sync::Mutex<Option<HashMap<std::thread::ThreadId, String>>> = std::sync::Mutex::new(None);
    let mut now = NOW.lock().unwrap_or_else(|p| p.into_inner());
    let now = now.get_or_insert_with(HashMap::new);
    let id = std::thread::current().id();
    match key {
        Some(k) => {
            now.insert(id, k.to_json().to_string());
        }
        None => {
            if now.remove(&id).is_none() {
                return;
            }
        }
    }
    if now.is_empty() {
        let _ = std::fs::remove_file(path);
    } else {
        let _ = std::fs::write(path, now.values().map(|v| format!("{v}\n")).collect::<String>());
    }
}

/// A core Vulkan 1.0 format (`VK_FORMAT_UNDEFINED` to
/// `VK_FORMAT_ASTC_12x12_SRGB_BLOCK`), the only ones the translator emits:
/// anything else from another computer never reaches the driver.
fn known_format(f: vk::Format) -> bool {
    (0..=184).contains(&f.as_raw())
}

/// Whether a key from another computer is one this computer could have
/// made, checked before any Vulkan call: known formats, each attribute
/// location once, each stream once, and every attribute's stream listed
/// (Vulkan refuses repeats, and a driver may crash on them).
fn well_formed(key: &Key) -> bool {
    let formats_ok = key.colors.iter().chain([&key.depth, &key.stencil]).chain(key.attribs.iter().map(|a| &a.format)).all(|f| known_format(*f));
    let mut locations = std::collections::HashSet::new();
    let mut streams = std::collections::HashSet::new();
    formats_ok
        && key.attribs.iter().all(|a| locations.insert(a.location))
        && key.streams.iter().all(|(i, _)| streams.insert(*i))
        && key.attribs.iter().all(|a| streams.contains(&a.stream))
}

/// Remembers keys the server has (pipelines.shared beside the warm-up
/// list), so Homeport doesn't send them back.
fn note_known(keys: &[String]) {
    note_known_in(&crate::vk::pipeline::warm_list_file().with_file_name("pipelines.shared"), keys);
}

/// The most lines pipelines.shared keeps: twice what a server serves for
/// one game build. Past that (a hostile server sending new keys every
/// time) it is started again from this download, so it can't keep growing.
const MAX_KNOWN: usize = 2 * swrc_profiles::warmshare::MAX_SHARED_KEYS;

fn note_known_in(path: &std::path::Path, keys: &[String]) {
    let path = path.to_path_buf();
    let old = std::fs::read_to_string(&path).unwrap_or_default();
    let have: std::collections::HashSet<&str> = old.lines().collect();
    let new: Vec<&String> = keys.iter().filter(|k| !have.contains(k.as_str())).collect();
    if new.is_empty() {
        return;
    }
    if have.len() + new.len() > MAX_KNOWN {
        let mut seen = std::collections::HashSet::new();
        let text: String = keys.iter().filter(|k| seen.insert(k.as_str())).take(MAX_KNOWN).map(|k| format!("{k}\n")).collect();
        let _ = std::fs::write(&path, text);
        return;
    }
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let mut text = String::new();
        for k in new {
            text.push_str(k);
            text.push('\n');
        }
        let _ = f.write_all(text.as_bytes());
    }
}

/// What this GPU supports, for the formats a list of keys names: read under
/// the GPU lock once (a handful of formats), checked outside it.
pub struct Caps {
    limits: vk::PhysicalDeviceLimits,
    formats: std::collections::HashMap<vk::Format, vk::FormatProperties>,
}

impl Caps {
    pub fn of(dev: &crate::vk::Device, keys: &[Key]) -> Caps {
        let mut formats = std::collections::HashMap::new();
        for k in keys.iter().filter(|k| well_formed(k)) {
            for f in k.colors.iter().chain([&k.depth, &k.stencil]).copied().chain(k.attribs.iter().map(|a| a.format)) {
                formats
                    .entry(f)
                    .or_insert_with(|| unsafe { dev.instance.get_physical_device_format_properties(dev.physical, f) });
            }
        }
        Caps { limits: dev.limits, formats }
    }

    /// Whether this GPU can build a pipeline with the key's formats and
    /// numbers (a key from another computer may name a depth format or a
    /// limit this one lacks).
    pub fn supported(&self, key: &Key) -> bool {
        if !well_formed(key) {
            return false;
        }
        let props = |f: vk::Format| self.formats.get(&f).copied().unwrap_or_default();
        let l = &self.limits;
        let colors_ok = key.colors.len() as u32 <= l.max_color_attachments
            && key
                .colors
                .iter()
                .all(|f| *f == vk::Format::UNDEFINED || props(*f).optimal_tiling_features.contains(vk::FormatFeatureFlags::COLOR_ATTACHMENT));
        let depth_ok = [key.depth, key.stencil]
            .iter()
            .all(|f| *f == vk::Format::UNDEFINED || props(*f).optimal_tiling_features.contains(vk::FormatFeatureFlags::DEPTH_STENCIL_ATTACHMENT));
        let attribs_ok = key.attribs.len() as u32 <= l.max_vertex_input_attributes
            && key.attribs.iter().all(|a| {
                a.location < l.max_vertex_input_attributes
                    && a.stream < l.max_vertex_input_bindings
                    && a.offset <= l.max_vertex_input_attribute_offset
                    && props(a.format).buffer_features.contains(vk::FormatFeatureFlags::VERTEX_BUFFER)
            });
        let streams_ok = key.streams.iter().all(|(i, _)| *i < l.max_vertex_input_bindings);
        let state_ok = (0..=2).contains(&key.polygon_mode)
            && key.logic_op.is_none_or(|op| op <= 15)
            && key.topology_class <= 3
            && key.patch_points <= 32
            && key.blends.len() <= 8
            // Only what the runtime can record (7-bit factors, 3-bit ops, a
            // 4-bit write mask: `nvn::draw`); anything else came from no
            // game. (Unknown ones would map to ONE / ADD anyway, never an
            // invalid Vulkan value, but they are junk not worth a build.)
            && key.blends.iter().all(|b| {
                [b.src_rgb, b.dst_rgb, b.src_a, b.dst_a].iter().all(|f| *f < 128) && b.op_rgb < 8 && b.op_a < 8 && b.mask <= 0xF
            })
            && key.stages.len() <= 5
            && stages_fit(key);
        colors_ok && depth_ok && attribs_ok && streams_ok && state_ok
    }
}

/// Waits for the fetch `start_download` began (it gives up by itself) and
/// adds what this GPU can build to the accepted shared keys (`usable`: the
/// GPU check, `Caps`, by the caller, which has the GPU). Returns the keys
/// that were new.
pub fn merge(fetch: std::sync::mpsc::Receiver<Vec<Key>>, usable: impl FnOnce(Vec<Key>) -> Vec<Key>) -> Vec<Key> {
    let Ok(keys) = fetch.recv() else { return Vec::new() };
    let total = keys.len();
    let keys = usable(keys);
    let own: std::collections::HashSet<Key> = crate::vk::pipeline::warm_list().into_iter().collect();
    let new = accept_in(&cache_file(ACCEPTED), &cache_file(REJECTED), &keys, &own);
    eprintln!(
        "[warmshare] shared list: {total} keys, {} new here{}",
        new.len(),
        if keys.len() < total { format!(", {} not for this GPU", total - keys.len()) } else { String::new() }
    );
    new
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> Key {
        let line = r#"{"a":[[0,0,106,0],[1,0,103,12]],"atc":false,"b":[[1,2,6,1,2,1,1,15]],"c":[122],"d":129,"dc":false,"dm":true,"l":null,"pm":0,"pp":3,"s":["vs_6cfb7899c2f57fa7224e18b4"],"sc":129,"st":[[0,false]],"tc":2}"#;
        Key::from_json(&serde_json::from_str(line).unwrap()).unwrap()
    }

    fn caps(depth: bool) -> Caps {
        let limits = vk::PhysicalDeviceLimits {
            max_color_attachments: 8,
            max_vertex_input_attributes: 32,
            max_vertex_input_bindings: 32,
            max_vertex_input_attribute_offset: 2047,
            ..Default::default()
        };
        let color = vk::FormatProperties { optimal_tiling_features: vk::FormatFeatureFlags::COLOR_ATTACHMENT, ..Default::default() };
        let ds = vk::FormatProperties { optimal_tiling_features: vk::FormatFeatureFlags::DEPTH_STENCIL_ATTACHMENT, ..Default::default() };
        let vb = vk::FormatProperties { buffer_features: vk::FormatFeatureFlags::VERTEX_BUFFER, ..Default::default() };
        let mut formats = std::collections::HashMap::new();
        formats.insert(vk::Format::from_raw(122), color);
        formats.insert(vk::Format::from_raw(106), vb);
        formats.insert(vk::Format::from_raw(103), vb);
        if depth {
            formats.insert(vk::Format::D24_UNORM_S8_UINT, ds);
        }
        Caps { limits, formats }
    }

    #[test]
    fn shared_keys_are_checked_against_this_gpu() {
        let k = key();
        assert!(caps(true).supported(&k));
        assert!(!caps(false).supported(&k), "a depth format this GPU lacks");
        let mut odd = k.clone();
        odd.polygon_mode = 1_000_153_000;
        assert!(!caps(true).supported(&odd), "an extension polygon mode");
        let mut odd = k.clone();
        odd.attribs[0].location = 40;
        assert!(!caps(true).supported(&odd), "past the attribute limit");
        let mut odd = k.clone();
        odd.logic_op = Some(99);
        assert!(!caps(true).supported(&odd), "no such logic op");
        // Blend values no game can record.
        for change in [
            (|b: &mut crate::vk::pipeline::Blend| b.src_rgb = 128) as fn(&mut crate::vk::pipeline::Blend),
            |b| b.dst_a = 1 << 30,
            |b| b.op_rgb = 8,
            |b| b.op_a = 0x8006,
            |b| b.mask = 16,
        ] {
            let mut odd = k.clone();
            change(&mut odd.blends[0]);
            assert!(!caps(true).supported(&odd), "{:?}", odd.blends[0]);
        }
        let mut edge = k.clone();
        edge.blends[0] = crate::vk::pipeline::Blend { enable: true, src_rgb: 127, dst_rgb: 0, op_rgb: 7, src_a: 100, dst_a: 19, op_a: 0, mask: 15 };
        assert!(caps(true).supported(&edge), "the largest values the runtime records");
    }

    #[test]
    fn keys_from_elsewhere_must_be_well_formed() {
        let k = key();
        assert!(well_formed(&k), "{k:?}");
        let mut odd = k.clone();
        odd.depth = vk::Format::from_raw(1_000_054_000); // an extension format
        assert!(!well_formed(&odd));
        assert!(!caps(true).supported(&odd));
        let mut odd = k.clone();
        odd.colors.push(vk::Format::from_raw(-5));
        assert!(!well_formed(&odd));
        let mut odd = k.clone();
        let again = odd.attribs[0].clone();
        odd.attribs.push(again);
        assert!(!well_formed(&odd), "an attribute location twice");
        let mut odd = k.clone();
        odd.attribs[0].stream = 7;
        assert!(!well_formed(&odd), "a stream not listed");
        let mut odd = k.clone();
        let again = odd.streams[0];
        odd.streams.push(again);
        assert!(!well_formed(&odd), "a stream twice");
    }

    #[test]
    fn a_keys_stages_must_fit_together() {
        let k = key();
        assert!(stages_fit(&k));
        let with = |stages: &[&str], tc: u32, pp: u32| {
            let mut k = key();
            k.stages = stages.iter().map(|s| format!("{s}_6cfb7899c2f57fa7224e18b4")).collect();
            k.topology_class = tc;
            k.patch_points = pp;
            k
        };
        assert!(stages_fit(&with(&["vs", "ps"], 2, 0)));
        assert!(stages_fit(&with(&["vs", "tcs", "tes", "ps"], 3, 3)));
        assert!(stages_fit(&with(&["vs", "tcs", "tes", "gs", "ps"], 3, 32)));
        assert!(stages_fit(&with(&["vs", "gs", "ps"], 2, 0)));
        for (bad, tc, pp, why) in [
            (&["ps"][..], 2, 0, "no vertex shader"),
            (&["ps", "vs"][..], 2, 0, "out of order"),
            (&["vs", "vs", "ps"][..], 2, 0, "a stage twice"),
            (&["vs", "cs"][..], 2, 0, "a compute stage"),
            (&["vs", "tcs", "ps"][..], 3, 3, "one tessellation stage"),
            (&["vs", "tcs", "tes", "ps"][..], 2, 3, "tessellation without patches"),
            (&["vs", "ps"][..], 3, 3, "patches without tessellation"),
            (&["vs", "tcs", "tes", "ps"][..], 3, 0, "no patch points"),
            (&["vs", "tcs", "tes", "ps"][..], 3, 33, "too many patch points"),
            (&[][..], 2, 0, "no stages"),
        ] {
            let k = with(bad, tc, pp);
            assert!(!stages_fit(&k), "{why}");
            assert!(!caps(true).supported(&k), "{why}");
        }
        let mut k = key();
        k.stages = vec!["vertex".into()];
        assert!(!stages_fit(&k));
    }

    /// A vertex shader's SPIR-V: entry point "main", one float input at
    /// `location`.
    fn vs_spirv(location: u32) -> Vec<u32> {
        vec![
            0x0723_0203, 0x0001_0300, 0, 10, 0, //
            (5 << 16) | 15, 0, 4, 0x6e69_616d, 0, // OpEntryPoint Vertex %4 "main"
            (3 << 16) | 22, 1, 32, // %1 = OpTypeFloat 32
            (4 << 16) | 32, 2, 1, 1, // %2 = OpTypePointer Input %1
            (4 << 16) | 59, 2, 3, 1, // %3 = OpVariable %2 Input
            (4 << 16) | 71, 3, 30, location, // OpDecorate %3 Location
        ]
    }

    #[test]
    fn a_shared_key_is_built_only_with_sane_spirv_for_its_inputs() {
        use crate::vk::shader::Translated;
        let k = key();
        let stage = k.stages[0].clone();
        let good = Translated { spirv: vs_spirv(0), ..Default::default() };
        assert!(spirv_sane(&good.spirv) && good.stage_agrees(&stage));
        assert!(fits(&k, &[(stage.as_str(), &good)]));
        // An input the key gives no attribute (locations 0 and 1 only).
        let unfed = Translated { spirv: vs_spirv(5), ..Default::default() };
        assert!(!fits(&k, &[(stage.as_str(), &unfed)]));
        // Not SPIR-V: zeros (a damaged file), a wrong magic, too short.
        for bad in [vec![0u32; 40], { let mut w = vs_spirv(0); w[0] = 0x0302_2307; w }, vec![0x0723_0203, 0x0001_0000]] {
            assert!(!spirv_sane(&bad));
            assert!(!fits(&k, &[(stage.as_str(), &Translated { spirv: bad, ..Default::default() })]));
        }
        // A version past 1.6 or no id bound.
        let mut w = vs_spirv(0);
        w[1] = 0x0002_0000;
        assert!(!spirv_sane(&w));
        let mut w = vs_spirv(0);
        w[3] = 0;
        assert!(!spirv_sane(&w));
        // SPIR-V of another stage under a vertex shader's name.
        let mut w = vs_spirv(0);
        w[6] = 4;
        assert!(!fits(&k, &[(stage.as_str(), &Translated { spirv: w, ..Default::default() })]));
        // Fewer translations than stages.
        assert!(!fits(&k, &[]));
    }

    /// Accepted shared keys live in their own list; one the last run ended
    /// on is dropped from it and never taken again; the player's own keys
    /// are never touched.
    #[test]
    fn shared_keys_are_kept_apart_and_dropped_after_a_crash() {
        let dir = std::env::temp_dir().join(format!("swrc-warmshare-accept-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (acc, rej, jour) = (dir.join(ACCEPTED), dir.join(REJECTED), dir.join(JOURNAL));
        let own_list = dir.join("pipelines.list");
        let a = key();
        let mut b = key();
        b.stages = vec!["vs_000000000000000000000002".into()];
        let mut c = key();
        c.stages = vec!["vs_000000000000000000000003".into()];
        std::fs::write(&own_list, format!("{}\n", c.to_json())).unwrap();
        let own: std::collections::HashSet<Key> = [c.clone()].into_iter().collect();
        // The player's own key isn't taken again; repeats aren't either.
        assert_eq!(accept_in(&acc, &rej, &[a.clone(), b.clone(), c.clone(), a.clone()], &own), vec![a.clone(), b.clone()]);
        assert_eq!(accept_in(&acc, &rej, &[a.clone()], &own), vec![]);
        assert_eq!(accepted_in(&acc, &rej, &jour), vec![a.clone(), b.clone()]);
        // The game ended while `b` was being built.
        building_in(&jour, Some(&b));
        assert!(jour.exists());
        assert_eq!(accepted_in(&acc, &rej, &jour), vec![a.clone()]);
        assert!(!jour.exists());
        assert_eq!(accept_in(&acc, &rej, &[b.clone()], &own), vec![], "a rejected key is not taken again");
        assert_eq!(accepted_in(&acc, &rej, &jour), vec![a.clone()]);
        // Built to the end: nothing noted.
        building_in(&jour, Some(&a));
        building_in(&jour, None);
        assert!(!jour.exists());
        assert_eq!(accepted_in(&acc, &rej, &jour), vec![a.clone()]);
        assert_eq!(std::fs::read_to_string(&own_list).unwrap(), format!("{}\n", c.to_json()), "the player's list is untouched");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_known_list_stays_bounded() {
        let dir = std::env::temp_dir().join(format!("swrc-warmshare-known-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("pipelines.shared");
        note_known_in(&p, &["a".into(), "b".into()]);
        note_known_in(&p, &["b".into(), "c".into()]);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "a\nb\nc\n");
        let many: Vec<String> = (0..MAX_KNOWN).map(|n| format!("k{n}")).collect();
        note_known_in(&p, &many);
        let lines = std::fs::read_to_string(&p).unwrap().lines().count();
        assert_eq!(lines, MAX_KNOWN, "started again from the download, not grown past the cap");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A local server that answers every request with `answer` (raw HTTP),
    /// waiting `wait` first; its address.
    fn serve(answer: &'static [u8], wait: std::time::Duration) -> String {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        std::thread::spawn(move || {
            for c in l.incoming().flatten() {
                std::thread::spawn(move || {
                    let mut c = c;
                    let mut buf = [0u8; 4096];
                    let _ = c.read(&mut buf);
                    std::thread::sleep(wait);
                    // A trickle: a byte at a time, slowly, when asked to wait.
                    if wait > std::time::Duration::ZERO {
                        for b in answer {
                            if c.write_all(&[*b]).is_err() {
                                return;
                            }
                            std::thread::sleep(std::time::Duration::from_millis(500));
                        }
                    } else {
                        let _ = c.write_all(answer);
                    }
                });
            }
        });
        format!("http://{addr}")
    }

    const TITLE: &str = "01008db008c2c000";
    const BUILD: &str = "A16802625E7826BF83B6F9708E475B912A9AB7DF";

    /// No internet, or a server that isn't Homeport's, never holds a game up
    /// for long and never fails it: no keys, one line in the log.
    #[test]
    fn no_network_or_a_bad_server_gives_nothing_quickly() {
        let quick = std::time::Duration::from_secs(3);
        let cases: Vec<(&str, String, std::time::Duration)> = vec![
            ("refused", "http://127.0.0.1:9".into(), quick),
            ("no such name", "http://homeport-warm.invalid".into(), std::time::Duration::from_secs(6)),
            ("server error", serve(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", Default::default()), quick),
            ("not found", serve(b"HTTP/1.1 404 Not Found\r\nContent-Length: 3\r\nConnection: close\r\n\r\nno\n", Default::default()), quick),
            ("too many", serve(b"HTTP/1.1 429 Too Many Requests\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", Default::default()), quick),
            (
                "captive portal",
                serve(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 44\r\nConnection: close\r\n\r\n<html><body>Sign in to Wi-Fi</body></html>\n", Default::default()),
                quick,
            ),
            ("redirect", serve(b"HTTP/1.1 302 Found\r\nLocation: http://login.example/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", Default::default()), quick),
            ("garbage", serve(b"HTTP/1.1 200 OK\r\nContent-Length: 12\r\nConnection: close\r\n\r\n\x00\xff{\"keys\":[\x01\n", Default::default()), quick),
            ("gzip that isn't", serve(b"HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello", Default::default()), quick),
            ("cut short", serve(b"HTTP/1.1 200 OK\r\nContent-Length: 9999\r\nConnection: close\r\n\r\n{\"v\":1", Default::default()), quick),
            ("not http", serve(b"SSH-2.0-OpenSSH_9.6\r\n", Default::default()), quick),
        ];
        for (what, url, limit) in cases {
            let t = std::time::Instant::now();
            assert!(download_from(&url, TITLE, BUILD).is_none(), "{what}");
            assert!(t.elapsed() < limit, "{what}: {:?}", t.elapsed());
        }
    }

    /// A server that answers a byte every half second is given up on by the
    /// time limit (the real fetch: 10 s, on its own thread).
    #[test]
    fn a_slow_trickle_is_given_up_on() {
        let url = serve(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\n0123456789012345678901234567890123456789", std::time::Duration::from_millis(100));
        let t = std::time::Instant::now();
        assert_eq!(get(&address(&url, TITLE, BUILD), 2), Err("timed out".into()));
        assert!(t.elapsed() < std::time::Duration::from_secs(4), "{:?}", t.elapsed());
    }

    /// An address nothing answers (packets dropped): the connection is
    /// given up on within the 3 s connect limit.
    #[test]
    fn a_blackholed_server_is_given_up_on_by_the_connect_limit() {
        let t = std::time::Instant::now();
        assert!(get("http://10.255.255.1/v1/x", 10).is_err());
        assert!(t.elapsed() < std::time::Duration::from_secs(5), "{:?}", t.elapsed());
    }

    /// Sharing off (no server in the environment): no fetch, no thread.
    #[test]
    fn sharing_off_starts_no_fetch() {
        if std::env::var_os("SWRC_WARMSHARE_URL").is_none() {
            assert!(start_download().is_none());
        }
    }

    #[test]
    fn an_answer_is_read_up_to_its_cap_only() {
        assert_eq!(read_capped(&b"12345"[..], 5).unwrap(), b"12345");
        assert_eq!(read_capped(&b""[..], 5).unwrap(), b"");
        assert!(read_capped(&b"123456"[..], 5).is_err());
        // An endless answer (a gzip bomb, unpacked) stops at the cap.
        assert!(read_capped(std::io::repeat(b'x'), 1 << 20).is_err());
    }
}
