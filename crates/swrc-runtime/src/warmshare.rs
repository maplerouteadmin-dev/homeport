//! Shared warm-up lists, the game's side: when Homeport's setting is on, it
//! starts the game with `SWRC_WARMSHARE_URL` (the server) and
//! `SWRC_WARMSHARE_GAME` (`title/build`), and the warm-up thread first
//! fetches the keys other players' games built for this game build and adds
//! them to the warm-up list (`vk::pipeline::merge_into_warm_list`), so they
//! are built in the background like this computer's own. The format:
//! `swrc_profiles::warmshare`. Uploading is Homeport's, after the game
//! closes.
//!
//! Never in the game's way: the fetch runs on the warm-up thread (below the
//! game's in priority), gives up after a few seconds, and any failure
//! (offline, no server, a bad answer) leaves the local list as it was. Keys
//! whose shaders aren't in this game's shader cache are skipped by the
//! warm-up as always; keys whose formats or limits this GPU doesn't support
//! are left out here, before they reach the driver.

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
/// can), within `secs` seconds.
fn get(url: &str, secs: u32) -> Result<Vec<u8>, String> {
    let mut c = std::process::Command::new("curl");
    c.args(["-sS", "-f", "--compressed", "--connect-timeout", "4", "--max-filesize", "64000000", "--max-time"])
        .arg(secs.to_string())
        .arg(url)
        .stdin(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let out = c.output().map_err(|e| format!("curl: {e}"))?;
    if !out.status.success() {
        // Only curl's error number: its words name the server.
        return Err(match out.status.code() {
            Some(7) => "server not reached".into(),
            Some(22) => "server refused".into(),
            Some(28) => "timed out".into(),
            Some(n) => format!("curl error {n}"),
            None => "curl stopped".into(),
        });
    }
    Ok(out.stdout)
}

/// The shared list for this game build, as keys (None: sharing off or the
/// list couldn't be had).
pub fn download() -> Option<Vec<Key>> {
    let (url, title, build) = target()?;
    let body = match get(&address(&url, &title, &build), 10) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("[warmshare] shared list not fetched ({e}); playing with this computer's list");
            return None;
        }
    };
    let shared = match Shared::parse(&body, &title, &build) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[warmshare] shared list not used ({e})");
            return None;
        }
    };
    note_known(&shared.keys);
    Some(shared.keys.iter().filter_map(|k| serde_json::from_str(k).ok()).filter_map(|v| Key::from_json(&v)).collect())
}

/// Remembers keys the server has (pipelines.shared beside the warm-up
/// list), so Homeport doesn't send them back.
fn note_known(keys: &[String]) {
    let path = crate::vk::pipeline::warm_list_file().with_file_name("pipelines.shared");
    let old = std::fs::read_to_string(&path).unwrap_or_default();
    let have: std::collections::HashSet<&str> = old.lines().collect();
    let new: Vec<&String> = keys.iter().filter(|k| !have.contains(k.as_str())).collect();
    if new.is_empty() {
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
        for k in keys {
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
            && key.stages.len() <= 5;
        colors_ok && depth_ok && attribs_ok && streams_ok && state_ok
    }
}

/// Fetches the shared list and adds what this GPU can build to the warm-up
/// list (`usable`: the GPU check, `Caps`, by the caller, which has the GPU).
/// Returns how many keys were new to the list.
pub fn merge(usable: impl FnOnce(Vec<Key>) -> Vec<Key>) -> usize {
    let Some(keys) = download() else { return 0 };
    let total = keys.len();
    let keys = usable(keys);
    let added = crate::vk::pipeline::merge_into_warm_list(&keys);
    eprintln!(
        "[warmshare] shared list: {total} keys, {added} new here{}",
        if keys.len() < total { format!(", {} not for this GPU", total - keys.len()) } else { String::new() }
    );
    added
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
    }
}
