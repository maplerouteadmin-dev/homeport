//! Game-specific hook sites: instructions before which the generated code
//! asks the runtime first (`swrc_hle_try` with the site's address; nonzero:
//! the function returns there). A site is used only when the program's main
//! module has the build ID its table is for and the instruction there is the
//! one expected, so any other build is left as it is. The sites are listed
//! in `swrc_hle.json` under their names, and the runtime registers handlers
//! by those names (quirks.rs); entries whose names start with `data:` are
//! addresses the handlers need, not hooks.

use crate::image::Image;

/// One site: its offset in the main module, the instruction word expected
/// there, and the name the runtime's handler is registered under.
struct Site {
    offset: u64,
    word: u32,
    name: &'static str,
}

const fn site(offset: u64, word: u32, name: &'static str) -> Site {
    Site { offset, word, name }
}

/// The Legend of Zelda: Link's Awakening. Sites and their reading come from
/// LAS Recomp (github.com/peiikai/LASRecomp, MIT License, Copyright (c) 2026
/// Peiikai), issue #19 and its owner-call startup hang: see
/// swrc-runtime/src/la_jobs.rs.
const LA_V100: &[Site] = &[
    site(0x10cce50, 0xaa0003e1, "la:delegate_forwarder_28"),
    site(0x10cce30, 0xaa0003e1, "la:delegate_forwarder_30"),
    site(0x15780, 0x910782d3, "la:frame_job_kickoff_x22"),
    site(0x15834, 0x910782d3, "la:frame_job_kickoff_x22"),
    site(0x158e8, 0x910782d3, "la:frame_job_kickoff_x22"),
    site(0x159b0, 0x910782b3, "la:frame_job_kickoff_x21"),
    site(0x1049f08, 0x9100e2a0, "la:owner_call_notify"),
];
/// 1.0.1 and 1.1.0 share one main program.
const LA_V101: &[Site] = &[
    site(0x10ccf20, 0xaa0003e1, "la:delegate_forwarder_28"),
    site(0x10ccf00, 0xaa0003e1, "la:delegate_forwarder_30"),
    site(0x15780, 0x910782d3, "la:frame_job_kickoff_x22"),
    site(0x15834, 0x910782d3, "la:frame_job_kickoff_x22"),
    site(0x158e8, 0x910782d3, "la:frame_job_kickoff_x22"),
    site(0x159b0, 0x910782b3, "la:frame_job_kickoff_x21"),
    site(0x1049fd8, 0x9100e2a0, "la:owner_call_notify"),
];
/// The frame job's vtable while it is live (both versions).
const LA_FRAME_JOB_VTABLE: u64 = 0x1c51308;

/// (main module build ID, sites, data addresses: (offset, name)).
type Table = (&'static str, &'static [Site], &'static [(u64, &'static str)]);
const TABLES: &[Table] = &[
    (
        "AE16F71E002AF8CB059A9A74C4D90F34BA984892",
        LA_V100,
        &[(LA_FRAME_JOB_VTABLE, "data:la:frame_job_vtable")],
    ),
    (
        "909E904AF78AC1B8DEEFE97AB2CCDB51968F0EC7",
        LA_V101,
        &[(LA_FRAME_JOB_VTABLE, "data:la:frame_job_vtable")],
    ),
];

/// The main module's build ID (NSO header 0x40..0x54), as upper-case hex.
fn build_id(nso: &[u8]) -> Option<String> {
    if nso.get(0..4) != Some(b"NSO0") {
        return None;
    }
    Some(nso.get(0x40..0x54)?.iter().map(|b| format!("{b:02X}")).collect())
}

/// Hook sites and data addresses (guest address, name), and the sites that
/// did not match (address, word found) for the log.
pub type Sites = (Vec<(u64, String)>, Vec<(u64, u32)>);

/// Hook sites and data addresses for this program, plus any site that did
/// not match.
pub fn sites(inputs: &[(String, &[u8])], img: &Image) -> Sites {
    let mut out = Vec::new();
    let mut mismatched = Vec::new();
    let Some((_, main)) = inputs.iter().find(|(n, _)| n == "main") else {
        return (out, mismatched);
    };
    let Some(id) = build_id(main) else { return (out, mismatched) };
    let Some(m) = img.modules.iter().find(|m| m.name == "main") else {
        return (out, mismatched);
    };
    let Some((_, table, data)) = TABLES.iter().find(|(t, ..)| *t == id) else {
        return (out, mismatched);
    };
    for s in table.iter() {
        let a = m.base + s.offset;
        let at = (a - img.base) as usize;
        let word = img.raw.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
        if word == Some(s.word) {
            out.push((a, s.name.to_string()));
        } else {
            mismatched.push((a, word.unwrap_or(0)));
        }
    }
    // Data addresses only with every site in place (a half-hooked build would
    // be worse than none).
    if mismatched.is_empty() {
        out.extend(data.iter().map(|(o, n)| (m.base + o, n.to_string())));
    } else {
        out.clear();
    }
    (out, mismatched)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_build_id() {
        let mut nso = vec![0u8; 0x100];
        nso[0..4].copy_from_slice(b"NSO0");
        nso[0x40] = 0x90;
        nso[0x41] = 0x9e;
        assert!(build_id(&nso).unwrap().starts_with("909E"));
        assert_eq!(build_id(&[0u8; 0x100]), None);
    }
}
