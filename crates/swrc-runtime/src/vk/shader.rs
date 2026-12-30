//! NVN programs to SPIR-V.
//!
//! An NVN shader stage is {code address, control section}. The 0x880-byte
//! control section gives the code length (+0x704) and where the program's
//! constants (bank c1) start in the code (+0x700); a fragment shader's
//! early depth test flag is control byte +0x718 bit 0, a compute shader's
//! workgroup size is at +0x748. Graphics code starts with a 0x30-byte header
//! before the Maxwell program header (SPH); compute code has neither.
//! (Layout as documented by totk-pc-recomp / MacNativeGames, MIT.)
//!
//! Translation runs in `swrc_xlate --serve` (Ryujinx's translator, see
//! tools/xlate), one child process kept for the whole run. Results are kept
//! in memory and on disk, keyed by a hash of everything that affects them.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const CONTROL_SIZE: usize = 0x880;
const CODE_SKIP: usize = 0x30;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Stage {
    Vertex,
    TessControl,
    TessEval,
    Geometry,
    Fragment,
    Compute,
}

impl Stage {
    /// The stage of a translation key ("vs_...", "ps_..._v...").
    pub fn from_key(key: &str) -> Option<Stage> {
        Some(match key.split('_').next()? {
            "vs" => Stage::Vertex,
            "tcs" => Stage::TessControl,
            "tes" => Stage::TessEval,
            "gs" => Stage::Geometry,
            "ps" => Stage::Fragment,
            "cs" => Stage::Compute,
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            Stage::Vertex => "vs",
            Stage::TessControl => "tcs",
            Stage::TessEval => "tes",
            Stage::Geometry => "gs",
            Stage::Fragment => "ps",
            Stage::Compute => "cs",
        }
    }
}

static TRIM_CONTROL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// For titles on an older NVN whose control sections are shorter than
/// CONTROL_SIZE (Super Mario Odyssey: 0x848, the word at 0x20): the bytes
/// read past a section's end are zeroed. They are the shader file's next
/// record, which holds addresses once the file is loaded, so a shader's
/// cache key differed from the one `swrc shaders` prepared. Not for every
/// title: it changes the keys of caches in use. Breath of the Wild's
/// sections are 0x7d1 bytes, and what follows held addresses that differed
/// from run to run for the shaders it streams in: 35 to 70 of them were
/// translated again in every run, each draw waiting for its shader (30 to
/// 130 ms on a PC, a hitch while the camera turned). Translations cached
/// under the old key are taken over (`Translator::adopt`).
pub fn set_trim_control(on: bool) {
    TRIM_CONTROL.store(on, std::sync::atomic::Ordering::Relaxed);
}

static FEEDBACK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Titles that capture vertex outputs with transform feedback (Pokémon
/// Scarlet and Violet skin their characters so): vertex programs with a
/// feedback layout in their control section are translated to store those
/// outputs (`Program::tfb_layout`). Off for the others, whose control
/// sections were never read there.
pub fn set_feedback(on: bool) {
    FEEDBACK.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Whether transform feedback is emulated (per game, quirks.rs).
pub fn feedback() -> bool {
    FEEDBACK.load(std::sync::atomic::Ordering::Relaxed)
}

/// One stage of an NVN program, read from guest memory.
#[derive(Clone, Debug)]
pub struct Program {
    pub stage: Stage,
    pub control: Vec<u8>,
    /// The code the translator sees (graphics: from the SPH on).
    pub code: Vec<u8>,
    /// Shared: every draw binds the same bytes (uploaded once per slot).
    pub c1: Arc<[u8]>,
    /// The whole control section, when trimming (`set_trim_control`)
    /// zeroed some of it: for the key translations were cached under before.
    pub untrimmed: Option<Arc<[u8]>>,
}

impl Program {
    /// Parses a stage from its control section and the code (from its start,
    /// at least as long as the control section says).
    pub fn parse(control: &[u8], code: &[u8]) -> Result<Program, String> {
        Self::parse_as(control, code, None)
    }

    /// As `parse`, with the stage known when the title says it (a program
    /// bound as compute alone is compute: its code starts with instructions,
    /// whose word at 0x30 can look like a graphics header).
    pub fn parse_as(control: &[u8], code: &[u8], known: Option<Stage>) -> Result<Program, String> {
        if control.len() < CONTROL_SIZE {
            return Err("short control section".into());
        }
        let rd = |o: usize| u32::from_le_bytes(control[o..o + 4].try_into().unwrap()) as usize;
        let (c1_off, length) = (rd(0x700), rd(0x704));
        if length > code.len() || c1_off > length {
            return Err(format!("bad control section (code length 0x{length:x}, c1 at 0x{c1_off:x})"));
        }
        // A graphics program has a Maxwell header after its 0x30-byte prefix.
        let sph = code.get(CODE_SKIP..CODE_SKIP + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
        let stage = known.unwrap_or(match sph.map(|w| (w & 0x1F, (w >> 10) & 0xF)) {
            Some((2, _)) => Stage::Fragment,
            // (The header's shader type, as the translator reads it; the
            // NVN stage number at control +0x714 agrees.)
            Some((1, 1)) => Stage::Vertex,
            Some((1, 2)) => Stage::TessControl,
            Some((1, 3)) => Stage::TessEval,
            Some((1, 4)) => Stage::Geometry,
            _ => Stage::Compute,
        });
        let start = if stage == Stage::Compute { 0 } else { CODE_SKIP };
        if start >= length {
            return Err("empty program".into());
        }
        let mut control = control[..CONTROL_SIZE].to_vec();
        // The section's own size, when it says less than we read (see
        // `set_trim_control`): what follows belongs to something else.
        let own = rd(0x20);
        let mut untrimmed = None;
        if TRIM_CONTROL.load(std::sync::atomic::Ordering::Relaxed) && (0x760..CONTROL_SIZE).contains(&own) && control[own..].iter().any(|b| *b != 0) {
            untrimmed = Some(Arc::from(control.as_slice()));
            control[own..].fill(0);
        }
        Ok(Program {
            stage,
            control,
            code: code[start..length].to_vec(),
            c1: code[c1_off..length].into(),
            untrimmed,
        })
    }

    pub fn early_fragment_tests(&self) -> bool {
        self.stage == Stage::Fragment && self.control[0x718] & 1 != 0
    }

    pub fn local_size(&self) -> [u32; 3] {
        std::array::from_fn(|i| u32::from_le_bytes(self.control[0x748 + 4 * i..0x74C + 4 * i].try_into().unwrap()))
    }

    /// A compute shader's shared memory per work group in bytes (control
    /// +0x754, what Maxwell allocates; 0 for shaders using none), when
    /// known. Without it the translator declares its 48 KB default, past
    /// some GPUs' limit (32 KB on Apple's) and costly in occupancy on the
    /// others. Project Dodo (MIT) found the field (its nvn_shaders.cpp).
    pub fn shared_memory_size(&self) -> Option<u32> {
        if self.stage != Stage::Compute {
            return None;
        }
        let bytes = u32::from_le_bytes(self.control[0x754..0x758].try_into().unwrap());
        (1..=0xC000).contains(&bytes).then_some(bytes)
    }

    /// A vertex program's transform feedback layout, from its control
    /// section: each buffer's stride and the output words it captures, in
    /// Maxwell's form (the attribute word of each 32-bit word of a record,
    /// 0x20 + 4 k + c for generic output k's component c; 0xff: none). The
    /// fields as KarPur read them on Violet 4.0.0 (github.com/Grunttanamo/KarPur,
    /// docs/progress-archive-de.md, 1 November; MIT) and nxnative did
    /// (dm/tools/dmsh_build.py `tf_layout`; MIT): u16 strides at +0x6dc, a
    /// flag per buffer at +0x6e8, the buffer count at +0x6ec, and per buffer
    /// b, output j: its generic output (0x20 + k) at +0xdc + 0x80 b + j, its
    /// first component at +0x2dc + 0x80 b + j and its component count at
    /// +0x4dc + 0x80 b + j (outputs end at a count of 0).
    pub fn tfb_layout(&self) -> Option<([u32; 4], [[u8; 128]; 4])> {
        if self.stage != Stage::Vertex || !FEEDBACK.load(std::sync::atomic::Ordering::Relaxed) {
            return None;
        }
        let c = &self.control;
        let buffers = (c[0x6ec] as usize).min(4);
        if buffers == 0 {
            return None;
        }
        let mut strides = [0u32; 4];
        let mut locs = [[0xffu8; 128]; 4];
        for b in 0..buffers {
            strides[b] = u16::from_le_bytes([c[0x6dc + 2 * b], c[0x6dd + 2 * b]]) as u32;
            let mut word = 0usize;
            for j in 0..0x80 {
                let (attr, first, n) = (c[0xdc + 0x80 * b + j], c[0x2dc + 0x80 * b + j], c[0x4dc + 0x80 * b + j]);
                if n == 0 || !(0x20..0x40).contains(&attr) || first + n > 4 {
                    break;
                }
                for k in 0..n {
                    if word < 128 {
                        locs[b][word] = 0x20 + 4 * (attr - 0x20) + first + k;
                    }
                    word += 1;
                }
            }
        }
        strides.iter().any(|s| *s > 0).then_some((strides, locs))
    }

    /// A tessellation evaluation program's mode, from the control section's
    /// OpenGL enums: the domain at +0x738 (QUADS, TRIANGLES, ISOLINES), the
    /// spacing at +0x73c (EQUAL, FRACTIONAL_ODD, FRACTIONAL_EVEN) and the
    /// winding at +0x744 (CW, CCW). For the translator: domain 0 lines,
    /// 1 triangles, 2 quads; spacing 0 equal, 1 odd, 2 even; clockwise.
    /// Mario Golf: Super Rush's ground is 7, 0x202, 0x900; an effect on
    /// Mario Tennis Aces' map 7, 0x8e7c, 0x900 (with a triangle geometry
    /// shader after them: read as lines, NVIDIA's driver crashed on it).
    pub fn tess_mode(&self) -> Option<[u32; 3]> {
        if self.stage != Stage::TessEval {
            return None;
        }
        let rd = |o: usize| u32::from_le_bytes(self.control[o..o + 4].try_into().unwrap());
        let domain = match rd(0x738) {
            7 => 2,
            0x8E7A => 0,
            _ => 1,
        };
        let spacing = match rd(0x73c) {
            0x8E7B => 1,
            0x8E7C => 2,
            _ => 0,
        };
        Some([domain, spacing, u32::from(rd(0x744) != 0x901)])
    }

    /// The translation job's fields that come from the program itself.
    fn job_fields(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut job = serde_json::Map::new();
        if self.stage == Stage::Compute && tex_from_images() {
            job.insert("tex_from_images".into(), true.into());
        }
        if keep_memory_loads() {
            job.insert("keep_memory_loads".into(), true.into());
        }
        if bindless_predicated() {
            job.insert("bindless_predicated".into(), true.into());
        }
        if self.stage == Stage::Compute && unfolded_compute() {
            job.insert("debug".into(), true.into());
        }
        if self.stage == Stage::Fragment && texture_table() != 0 {
            job.insert("tex_table".into(), texture_table().into());
        }
        if let Some((strides, locs)) = self.tfb_layout() {
            let hex = |l: &[u8; 128]| l.iter().map(|b| format!("{b:02x}")).collect::<String>();
            job.insert(
                "tfb".into(),
                serde_json::json!({ "strides": strides.to_vec(), "locs": locs.iter().map(hex).collect::<Vec<_>>() }),
            );
        }
        if self.early_fragment_tests() {
            job.insert("early_fragment_tests".into(), true.into());
        }
        if let Some(mode) = self.tess_mode() {
            job.insert("tess".into(), mode.to_vec().into());
        }
        if self.stage == Stage::Compute {
            job.insert("local".into(), self.local_size().to_vec().into());
            if let Some(bytes) = self.shared_memory_size() {
                job.insert("shared".into(), bytes.into());
            }
        }
        job
    }

    /// Whether a pixel program's header says pixel in both places (its
    /// type, and the shader type the translator goes by: 5). Not so for
    /// one of Super Mario 3D World's files, translated by Prepare as a
    /// vertex shader under a pixel key (see `Translated::stage_agrees`).
    pub fn header_agrees(&self) -> bool {
        self.stage != Stage::Fragment || self.code.get(0..4).map(|b| (u32::from_le_bytes(b.try_into().unwrap()) >> 10) & 0xF) == Some(5)
    }

    /// Cache key: everything translation depends on.
    pub fn key(&self) -> String {
        self.key_with(&self.control)
    }

    /// The key before the control section was trimmed, if it was.
    pub fn untrimmed_key(&self) -> Option<String> {
        self.untrimmed.as_deref().map(|c| self.key_with(c))
    }

    /// A key from only what the translation is made from: the stage, the
    /// code, c1 and the job's fields (from a few words of the control
    /// section), not the rest of the control section. Games change parts
    /// of it that the translation doesn't use once they have loaded a
    /// shader file: Animal Crossing's agl and Park_Proc programs are
    /// followed by a record holding addresses, Pokémon Sword/Shield write
    /// a word of their own at 0x7D0 (the same in the file for 59 programs
    /// with the same code). Their keys in play differ from Prepare's; this
    /// one doesn't (for finding Prepare's translation, `ALIKE`).
    pub fn alike_key(&self) -> String {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        "alike".hash(&mut h);
        self.stage.hash(&mut h);
        tex_from_images().hash(&mut h);
        keep_memory_loads().hash(&mut h);
        bindless_predicated().hash(&mut h);
        if vote_keys() && has_vote(&self.code) {
            "votes kept where they are".hash(&mut h);
        }
        serde_json::Value::Object(self.job_fields()).to_string().hash(&mut h);
        self.code.hash(&mut h);
        self.c1.hash(&mut h);
        format!("{}_{:016x}", self.stage.name(), h.finish())
    }

    fn key_with(&self, control: &[u8]) -> String {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.stage.hash(&mut h);
        // Compute translations cached before their shared memory was sized
        // (they declare 48 KB) are not reused.
        if self.stage == Stage::Compute {
            "shared memory sized".hash(&mut h);
        }
        // Compute translations with texture types from their images (per
        // game) are kept apart.
        if self.stage == Stage::Compute && tex_from_images() {
            "texture types from images".hash(&mut h);
        }
        // Translations with memory loads kept in place (per game) too.
        if keep_memory_loads() {
            "memory loads kept in place".hash(&mut h);
        }
        if bindless_predicated() {
            "bindless handles through predicated moves".hash(&mut h);
        }
        if self.stage == Stage::Compute && unfolded_compute() {
            "compute expressions unfolded".hash(&mut h);
        }
        if self.stage == Stage::Fragment && texture_table() != 0 {
            ("texture tables in uniform buffers", texture_table()).hash(&mut h);
            // 0.4.9: indexed non-uniformly (AMD GPUs; the translator's
            // QueryHostSupportsShaderNonUniformIndexing). Older translations
            // are made again. OLD_TABLE_KEYS: the key before, for `swrc
            // shaders` to carry a game's lists over (SWRC_KEY_MAP).
            if !OLD_TABLE_KEYS.load(std::sync::atomic::Ordering::Relaxed) {
                "indexed non-uniformly".hash(&mut h);
            }
        }
        // Translations that store captured outputs are kept apart.
        if self.tfb_layout().is_some() {
            "transform feedback".hash(&mut h);
        }
        if vote_keys() && has_vote(&self.code) {
            "votes kept where they are".hash(&mut h);
        }
        control.hash(&mut h);
        self.code.hash(&mut h);
        self.c1.hash(&mut h);
        let a = h.finish();
        self.code.len().hash(&mut h);
        format!("{}_{a:016x}{:08x}", self.stage.name(), h.finish() as u32)
    }
}

/// Whether Maxwell code has a VOTE instruction (ballots, all, any): a word
/// whose top 13 bits are 0101000011011. A scheduling word that looks like
/// one only makes a new key.
pub fn has_vote(code: &[u8]) -> bool {
    code.chunks_exact(8).any(|w| u64::from_le_bytes(w.try_into().unwrap()) >> 51 == 0b0101000011011)
}

static VOTE_KEYS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Per game (quirks.rs): programs with a VOTE instruction get new keys, for
/// the translator's newer handling of them (0.4.21: a ballot, vote or
/// shuffle result is not folded into its one use, which could be inside a
/// branch only some lanes take; Legends Z-A's culling counted one lane for
/// a whole subgroup and its trees and props blinked or were missing on a
/// Steam Deck, a player's analysis: GitHub issue #3). Older translations
/// are made again. Other games keep theirs until their caches are made
/// again. SWRC_VOTE_KEYS=1: in any game (testing).
pub fn set_vote_keys(on: bool) {
    VOTE_KEYS.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn vote_keys() -> bool {
    VOTE_KEYS.load(std::sync::atomic::Ordering::Relaxed) || crate::env_flag!("SWRC_VOTE_KEYS")
}

static TEX_FROM_IMAGES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Per game (quirks.rs): a compute shader's texture handle that is on no
/// table takes the type of the image the shader uses on that handle (the
/// translator's "tex_from_images"), not 2D. SWRC_NO_TEX_FROM_IMAGES=1: off.
pub fn set_tex_from_images(on: bool) {
    TEX_FROM_IMAGES.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn tex_from_images() -> bool {
    TEX_FROM_IMAGES.load(std::sync::atomic::Ordering::Relaxed) && !crate::env_flag!("SWRC_NO_TEX_FROM_IMAGES")
}

static KEEP_MEMORY_LOADS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Per game (quirks.rs): loads from memory a shader can also write (shared,
/// local, storage and global memory, images) stay where the Maxwell code
/// has them, not folded into their one use (the translator's
/// "keep_memory_loads"). Folded, a load moved past stores to the same
/// place and read what they wrote. SWRC_NO_KEEP_MEMORY_LOADS=1: off.
pub fn set_keep_memory_loads(on: bool) {
    KEEP_MEMORY_LOADS.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn keep_memory_loads() -> bool {
    KEEP_MEMORY_LOADS.load(std::sync::atomic::Ordering::Relaxed) && !crate::env_flag!("SWRC_NO_KEEP_MEMORY_LOADS")
}

static UNFOLDED_COMPUTE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Per game (quirks.rs `set_shader_keys`): compute shaders translated
/// without expression folding (the translator's DebugMode), operations in
/// the Maxwell code's order. Folded, a chain of multiply-adds became one
/// expression at its last use: Tomodachi Life's face paint editor runs a
/// small neural network whose dot products were then evaluated one output
/// after another, every input they share held in a register meanwhile
/// (~1,500 live values; a Steam Deck's driver spilled up to 5,180 registers
/// a shader and a run took 16 ms of GPU time). SWRC_NO_UNFOLDED_COMPUTE=1:
/// off.
pub fn set_unfolded_compute(on: bool) {
    UNFOLDED_COMPUTE.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn unfolded_compute() -> bool {
    (UNFOLDED_COMPUTE.load(std::sync::atomic::Ordering::Relaxed) || crate::env_flag!("SWRC_UNFOLDED_COMPUTE")) && !crate::env_flag!("SWRC_NO_UNFOLDED_COMPUTE")
}

static COMPUTE_WAITS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Per game: compute shaders are translated when first dispatched, the
/// dispatch waiting, instead of being skipped while a background translator
/// has them. Final Fantasy Resonance reads back what its compute passes
/// write (a list of requests, count first); with a dispatch left out on a
/// first launch (no shaders cached), the CPU read a list never written and
/// crashed in game code (function 0x9653350, a read at guest 0x104) a few
/// hundred frames in. SWRC_NO_COMPUTE_WAITS=1: off.
pub fn set_compute_waits(on: bool) {
    COMPUTE_WAITS.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn compute_waits() -> bool {
    COMPUTE_WAITS.load(std::sync::atomic::Ordering::Relaxed) && !crate::env_flag!("SWRC_NO_COMPUTE_WAITS")
}

static MASK_UNWRITTEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Per game: colour targets a fragment shader doesn't write are left as
/// they are (write mask 0), as on the console and in Ryujinx; Vulkan leaves
/// what lands there undefined. Tears of the Kingdom binds one image as two
/// targets of a pass and writes neither (SWRC_NO_MASK_UNWRITTEN=1: off).
pub fn set_mask_unwritten(on: bool) {
    MASK_UNWRITTEN.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn mask_unwritten() -> bool {
    MASK_UNWRITTEN.load(std::sync::atomic::Ordering::Relaxed) && !crate::env_flag!("SWRC_NO_MASK_UNWRITTEN")
}

/// Whether `p` may be left to the background translators.
fn may_wait_in_background(p: &Program) -> bool {
    !super::pipeline::draws_wait() && !(p.stage == Stage::Compute && compute_waits())
}

static BINDLESS_PREDICATED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

static UFLT_MAX_KEYS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Per game (quirks::set_shader_keys): its unsigned float target variants
/// ("uflt") get new keys, for the translator's newer store of them (values
/// too big kept finite, 0.4.18): older translations are made again, at
/// Prepare from its lists. Other games keep theirs until their caches are
/// made again. SWRC_UFLT_MAX_KEYS=1: in any game (testing).
pub fn set_uflt_max_keys(on: bool) {
    UFLT_MAX_KEYS.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Keys as before 0.4.9 for programs indexing a texture table (`key_with`).
pub static OLD_TABLE_KEYS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

static TEXTURE_TABLE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Per game (quirks.rs): the entries (8 bytes each) of a table of texture
/// handles in one of the game's own uniform buffers that a pixel shader
/// indexes. The translator takes 32, and clamps the index to the last one:
/// Tomodachi Life's ground, whose first handle is entry 32, had one texture
/// for grass, paving and markings alike. 0: as before.
pub fn set_texture_table(entries: u32) {
    TEXTURE_TABLE.store(entries, std::sync::atomic::Ordering::Relaxed);
}

pub fn texture_table() -> u32 {
    TEXTURE_TABLE.load(std::sync::atomic::Ordering::Relaxed)
}

/// Per game (quirks.rs): a bindless texture handle set by predicated moves
/// (one per predicate, the texture instruction under the same one) is
/// followed to its constant buffer words (the translator's
/// "bindless_predicated"). Otherwise the fetch is dropped and reads 0.
/// SWRC_NO_BINDLESS_PREDICATED=1: off.
pub fn set_bindless_predicated(on: bool) {
    BINDLESS_PREDICATED.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn bindless_predicated() -> bool {
    BINDLESS_PREDICATED.load(std::sync::atomic::Ordering::Relaxed) && !crate::env_flag!("SWRC_NO_BINDLESS_PREDICATED")
}

/// A resource the SPIR-V binds (from res.json).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Binding {
    pub binding: u32,
    /// Constant bank (cbufs) or storage slot, or texture handle (textures).
    pub slot: i64,
    pub kind: u32,
    /// Array length (textures and images).
    pub count: u32,
    /// Storage buffers: byte offset of their {address, size} descriptor in
    /// the driver constant bank (c0), or -1.
    pub cb_offset: i64,
    /// Textures: an image without its sampler (a separate texture).
    pub separate: bool,
    /// Storage buffers: written by the shader (flags bit 0; not said: yes).
    pub written: bool,
    /// Textures: the constant bank their handle is read from, where it is
    /// one of the program's own uniform buffers and not the driver's (`slot`
    /// is the handle's word in it).
    pub bank: Option<u32>,
}

#[derive(Clone, Debug, Default)]
pub struct Translated {
    pub spirv: Vec<u32>,
    pub cbufs: Vec<Binding>,
    pub sbufs: Vec<Binding>,
    pub textures: Vec<Binding>,
    pub images: Vec<Binding>,
    pub notes: Vec<String>,
    /// Transform feedback, emulated (a vertex shader with captured outputs):
    /// feedback buffer i is storage binding `tfe_base + i`; -1: none.
    pub tfe_base: i32,
    /// Fragment shaders: the components each colour output writes (4 bits
    /// per output, Ryujinx's FragmentOutputMap); None when not known.
    pub frag_out_map: Option<u32>,
}

impl Translated {
    /// The stage of its SPIR-V's entry point (its execution model: 0 vertex
    /// .. 4 fragment, 5 compute).
    pub fn execution_model(&self) -> Option<u32> {
        let w = &self.spirv;
        let mut i = 5;
        while i < w.len() {
            let (op, n) = (w[i] & 0xffff, (w[i] >> 16) as usize);
            if op == 15 {
                return w.get(i + 1).copied();
            }
            if n == 0 {
                return None;
            }
            i += n;
        }
        None
    }

    /// Whether its SPIR-V is for the stage its key says. Prepare once
    /// translated a program whose header says "pixel" in one place and
    /// "vertex" in another (Super Mario 3D World, ps_972a631b1a1dbf116092cc10,
    /// never drawn with): its vertex SPIR-V built as a fragment library
    /// crashed the Steam Deck's driver, in Prepare and then at every start.
    pub fn stage_agrees(&self, key: &str) -> bool {
        let want = match Stage::from_key(key) {
            Some(Stage::Vertex) => 0,
            Some(Stage::TessControl) => 1,
            Some(Stage::TessEval) => 2,
            Some(Stage::Geometry) => 3,
            Some(Stage::Fragment) => 4,
            Some(Stage::Compute) => 5,
            None => return false,
        };
        self.execution_model() == Some(want)
    }
}

/// In a shader cache: shaders the graphics driver crashed on while
/// `swrc prebuild` built them (one a line), left out of the shader
/// libraries and the warm-up from then on, in Prepare and in play.
pub const DRIVER_SKIP: &str = "driver_skip.list";

/// The cache's DRIVER_SKIP list, read once.
pub fn driver_skips() -> &'static std::collections::HashSet<String> {
    static SKIPS: std::sync::OnceLock<std::collections::HashSet<String>> = std::sync::OnceLock::new();
    SKIPS.get_or_init(|| {
        let dir = std::env::var_os("SWRC_SHADER_CACHE").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("shader_cache"));
        std::fs::read_to_string(dir.join(DRIVER_SKIP)).unwrap_or_default().split_whitespace().map(str::to_string).collect()
    })
}

fn parse_res(json: &[u8]) -> Result<Translated, String> {
    let v: serde_json::Value = serde_json::from_slice(json).map_err(|e| format!("res.json: {e}"))?;
    let list = |name: &str, slot: &str| -> Vec<Binding> {
        v[name]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|e| Binding {
                        binding: e["binding"].as_u64().unwrap_or(0) as u32,
                        slot: e[slot].as_i64().unwrap_or(-1),
                        kind: e["type"].as_u64().unwrap_or(0) as u32,
                        count: e["array"].as_u64().unwrap_or(1) as u32,
                        // Ryujinx gives the offset in 32-bit words.
                        cb_offset: e["cb_offset"]
                            .as_i64()
                            .filter(|_| e["cb_slot"].as_i64() == Some(0))
                            .map(|w| w * 4)
                            .unwrap_or(-1),
                        separate: e["separate"].as_bool().unwrap_or(false),
                        written: e["flags"].as_u64().is_none_or(|f| f & 1 != 0),
                        // (A handle joined from two words has two banks: not
                        // seen from uniform buffers.)
                        bank: e["cbuf_slot"].as_i64().filter(|b| (3..0x20).contains(b)).map(|b| b as u32),
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    Ok(Translated {
        spirv: Vec::new(),
        cbufs: list("cbufs", "slot"),
        sbufs: list("sbufs", "slot"),
        textures: list("textures", "handle"),
        images: list("images", "handle"),
        notes: v["notes"]
            .as_array()
            .map(|a| a.iter().filter_map(|n| n.as_str().map(String::from)).collect())
            .unwrap_or_default(),
        tfe_base: v["tfe_base"].as_i64().unwrap_or(-1) as i32,
        frag_out_map: v["frag_out_map"].as_u64().map(|m| m as u32),
    })
}

/// `json` with every character past ASCII written as a \u escape: the
/// request line is plain ASCII whatever code page swrc_xlate reads its input
/// in. (.NET on Windows read it in the console's code page, so a game folder
/// with Japanese in its name gave paths that didn't exist, and every shader
/// translated in play failed: Golf Story ゴルフストーリー, a grey screen.)
fn ascii_json(json: &str) -> std::borrow::Cow<'_, str> {
    if json.is_ascii() {
        return json.into();
    }
    let mut out = String::with_capacity(json.len() + 16);
    for c in json.chars() {
        if c.is_ascii() {
            out.push(c);
        } else {
            let mut units = [0u16; 2];
            for u in c.encode_utf16(&mut units) {
                out.push_str(&format!("\\u{u:04x}"));
            }
        }
    }
    out.into()
}

struct Service {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Service {
    /// One request, one answer line. An error: the process is gone.
    fn ask(&mut self, req: &str) -> std::io::Result<String> {
        writeln!(self.stdin, "{}", ascii_json(req))?;
        self.stdin.flush()?;
        let mut bytes = Vec::new();
        self.stdout.read_until(b'\n', &mut bytes)?;
        // (An older swrc_xlate answers in the console's code page.)
        let line = String::from_utf8_lossy(&bytes).into_owned();
        // (Cut off, or nothing at all: it ended.)
        if !line.ends_with('\n') {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        Ok(line)
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// What the errors of a swrc_xlate that died (or didn't start) begin with:
/// they say nothing about the shader, which is asked for again later.
const STOPPED: &str = "swrc_xlate stopped";

/// Calls in a row without an answer after which Prepare's translator gives
/// up on swrc_xlate (it can't leave a shader for later).
const GIVE_UP: u32 = 8;

/// How long something that failed is left alone: 1, 2, 4... up to 32
/// seconds.
#[derive(Clone, Copy, Default)]
struct Backoff {
    failures: u32,
    until: Option<Instant>,
}

impl Backoff {
    fn failed(&mut self, now: Instant) {
        self.until = Some(now + Duration::from_secs(1 << self.failures.min(5)));
        self.failures += 1;
    }

    fn left(&self, now: Instant) -> Duration {
        self.until.map_or(Duration::ZERO, |t| t.saturating_duration_since(now))
    }
}

/// Shaders at which swrc_xlate stopped, and when each may be tried again.
static AGAIN: std::sync::Mutex<Option<HashMap<String, Backoff>>> = std::sync::Mutex::new(None);

fn try_again_later(key: &str) {
    AGAIN.lock().unwrap().get_or_insert_with(HashMap::new).entry(key.to_string()).or_default().failed(Instant::now());
}

fn must_wait(key: &str) -> bool {
    AGAIN.lock().unwrap().as_ref().and_then(|m| m.get(key)).is_some_and(|b| !b.left(Instant::now()).is_zero())
}

/// Translates programs, with memory and disk caches.
pub struct Translator {
    tool: Option<PathBuf>,
    service: Option<Service>,
    /// swrc_xlate stopped, or didn't start, twice running.
    restart: Backoff,
    /// On a thread of its own, which sleeps until swrc_xlate may start again.
    sleeps: bool,
    dir: PathBuf,
    cache: HashMap<String, Arc<Translated>>,
    /// Shaders not translated yet go to background translators, and this
    /// one answers PENDING meanwhile (false for those translators, and with
    /// SWRC_SYNC_SHADERS=1).
    background: bool,
}

/// The error while a shader is being translated in the background: the
/// draws using it are skipped until it is ready (translating one took
/// ~27 ms on the GPU thread, several at once when a battle or move effect
/// first appears).
pub const PENDING: &str = "shader translation pending";

type Job = (String, Program, serde_json::Map<String, serde_json::Value>);
/// A queued job, with its count in the "Building shaders" strip.
type Queued = (Job, Option<crate::shaderbar::Job>);

/// Keys being translated in the background.
static IN_FLIGHT: std::sync::Mutex<Option<std::collections::HashSet<String>>> = std::sync::Mutex::new(None);

/// Queues a translation for the background translators (two, each with its
/// own swrc_xlate service).
fn translate_in_background(dir: &Path, job: Job) {
    static TX: std::sync::OnceLock<std::sync::Mutex<std::sync::mpsc::Sender<Queued>>> = std::sync::OnceLock::new();
    {
        let mut f = IN_FLIGHT.lock().unwrap();
        if !f.get_or_insert_with(Default::default).insert(job.0.clone()) {
            return;
        }
    }
    let tx = TX.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<Queued>();
        let rx = Arc::new(std::sync::Mutex::new(rx));
        for i in 0..2 {
            let rx = rx.clone();
            let dir = dir.to_path_buf();
            let _ = std::thread::Builder::new().name(format!("swrc-xlate-{i}")).spawn(move || {
                let mut t = Translator {
                    tool: find_tool(),
                    service: None,
                    restart: Backoff::default(),
                    sleeps: true,
                    dir,
                    cache: HashMap::new(),
                    background: false,
                };
                loop {
                    let job = rx.lock().unwrap().recv();
                    let Ok(((key, p, extra), mut counted)) = job else { return };
                    crate::shaderbar::begin(&mut counted);
                    let started = std::time::Instant::now();
                    slow_down(&key);
                    let r = t.translate_with(&p, &extra);
                    if let Ok(tr) = &r {
                        PRELOADED.lock().unwrap().get_or_insert_with(HashMap::new).insert(key.clone(), tr.clone());
                    }
                    if crate::env_flag!("SWRC_SLOWFRAMES") {
                        eprintln!(
                            "[shaders] {key} translated in the background in {:.1} ms{}",
                            started.elapsed().as_secs_f64() * 1000.0,
                            if r.is_err() { " (failed)" } else { "" }
                        );
                    }
                    // A failure is retried on its next use, synchronously
                    // reported then by the main translator.
                    // (Where swrc_xlate stopped: translated again, after a
                    // while.)
                    match r {
                        Err(e) if e.starts_with(STOPPED) => try_again_later(&key),
                        Err(e) => {
                            FAILED.lock().unwrap().get_or_insert_with(HashMap::new).insert(key.clone(), e);
                        }
                        Ok(_) => {}
                    }
                    IN_FLIGHT.lock().unwrap().get_or_insert_with(Default::default).remove(&key);
                }
            });
        }
        std::sync::Mutex::new(tx)
    });
    let _ = tx.lock().unwrap().send((job, crate::shaderbar::translation_queued()));
}

/// SWRC_SLOW_SHADERS=ms[:from-to[:key]] (debugging): each background
/// translation takes this much longer, only in these frames and for keys with
/// this in them if given: a first visit as on a slow or busy machine.
fn slow_down(key: &str) {
    static SLOW: std::sync::LazyLock<Option<(u64, u64, u64, String)>> = std::sync::LazyLock::new(|| {
        let v = crate::envs::var("SWRC_SLOW_SHADERS")?;
        let mut p = v.split(':');
        let ms = p.next()?.parse().ok()?;
        let (from, to) = p.next().and_then(|r| r.split_once('-')).unwrap_or(("0", "999999999"));
        Some((ms, from.parse().ok()?, to.parse().ok()?, p.next().unwrap_or("").to_string()))
    });
    if let Some((ms, from, to, k)) = &*SLOW {
        let now = crate::nvn::presents();
        let hit = now >= *from && now <= *to && key.contains(k.as_str());
        eprintln!("[shaders] frame {now} {key} {}", if hit { "held back" } else { "translated" });
        if hit {
            std::thread::sleep(std::time::Duration::from_millis(*ms));
        }
    }
}

/// Background translations that failed, with their errors.
static FAILED: std::sync::Mutex<Option<HashMap<String, String>>> = std::sync::Mutex::new(None);

/// Where swrc_xlate is: SWRC_XLATE, beside the executable, or target/xlate.
pub fn find_tool() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("SWRC_XLATE") {
        return Some(PathBuf::from(p));
    }
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    // A self-contained build (`dotnet publish -r linux-x64 --self-contained`,
    // what the Linux release ships: SteamOS has no .NET) is a plain
    // executable; otherwise the framework-dependent dll, run with dotnet.
    let names: &[&str] = if cfg!(windows) {
        &["swrc_xlate.exe", "swrc_xlate.dll"]
    } else {
        &["swrc_xlate", "swrc_xlate.dll"]
    };
    ["", "xlate/", "../xlate/", "../../xlate/"]
        .iter()
        .flat_map(|sub| names.iter().map(move |n| dir.join(format!("{sub}{n}"))))
        .find(|p| p.is_file())
}

impl Translator {
    /// `dir` holds the disk cache (SPIR-V and resource maps).
    pub fn new(dir: &Path) -> Translator {
        // Work folders another process left (tmp-<pid>-<n>: one stopped
        // mid-translation, as Skip on the one-time graphics step does).
        let own = format!("tmp-{}-", std::process::id());
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with("tmp-") && !name.starts_with(&own) {
                let _ = std::fs::remove_dir_all(e.path()).or_else(|_| std::fs::remove_file(e.path()));
            }
        }
        preload(dir);
        Translator {
            tool: find_tool(),
            service: None,
            restart: Backoff::default(),
            sleeps: false,
            dir: dir.to_path_buf(),
            cache: HashMap::new(),
            background: !crate::env_flag!("SWRC_SYNC_SHADERS"),
        }
    }

    fn service(&mut self) -> Result<&mut Service, String> {
        if self.service.is_none() {
            let tool = self.tool.clone().ok_or("swrc_xlate was not found (build tools/xlate, or set SWRC_XLATE)")?;
            let mut cmd = if tool.extension().is_some_and(|e| e == "dll") {
                let mut c = Command::new("dotnet");
                c.arg(&tool);
                c
            } else {
                Command::new(&tool)
            };
            cmd.arg("--serve").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000);
            }
            let mut child = cmd.spawn().map_err(|e| format!("starting swrc_xlate: {e}"))?;
            let stdin = child.stdin.take().ok_or("swrc_xlate stdin")?;
            let stdout = BufReader::new(child.stdout.take().ok_or("swrc_xlate stdout")?);
            self.service = Some(Service { child, stdin, stdout });
        }
        Ok(self.service.as_mut().unwrap())
    }

    /// Sends a job to swrc_xlate and returns its answer. One that died (a
    /// Steam Deck out of memory, say) is started again, once in a call and
    /// then ever more rarely: it never was, and each shader the game still
    /// needed was missing until the game was closed.
    fn ask(&mut self, req: &str) -> Result<String, String> {
        if self.tool.is_none() {
            return self.service().map(|_| String::new());
        }
        let left = self.restart.left(Instant::now());
        if self.sleeps {
            std::thread::sleep(left);
        } else if self.background && !left.is_zero() || !self.background && self.restart.failures >= GIVE_UP {
            return Err(format!("{STOPPED}; not started again yet"));
        }
        let mut why = String::new();
        for _ in 0..2 {
            match self.service().and_then(|s| s.ask(req).map_err(|e| e.to_string())) {
                Ok(line) => {
                    self.restart = Backoff::default();
                    return Ok(line);
                }
                Err(e) => why = e,
            }
            self.service = None;
            eprintln!("[shaders] {STOPPED} ({why})");
        }
        self.restart.failed(Instant::now());
        Err(format!("{STOPPED}: {why}"))
    }

    /// The SPIR-V and resource map of `p`.
    pub fn translate(&mut self, p: &Program) -> Result<Arc<Translated>, String> {
        self.translate_with(p, &serde_json::Map::new())
    }

    /// The cache key of `p` translated with `extra` job fields.
    pub fn variant_key(p: &Program, extra: &serde_json::Map<String, serde_json::Value>) -> String {
        Self::variant_of(p.key(), extra)
    }

    /// The cache key of the program keyed `key` translated with `extra`.
    pub fn variant_key_of(key: &str, extra: &serde_json::Map<String, serde_json::Value>) -> String {
        Self::variant_of(key.to_string(), extra)
    }

    fn variant_of(key: String, extra: &serde_json::Map<String, serde_json::Value>) -> String {
        if extra.is_empty() {
            return key;
        }
        let mut h = std::collections::hash_map::DefaultHasher::new();
        serde_json::Value::Object(extra.clone()).to_string().hash(&mut h);
        if extra.contains_key("uflt") && (UFLT_MAX_KEYS.load(std::sync::atomic::Ordering::Relaxed) || crate::env_flag!("SWRC_UFLT_MAX_KEYS")) {
            "uflt: too big as the largest finite".hash(&mut h);
        }
        format!("{key}_v{:08x}", h.finish() as u32)
    }

    /// A translation cached under `old` (the key before trimming), taken
    /// over as `key`: its files renamed, so that later runs find it under
    /// the new key and leave the old one's pipelines out of the warm-up.
    /// A translation `swrc shaders` made from the shader's file, under the
    /// key it has there (ALIKE), copied to the key the game's program has.
    fn adopt_alike(&mut self, p: &Program, extra: &serde_json::Map<String, serde_json::Value>, key: &str) -> Option<Arc<Translated>> {
        let file_key = alike(&self.dir).get(&p.alike_key())?.clone();
        let old = Self::variant_of(file_key, extra);
        let (spv, res) = (self.dir.join(format!("{old}.spv")), self.dir.join(format!("{old}.res.json")));
        let preloaded = PRELOADED.lock().unwrap().as_ref().and_then(|m| m.get(&old).cloned());
        let t = match preloaded {
            Some(t) => t,
            None => Arc::new(load(&spv, &res).ok()?),
        };
        // Copied, not moved: another program may be alike. On a thread of
        // its own: at a load a hundred or more were copied on the GPU
        // thread, on a busy Steam Deck SD card ~100 ms each (Mario Tennis
        // Aces' match start stood still for 18 s).
        let jobs: Vec<(std::path::PathBuf, std::path::PathBuf)> =
            [(spv, "spv"), (res, "res.json")].into_iter().map(|(from, ext)| (from, self.dir.join(format!("{key}.{ext}")))).collect();
        copy_later(jobs);
        PRELOADED.lock().unwrap().get_or_insert_with(HashMap::new).insert(key.to_string(), t.clone());
        self.cache.insert(key.to_string(), t.clone());
        Some(t)
    }

    fn adopt(&mut self, old: &str, key: &str) -> Option<Arc<Translated>> {
        let (spv, res) = (self.dir.join(format!("{old}.spv")), self.dir.join(format!("{old}.res.json")));
        let preloaded = PRELOADED.lock().unwrap().as_ref().and_then(|m| m.get(old).cloned());
        let t = match preloaded {
            Some(t) => t,
            None => Arc::new(load(&spv, &res).ok()?),
        };
        for (from, ext) in [(&spv, "spv"), (&res, "res.json")] {
            let to = self.dir.join(format!("{key}.{ext}"));
            if std::fs::rename(from, &to).is_err() {
                let _ = std::fs::copy(from, &to);
            }
        }
        PRELOADED.lock().unwrap().get_or_insert_with(HashMap::new).insert(key.to_string(), t.clone());
        self.cache.insert(key.to_string(), t.clone());
        Some(t)
    }

    /// Translates `p` with extra job fields (vertex attribute types "attr",
    /// fragment output types "fout", texture types "tex"...).
    pub fn translate_with(&mut self, p: &Program, extra: &serde_json::Map<String, serde_json::Value>) -> Result<Arc<Translated>, String> {
        let key = Self::variant_key(p, extra);
        if let Some(t) = self.cache.get(&key) {
            return Ok(t.clone());
        }
        // Still translating in the background: answered before any file
        // check (draws ask again every time).
        if self.background && may_wait_in_background(p) && IN_FLIGHT.lock().unwrap().as_ref().is_some_and(|f| f.contains(&key)) {
            return Err(PENDING.to_string());
        }
        crate::stats::span("shader load/translate", || self.translate_new(p, extra, key))
    }

    fn translate_new(&mut self, p: &Program, extra: &serde_json::Map<String, serde_json::Value>, key: String) -> Result<Arc<Translated>, String> {
        wait_for_pack();
        if let Some(t) = PRELOADED.lock().unwrap().as_ref().and_then(|m| m.get(&key).cloned()) {
            self.cache.insert(key, t.clone());
            return Ok(t);
        }
        let (spv, res) = (self.dir.join(format!("{key}.spv")), self.dir.join(format!("{key}.res.json")));
        if !(spv.is_file() && res.is_file())
            && let Some(old) = p.untrimmed_key().map(|k| Self::variant_of(k, extra))
            && let Some(t) = self.adopt(&old, &key)
        {
            return Ok(t);
        }
        if !(spv.is_file() && res.is_file())
            && let Some(t) = self.adopt_alike(p, extra, &key)
        {
            return Ok(t);
        }
        if !(spv.is_file() && res.is_file()) {
            if let Some(e) = FAILED.lock().unwrap().as_ref().and_then(|m| m.get(&key).cloned()) {
                return Err(e);
            }
            if self.background && must_wait(&key) {
                return Err(PENDING.to_string());
            }
            if self.background && may_wait_in_background(p) && self.tool.is_some() {
                translate_in_background(&self.dir, (key, p.clone(), extra.clone()));
                return Err(PENDING.to_string());
            }
            // A folder of its own for each translation, its files moved to
            // the cache when they are whole: a draw that waits can ask for
            // what a background translator is at. Writing the same files, one
            // of the two failed, and the shader was missing for the whole run
            // (Kirby and the Forgotten Land's menu in the wrong colours).
            let keep = crate::env_flag!("SWRC_KEEP_SHADER_CODE");
            static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let work = self.dir.join(format!("tmp-{}-{n}", std::process::id()));
            std::fs::create_dir_all(&work).map_err(|e| format!("shader cache: {e}"))?;
            let work = WorkDir(work);
            let code = if keep { &self.dir } else { &work.0 }.join(format!("{key}.bin"));
            std::fs::write(&code, &p.code).map_err(|e| format!("shader cache: {e}"))?;
            if keep {
                let _ = std::fs::write(self.dir.join(format!("{key}.ctl")), &p.control);
                let _ = std::fs::write(self.dir.join(format!("{key}.c1")), &p.c1[..]);
            }
            let mut job = serde_json::json!({
                "key": key, "stage": p.stage.name(), "code": code.to_string_lossy(),
                "c1": p.c1.iter().map(|b| format!("{b:02x}")).collect::<String>(), "debug": false,
            });
            for (k, v) in p.job_fields() {
                job[k] = v;
            }
            for (k, v) in extra {
                job[k] = v.clone();
            }
            let req = serde_json::json!({ "job": job, "out": work.0.to_string_lossy() });
            let _counted = if self.sleeps { None } else { crate::shaderbar::translation() };
            let line = match self.ask(&req.to_string()) {
                // (The draw asks again, as for one still being translated.)
                Err(e) if self.background && e.starts_with(STOPPED) => {
                    try_again_later(&key);
                    return Err(PENDING.to_string());
                }
                r => r?,
            };
            // SWRC_KEEP_SHADER_CODE=1 keeps the Maxwell code beside the SPIR-V.
            if !keep {
                let _ = std::fs::remove_file(&code);
            }
            if !line.starts_with("ok ") {
                return Err(format!("translating {key}: {}", line.trim()));
            }
            let t = Arc::new(load(&work.0.join(format!("{key}.spv")), &work.0.join(format!("{key}.res.json")))?);
            work.publish(&self.dir);
            crate::session::shader_made();
            if !extra.is_empty() {
                remember_variant(&self.dir, &p.key(), extra);
            }
            self.cache.insert(key, t.clone());
            return Ok(t);
        }
        let t = Arc::new(load(&spv, &res)?);
        self.cache.insert(key, t.clone());
        Ok(t)
    }
}

/// The variants list's file in a shader cache (`variants.list`): one line
/// per shader variant translated while playing, "<program key>\t<extra job
/// fields as JSON>". Prepare translates them ahead next time
/// (`swrc shaders`), with the variants our own play needed (games/variants):
/// translated in the middle of play each was a hitch of 100-300 ms on a
/// Steam Deck, and its draws waited or were skipped meanwhile (Kirby and the
/// Forgotten Land: a stall at each new area and a flicker the first time
/// something was used).
pub fn variants_list(dir: &Path) -> PathBuf {
    dir.join("variants.list")
}

/// The variants in a variants list (see `variants_list`): (program key,
/// extra job fields), without repeats.
pub fn parse_variants(text: &str) -> Vec<(String, serde_json::Map<String, serde_json::Value>)> {
    let mut seen = std::collections::HashSet::new();
    text.lines()
        .filter_map(|l| {
            let (k, e) = l.split_once('\t')?;
            let extra: serde_json::Map<String, serde_json::Value> = serde_json::from_str(e).ok()?;
            (!extra.is_empty() && seen.insert((k.to_string(), e.to_string()))).then(|| (k.to_string(), extra))
        })
        .collect()
}

fn remember_variant(dir: &Path, program: &str, extra: &serde_json::Map<String, serde_json::Value>) {
    use std::io::Write;
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _held = LOCK.lock().unwrap();
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(variants_list(dir)) {
        let _ = writeln!(f, "{program}\t{}", serde_json::Value::Object(extra.clone()));
    }
}

/// The folder one translation writes to; removed when dropped.
struct WorkDir(PathBuf);

impl WorkDir {
    /// Moves the files to the cache. One that can't be moved is there
    /// already, from another translator, and open.
    fn publish(&self, cache: &Path) {
        for e in std::fs::read_dir(&self.0).into_iter().flatten().flatten() {
            let _ = std::fs::rename(e.path(), cache.join(e.file_name()));
        }
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A cached translation from its files.
fn load(spv: &Path, res: &Path) -> Result<Translated, String> {
    let mut t = parse_res(&std::fs::read(res).map_err(|e| format!("{}: {e}", res.display()))?)?;
    let bytes = std::fs::read(spv).map_err(|e| format!("{}: {e}", spv.display()))?;
    t.spirv = bytes.as_chunks::<4>().0.iter().map(|w| u32::from_le_bytes(*w)).collect();
    Ok(t)
}

/// A cached translation by key (preloaded, or read from the cache
/// directory), for pipeline warm-up off the GPU thread.
pub fn cached(key: &str) -> Option<Arc<Translated>> {
    wait_for_pack();
    if let Some(t) = PRELOADED.lock().unwrap().as_ref().and_then(|m| m.get(key).cloned()) {
        return Some(t);
    }
    let dir = std::env::var_os("SWRC_SHADER_CACHE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("shader_cache"));
    let t = Arc::new(load(&dir.join(format!("{key}.spv")), &dir.join(format!("{key}.res.json"))).ok()?);
    PRELOADED.lock().unwrap().get_or_insert_with(HashMap::new).insert(key.to_string(), t.clone());
    Some(t)
}

/// Translations read from the cache directory ahead of use, by key.
static PRELOADED: std::sync::Mutex<Option<HashMap<String, Arc<Translated>>>> = std::sync::Mutex::new(None);

/// The file holding a shader cache's translations together
/// (`translations.pack`, written by Prepare's shader step: `write_pack`).
/// Thousands of small files read one by one from a Steam Deck's SD card
/// at the start were seconds of stalls at Kirby and the Forgotten Land's
/// title (7,300 files, 93 MB); one LZ4 file reads in a fraction of that.
/// The single files stay beside it (what's translated later is only there).
pub const PACK: &str = "translations.pack";

/// Copies files (from, to) on a background thread at idle disk priority, in
/// order; a copy whose source is gone is skipped.
fn copy_later(jobs: Vec<(std::path::PathBuf, std::path::PathBuf)>) {
    type Jobs = std::sync::mpsc::Sender<Vec<(std::path::PathBuf, std::path::PathBuf)>>;
    static TX: std::sync::OnceLock<Option<std::sync::Mutex<Jobs>>> = std::sync::OnceLock::new();
    let tx = TX.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<Vec<(std::path::PathBuf, std::path::PathBuf)>>();
        std::thread::Builder::new()
            .name("swrc-shader-copy".into())
            .spawn(move || {
                crate::host::idle_io();
                for jobs in rx {
                    for (from, to) in jobs {
                        if from.is_file() {
                            let _ = std::fs::copy(&from, &to);
                        }
                    }
                }
            })
            .ok()
            .map(|_| std::sync::Mutex::new(tx))
    });
    match tx {
        Some(tx) => {
            let _ = tx.lock().unwrap().send(jobs);
        }
        None => {
            for (from, to) in jobs {
                if from.is_file() {
                    let _ = std::fs::copy(&from, &to);
                }
            }
        }
    }
}

/// In a shader cache: "<alike key>\t<key>" for each program `swrc shaders`
/// translated (`Program::alike_key`): a program the game changed a little
/// after loading it finds its translation by it. Animal Crossing's 62 such
/// shaders were all translated while playing (on a Steam Deck, 15 s
/// frozen in a cold first play).
pub const ALIKE: &str = "alike.list";

/// The cache's ALIKE index, read once.
fn alike(dir: &Path) -> &'static HashMap<String, String> {
    static MAP: std::sync::OnceLock<HashMap<String, String>> = std::sync::OnceLock::new();
    MAP.get_or_init(|| {
        std::fs::read_to_string(dir.join(ALIKE))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.split_once('\t'))
            .map(|(a, k)| (a.to_string(), k.to_string()))
            .collect()
    })
}

/// Writes the ALIKE index of `programs` into the cache `dir`; how many.
pub fn write_alike(dir: &Path, programs: &[Program]) -> std::io::Result<usize> {
    let mut out = String::new();
    let mut n = 0;
    for p in programs {
        out += &format!("{}\t{}\n", p.alike_key(), p.key());
        n += 1;
    }
    if n > 0 {
        std::fs::write(dir.join(ALIKE), out)?;
    }
    Ok(n)
}
const PACK_MAGIC: &[u8; 8] = b"SWRCTP1\n";

/// Writes every translation in `dir` (a .res.json and its .spv) into its
/// pack. Returns how many.
pub fn write_pack(dir: &Path) -> std::io::Result<usize> {
    write_pack_with(dir, &mut |_, _| {})
}

/// `write_pack`, calling `progress(done, total)` as the translations are
/// read. They are read on a few threads, a batch at a time (one by one,
/// 31,792 of Mario Tennis Aces' took 7.6 s on a PC at 100%).
pub fn write_pack_with(dir: &Path, progress: &mut dyn FnMut(usize, usize)) -> std::io::Result<usize> {
    let mut keys: Vec<String> = std::fs::read_dir(dir)?
        .flatten()
        .filter_map(|e| e.file_name().to_string_lossy().strip_suffix(".res.json").map(str::to_string))
        .collect();
    keys.sort();
    keys.retain(|k| k.len() <= u16::MAX as usize);
    let tmp = dir.join(format!("{PACK}.{}.tmp", std::process::id()));
    let mut n = 0;
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(2, 8);
    {
        let f = std::fs::File::create(&tmp)?;
        let mut w = std::io::BufWriter::new(f);
        w.write_all(PACK_MAGIC)?;
        let mut z = lz4_flex::frame::FrameEncoder::new(w);
        progress(0, keys.len());
        for (b, batch) in keys.chunks(1024).enumerate() {
            let read = |key: &String| Some((std::fs::read(dir.join(format!("{key}.res.json"))).ok()?, std::fs::read(dir.join(format!("{key}.spv"))).ok()?));
            let per = batch.len().div_ceil(threads);
            let files: Vec<Option<(Vec<u8>, Vec<u8>)>> = std::thread::scope(|s| {
                let parts: Vec<_> = batch.chunks(per).map(|part| s.spawn(move || part.iter().map(read).collect::<Vec<_>>())).collect();
                parts.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
            });
            for (key, file) in batch.iter().zip(files) {
                let Some((res, spv)) = file else { continue };
                z.write_all(&(key.len() as u16).to_le_bytes())?;
                z.write_all(key.as_bytes())?;
                z.write_all(&(res.len() as u32).to_le_bytes())?;
                z.write_all(&res)?;
                z.write_all(&(spv.len() as u32).to_le_bytes())?;
                z.write_all(&spv)?;
                n += 1;
            }
            progress((b * 1024 + batch.len()).min(keys.len()), keys.len());
        }
        let mut w = z.finish().map_err(std::io::Error::other)?;
        w.flush()?;
        w.get_ref().sync_all()?;
    }
    std::fs::rename(&tmp, dir.join(PACK))?;
    Ok(n)
}

/// The translations in `dir`'s pack (none when there is none, or from where
/// it's damaged on).
fn read_pack(dir: &Path) -> Vec<(String, Translated)> {
    use std::io::Read;
    let mut out = Vec::new();
    let Ok(bytes) = std::fs::read(dir.join(PACK)) else { return out };
    if bytes.get(..8) != Some(&PACK_MAGIC[..]) {
        return out;
    }
    let mut all = Vec::new();
    // A pack cut short still gives what came before the cut.
    let _ = lz4_flex::frame::FrameDecoder::new(&bytes[8..]).read_to_end(&mut all);
    let mut at = 0;
    let mut take = |n: usize| -> Option<&[u8]> {
        let b = all.get(at..at + n)?;
        at += n;
        Some(b)
    };
    loop {
        let Some(k) = take(2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize) else { break };
        let Some(key) = take(k).map(|b| String::from_utf8_lossy(b).into_owned()) else { break };
        let Some(r) = take(4).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize) else { break };
        let Some(res) = take(r).map(<[u8]>::to_vec) else { break };
        let Some(v) = take(4).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize) else { break };
        let Some(spv) = take(v) else { break };
        if let Ok(mut t) = parse_res(&res) {
            t.spirv = spv.as_chunks::<4>().0.iter().map(|w| u32::from_le_bytes(*w)).collect();
            out.push((key, t));
        }
    }
    out
}

/// Whether the pack's translations are in PRELOADED (or there was none to
/// read): a draw needing one waits for it rather than reading files of its
/// own from the disk meanwhile, which a busy SD card made slow.
static PACK_READ: (std::sync::Mutex<bool>, std::sync::Condvar) = (std::sync::Mutex::new(false), std::sync::Condvar::new());

fn pack_read() {
    let (m, c) = &PACK_READ;
    *m.lock().unwrap() = true;
    c.notify_all();
}

/// Whether a preload (and so a read of the pack) has started.
static PRELOADING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Waits (up to 10 s) until the pack has been read (see PACK_READ), when
/// it's being read.
fn wait_for_pack() {
    if !PRELOADING.load(std::sync::atomic::Ordering::Acquire) {
        return;
    }
    let (m, c) = &PACK_READ;
    let g = m.lock().unwrap();
    let _ = c.wait_timeout_while(g, std::time::Duration::from_secs(10), |read| !*read);
}

/// Reads every cached translation in `dir` on a background thread: loading
/// them on first use (a fraction of a millisecond each, a hundred or more at
/// an area change or battle start) was part of those hitches.
fn preload(dir: &Path) {
    let dir = dir.to_path_buf();
    PRELOADING.store(true, std::sync::atomic::Ordering::Release);
    let started = std::thread::Builder::new().name("swrc-shader-preload".into()).spawn(move || {
        // The pack first (one file), then the single files it doesn't hold.
        let t0 = std::time::Instant::now();
        let packed = read_pack(&dir);
        let from_pack = packed.len();
        crate::startup::to_read(from_pack as u32);
        crate::startup::read(from_pack as u32);
        {
            let mut m = PRELOADED.lock().unwrap();
            let m = m.get_or_insert_with(HashMap::new);
            for (key, t) in packed {
                m.entry(key).or_insert_with(|| Arc::new(t));
            }
        }
        pack_read();
        if crate::env_flag!("SWRC_SLOWFRAMES") && from_pack > 0 {
            eprintln!("[shaders] {from_pack} translations read from {PACK} in {:.0} ms", t0.elapsed().as_secs_f64() * 1000.0);
        }
        let Ok(entries) = std::fs::read_dir(&dir) else { return };
        let mut n = 0;
        // The single files to read (those the pack doesn't hold).
        let entries: Vec<_> = entries.flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".res.json")).collect();
        let held = |k: &str| from_pack > 0 && PRELOADED.lock().unwrap().as_ref().is_some_and(|m| m.contains_key(k));
        let single = entries.iter().filter(|e| !held(e.file_name().to_string_lossy().trim_end_matches(".res.json"))).count();
        crate::startup::to_read((from_pack + single) as u32);
        for e in entries {
            let name = e.file_name().to_string_lossy().into_owned();
            let Some(key) = name.strip_suffix(".res.json") else { continue };
            if from_pack > 0 && PRELOADED.lock().unwrap().as_ref().is_some_and(|m| m.contains_key(key)) {
                continue;
            }
            let spv = dir.join(format!("{key}.spv"));
            if let Ok(t) = load(&spv, &e.path()) {
                PRELOADED
                    .lock()
                    .unwrap()
                    .get_or_insert_with(HashMap::new)
                    .entry(key.to_string())
                    .or_insert_with(|| Arc::new(t));
                n += 1;
                crate::startup::read(1);
            }
        }
        if crate::env_flag!("SWRC_SLOWFRAMES") {
            eprintln!("[shaders] {n} cached translations preloaded ({:.0} ms in all)", t0.elapsed().as_secs_f64() * 1000.0);
        }
    });
    if started.is_err() {
        pack_read();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_to_the_translator_are_ascii() {
        let req = serde_json::json!({ "out": "G:\\Homeport Games\\Golf Story ゴルフストーリー\\shader_cache\\tmp-1-0", "k": "😀" }).to_string();
        let line = ascii_json(&req);
        assert!(line.is_ascii());
        assert_eq!(serde_json::from_str::<serde_json::Value>(&line).unwrap(), serde_json::from_str::<serde_json::Value>(&req).unwrap());
        assert!(matches!(ascii_json("{\"a\":1}"), std::borrow::Cow::Borrowed(_)));
    }

    fn program(sph0: u32, length: u32, c1: u32) -> (Vec<u8>, Vec<u8>) {
        let mut control = vec![0u8; CONTROL_SIZE];
        control[0x700..0x704].copy_from_slice(&c1.to_le_bytes());
        control[0x704..0x708].copy_from_slice(&length.to_le_bytes());
        let mut code = vec![0u8; length as usize];
        code[0x30..0x34].copy_from_slice(&sph0.to_le_bytes());
        (control, code)
    }

    /// A stand-in for swrc_xlate that ends at its first `deaths` requests
    /// and answers the rest; each start adds a line to `starts`.
    fn mortal_tool(dir: &Path, deaths: u32) -> PathBuf {
        let _ = std::fs::remove_dir_all(dir);
        std::fs::create_dir_all(dir).unwrap();
        #[cfg(windows)]
        let (name, text) = (
            "tool.cmd",
            format!(
                "@echo off\r\ncd /d \"%~dp0\"\r\necho x>>starts\r\nset n=0\r\nfor /f %%a in (starts) do set /a n+=1 >nul\r\n\
                 :next\r\nset line=\r\nset /p line=\r\nif not defined line exit\r\nif %n% leq {deaths} exit\r\necho no such shader\r\ngoto next\r\n"
            ),
        );
        #[cfg(not(windows))]
        let (name, text) = (
            "tool.sh",
            format!(
                "#!/bin/sh\ncd \"$(dirname \"$0\")\"\necho x >> starts\nn=$(wc -l < starts)\n\
                 while read -r line; do [ $n -le {deaths} ] && exit; echo no such shader; done\n"
            ),
        );
        let p = dir.join(name);
        std::fs::write(&p, text).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        p
    }

    fn starts(dir: &Path) -> usize {
        std::fs::read_to_string(dir.join("starts")).unwrap_or_default().lines().count()
    }

    fn translator(dir: &Path, tool: PathBuf, background: bool) -> Translator {
        Translator {
            tool: Some(tool),
            service: None,
            restart: Backoff::default(),
            sleeps: false,
            dir: dir.to_path_buf(),
            cache: HashMap::new(),
            background,
        }
    }

    #[test]
    fn a_translator_that_died_is_started_again() {
        let dir = std::env::temp_dir().join(format!("swrc-died-{}", std::process::id()));
        let mut t = translator(&dir, mortal_tool(&dir, 1), true);
        assert_eq!(t.ask("{}").unwrap().trim(), "no such shader");
        assert_eq!(starts(&dir), 2);
        // The one that lives is kept, and killed by someone else it is
        // started again too.
        assert!(t.ask("{}").is_ok());
        assert_eq!(starts(&dir), 2);
        let _ = t.service.as_mut().unwrap().child.kill();
        let _ = t.service.as_mut().unwrap().child.wait();
        assert!(t.ask("{}").is_ok());
        assert_eq!(starts(&dir), 3);
        drop(t);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_translator_that_keeps_dying_is_left_alone_for_a_while() {
        let dir = std::env::temp_dir().join(format!("swrc-dying-{}", std::process::id()));
        let mut t = translator(&dir, mortal_tool(&dir, 1000), true);
        assert!(t.ask("{}").unwrap_err().starts_with(STOPPED));
        // Not started for every draw that asks.
        for _ in 0..100 {
            assert!(t.ask("{}").unwrap_err().starts_with(STOPPED));
        }
        assert_eq!(starts(&dir), 2);
        // Once the wait is over it is.
        t.restart.until = None;
        assert!(t.ask("{}").is_err());
        assert_eq!(starts(&dir), 4);
        // Prepare's asks on at once, for so long.
        let mut t = translator(&dir, dir.join(if cfg!(windows) { "tool.cmd" } else { "tool.sh" }), false);
        for _ in 0..GIVE_UP + 5 {
            assert!(t.ask("{}").is_err());
        }
        assert_eq!(starts(&dir), 4 + 2 * GIVE_UP as usize);
        drop(t);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_shader_the_translator_died_at_is_asked_for_again() {
        let dir = std::env::temp_dir().join(format!("swrc-again-{}", std::process::id()));
        let (control, code) = program(2 | 3 << 5 | 5 << 10, 0x200, 0x180);
        let p = Program::parse(&control, &code).unwrap();
        let mut t = translator(&dir, mortal_tool(&dir, 2), false);
        let extra = serde_json::Map::new();
        assert!(t.translate_with(&p, &extra).unwrap_err().starts_with(STOPPED));
        // The shader itself is not marked as one that can't be translated.
        assert!(!FAILED.lock().unwrap().as_ref().is_some_and(|m| m.contains_key(&p.key())));
        assert!(t.translate_with(&p, &extra).unwrap_err().contains("no such shader"));
        // For the draws it is one still to come until it may be tried again.
        let key = "ps_again_test";
        assert!(!must_wait(key));
        try_again_later(key);
        assert!(must_wait(key));
        let now = Instant::now();
        let mut b = Backoff::default();
        let waits: Vec<u64> = (0..8)
            .map(|_| {
                b.failed(now);
                b.left(now).as_secs()
            })
            .collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 32, 32, 32]);
        assert!(b.left(now + Duration::from_secs(32)).is_zero());
        drop(t);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_pack_gives_back_its_translations() {
        let dir = std::env::temp_dir().join(format!("swrc-pack-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("vs_a.res.json"), br#"{"cbufs":[{"binding":3,"slot":1}],"tfe_base":-1}"#).unwrap();
        std::fs::write(dir.join("vs_a.spv"), [1u8, 0, 0, 0, 2, 0, 0, 0]).unwrap();
        std::fs::write(dir.join("ps_b.res.json"), b"{}").unwrap();
        std::fs::write(dir.join("ps_b.spv"), [7u8, 0, 0, 0]).unwrap();
        // A translation missing its SPIR-V is left out.
        std::fs::write(dir.join("cs_c.res.json"), b"{}").unwrap();
        assert_eq!(write_pack(&dir).unwrap(), 2);
        let mut got = read_pack(&dir);
        got.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(got.len(), 2);
        assert_eq!((got[0].0.as_str(), got[0].1.spirv.as_slice()), ("ps_b", &[7u32][..]));
        assert_eq!((got[1].0.as_str(), got[1].1.spirv.as_slice()), ("vs_a", &[1u32, 2][..]));
        assert_eq!(got[1].1.cbufs[0].binding, 3);
        // Cut short: what came before the cut.
        let b = std::fs::read(dir.join(PACK)).unwrap();
        std::fs::write(dir.join(PACK), &b[..b.len() - 6]).unwrap();
        assert!(read_pack(&dir).len() <= 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reads_stage_code_and_constants() {
        // SPH type 2 (pixel), version 3.
        let (control, code) = program(2 | 3 << 5 | 5 << 10, 0x200, 0x180);
        let p = Program::parse(&control, &code).unwrap();
        assert_eq!(p.stage, Stage::Fragment);
        assert_eq!(p.code.len(), 0x200 - 0x30);
        assert_eq!(p.c1.len(), 0x80);
        // SPH type 1: the shader type says which stage before the pixels.
        for (kind, stage) in [(1, Stage::Vertex), (2, Stage::TessControl), (3, Stage::TessEval), (4, Stage::Geometry)] {
            let (mut control, code) = program(1 | 3 << 5 | kind << 10, 0x100, 0x100);
            control[0x738..0x73c].copy_from_slice(&7u32.to_le_bytes());
            control[0x73c..0x740].copy_from_slice(&0x8e7cu32.to_le_bytes());
            control[0x744..0x748].copy_from_slice(&0x900u32.to_le_bytes());
            let p = Program::parse(&control, &code).unwrap();
            assert_eq!(p.stage, stage);
            assert_eq!(p.tess_mode(), (stage == Stage::TessEval).then_some([2, 2, 1]));
        }
        // Length past the code: rejected.
        let (control, code) = program(1, 0x100, 0x100);
        assert!(Program::parse(&control, &code[..0x80]).is_err());
        // Animal Crossing's compute code has an instruction at 0x30 that reads
        // as a vertex header: bound as compute, it is compute, from its start.
        let (control, code) = program(0x03c7_0501, 0x100, 0x100);
        assert_eq!(Program::parse(&control, &code).unwrap().stage, Stage::Vertex);
        let p = Program::parse_as(&control, &code, Some(Stage::Compute)).unwrap();
        assert_eq!((p.stage, p.code.len()), (Stage::Compute, 0x100));
    }

    #[test]
    fn programs_alike_but_for_words_the_translation_skips_share_an_alike_key() {
        let (control, code) = program(2 | 3 << 5 | 5 << 10, 0x200, 0x180);
        let a = Program::parse(&control, &code).unwrap();
        // Sword and Shield's own word at 0x7D0; what follows a short
        // section (Animal Crossing's: addresses).
        let mut changed = control.clone();
        changed[0x7d0..0x7d8].copy_from_slice(&0x1234_5678_9abc_def0u64.to_le_bytes());
        changed[0x850..0x858].copy_from_slice(&0x1_1d53_f177u64.to_le_bytes());
        let b = Program::parse(&changed, &code).unwrap();
        assert_ne!(a.key(), b.key());
        assert_eq!(a.alike_key(), b.alike_key());
        // Other code: another translation.
        let mut other = code.clone();
        other[0x60] ^= 1;
        assert_ne!(Program::parse(&control, &other).unwrap().alike_key(), a.alike_key());
        // Prepare's index finds the one it translated.
        let dir = std::env::temp_dir().join(format!("swrc-alike-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(write_alike(&dir, std::slice::from_ref(&a)).unwrap(), 1);
        assert_eq!(std::fs::read_to_string(dir.join(ALIKE)).unwrap(), format!("{}\t{}\n", b.alike_key(), a.key()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compute_shared_memory_from_the_control_section() {
        let (mut control, code) = program(0, 0x100, 0x100);
        control[0x748..0x74C].copy_from_slice(&64u32.to_le_bytes());
        control[0x754..0x758].copy_from_slice(&0x908u32.to_le_bytes());
        let p = Program::parse_as(&control, &code, Some(Stage::Compute)).unwrap();
        assert_eq!(p.shared_memory_size(), Some(0x908));
        let job = p.job_fields();
        assert_eq!(job["shared"], 0x908);
        assert_eq!(job["local"], serde_json::json!([64, 0, 0]));
        // None used (0), or past what Maxwell has: the translator decides.
        for bytes in [0u32, 0x10000] {
            control[0x754..0x758].copy_from_slice(&bytes.to_le_bytes());
            let p = Program::parse_as(&control, &code, Some(Stage::Compute)).unwrap();
            assert!(!p.job_fields().contains_key("shared"));
        }
        // Graphics stages have none.
        let (mut control, code) = program(2 | 3 << 5 | 5 << 10, 0x200, 0x180);
        control[0x754..0x758].copy_from_slice(&0x400u32.to_le_bytes());
        let p = Program::parse(&control, &code).unwrap();
        assert_eq!(p.shared_memory_size(), None);
        assert!(!p.job_fields().contains_key("shared"));
    }

    #[test]
    fn parses_resource_maps() {
        let t = parse_res(br#"{"cbufs":[{"binding":1,"slot":3}],"textures":[{"binding":2,"handle":45,"type":2}],"notes":["x"]}"#).unwrap();
        assert_eq!(
            t.cbufs,
            vec![Binding {
                binding: 1,
                slot: 3,
                kind: 0,
                count: 1,
                cb_offset: -1,
                separate: false,
                written: true,
                bank: None,
            }]
        );
        assert_eq!(t.textures[0].slot, 45);
        assert_eq!(t.notes, vec!["x".to_string()]);
    }
}

/// How far into each uniform block a shader reads, in bytes, by binding
/// number: the blocks it reads at constant offsets only (the translator
/// declares every block as 64 KB of vectors, and titles bind that much for
/// shaders that read a few of them).
pub fn uniform_reach(spirv: &[u32]) -> std::collections::HashMap<u32, u32> {
    use std::collections::HashMap;
    const OP_CONSTANT: u32 = 43;
    const OP_VARIABLE: u32 = 59;
    const OP_ACCESS_CHAIN: [u32; 2] = [65, 66];
    const OP_DECORATE: u32 = 71;
    const DECORATION_BINDING: u32 = 33;
    const STORAGE_UNIFORM: u32 = 2;
    // Instructions that name variables without reading through them: names,
    // the entry point's interface, decorations.
    const HARMLESS: [u32; 7] = [5, 6, 15, 16, 71, 72, 59];
    let mut constants: HashMap<u32, u32> = HashMap::new();
    let mut bindings: HashMap<u32, u32> = HashMap::new();
    // Variable -> bytes read; None: anything else than a constant offset.
    let mut reach: HashMap<u32, Option<u32>> = HashMap::new();
    let mut i = 5;
    while i < spirv.len() {
        let (op, n) = (spirv[i] & 0xFFFF, (spirv[i] >> 16) as usize);
        if n == 0 || i + n > spirv.len() {
            return HashMap::new();
        }
        let w = &spirv[i + 1..i + n];
        if op == OP_CONSTANT && w.len() == 3 {
            constants.insert(w[1], w[2]);
        } else if op == OP_DECORATE && w.len() == 3 && w[1] == DECORATION_BINDING {
            bindings.insert(w[0], w[2]);
        } else if op == OP_VARIABLE && w.len() >= 3 && w[2] == STORAGE_UNIFORM {
            reach.insert(w[1], Some(0));
        } else if OP_ACCESS_CHAIN.contains(&op) && w.len() >= 5 && reach.contains_key(&w[2]) {
            // Type, result, block, member 0, vector and maybe component.
            let at = match (constants.get(&w[3]), constants.get(&w[4]), w.get(5).map(|c| constants.get(c))) {
                (Some(0), Some(v), Some(Some(c))) => Some(v.saturating_mul(16).saturating_add(c.saturating_mul(4)).saturating_add(4)),
                (Some(0), Some(v), _) => Some(v.saturating_mul(16).saturating_add(16)),
                _ => None,
            };
            let r = reach.get_mut(&w[2]).unwrap();
            *r = r.zip(at).map(|(a, b)| a.max(b));
        } else if !HARMLESS.contains(&op) {
            // (A literal that happens to equal the variable's number only
            // costs the shortcut.)
            for v in w {
                if let Some(r) = reach.get_mut(v) {
                    *r = None;
                }
            }
        }
        i += n;
    }
    reach.into_iter().filter_map(|(v, r)| Some((*bindings.get(&v)?, r?))).collect()
}

/// The input locations a SPIR-V vertex shader declares, with their numeric
/// kind: 'f' float, 'i' signed, 'u' unsigned integer (built-ins have no
/// location and are left out).
pub fn vertex_inputs(spirv: &[u32]) -> Vec<(u32, char)> {
    use std::collections::HashMap;
    const OP_TYPE_INT: u32 = 21;
    const OP_TYPE_FLOAT: u32 = 22;
    const OP_TYPE_VECTOR: u32 = 23;
    const OP_TYPE_POINTER: u32 = 32;
    const OP_VARIABLE: u32 = 59;
    const OP_DECORATE: u32 = 71;
    const DECORATION_LOCATION: u32 = 30;
    const STORAGE_INPUT: u32 = 1;
    let mut kinds: HashMap<u32, char> = HashMap::new();
    let mut pointers: HashMap<u32, u32> = HashMap::new();
    let mut inputs: Vec<(u32, u32)> = Vec::new();
    let mut locations: HashMap<u32, u32> = HashMap::new();
    let mut i = 5;
    while i < spirv.len() {
        let (op, n) = (spirv[i] & 0xFFFF, (spirv[i] >> 16) as usize);
        if n == 0 || i + n > spirv.len() {
            break;
        }
        let w = &spirv[i + 1..i + n];
        match op {
            OP_TYPE_INT if w.len() >= 3 => {
                kinds.insert(w[0], if w[2] != 0 { 'i' } else { 'u' });
            }
            OP_TYPE_FLOAT if !w.is_empty() => {
                kinds.insert(w[0], 'f');
            }
            OP_TYPE_VECTOR if w.len() >= 2 => {
                if let Some(k) = kinds.get(&w[1]).copied() {
                    kinds.insert(w[0], k);
                }
            }
            OP_TYPE_POINTER if w.len() >= 3 && w[1] == STORAGE_INPUT => {
                pointers.insert(w[0], w[2]);
            }
            OP_VARIABLE if w.len() >= 3 && w[2] == STORAGE_INPUT => inputs.push((w[1], w[0])),
            OP_DECORATE if w.len() >= 3 && w[1] == DECORATION_LOCATION => {
                locations.insert(w[0], w[2]);
            }
            _ => {}
        }
        i += n;
    }
    let mut out: Vec<(u32, char)> = inputs
        .iter()
        .filter_map(|(id, ptr)| {
            let loc = *locations.get(id)?;
            let kind = pointers.get(ptr).and_then(|t| kinds.get(t)).copied().unwrap_or('f');
            Some((loc, kind))
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Whether a fragment shader is an effect's depth pass: the game draws a
/// sprite twice, first with a shader whose only output is colour 0 with x, y
/// and z stored as the constants 1, 1, 0 (its alpha feeds the alpha test),
/// then the shaded sprite over it. On the console nothing of the first
/// pass's yellow is seen; drawn as it is here it showed as a flat yellow
/// sheet (Animal Crossing's campfire). Project Dodo found and matches it
/// the same way (nvn_spirv_patch.cpp, writes_depth_pass_yellow; MIT).
pub fn writes_depth_pass_yellow(spirv: &[u32]) -> bool {
    use std::collections::HashMap;
    const OP_CONSTANT: u32 = 43;
    const OP_VARIABLE: u32 = 59;
    const OP_STORE: u32 = 62;
    const OP_ACCESS_CHAIN: u32 = 65;
    const OP_IN_BOUNDS_ACCESS_CHAIN: u32 = 66;
    const OP_DECORATE: u32 = 71;
    const DECORATION_LOCATION: u32 = 30;
    const STORAGE_OUTPUT: u32 = 3;
    if spirv.len() < 5 {
        return false;
    }
    let mut constant: HashMap<u32, u32> = HashMap::new();
    let mut location: HashMap<u32, u32> = HashMap::new();
    let mut outputs: HashMap<u32, u32> = HashMap::new();
    let mut component: HashMap<u32, u32> = HashMap::new();
    let mut i = 5;
    while i < spirv.len() {
        let (len, op) = ((spirv[i] >> 16) as usize, spirv[i] & 0xFFFF);
        if len == 0 || i + len > spirv.len() {
            return false;
        }
        let w = &spirv[i..i + len];
        match op {
            OP_CONSTANT if len == 4 => {
                constant.insert(w[2], w[3]);
            }
            OP_DECORATE if len == 4 && w[2] == DECORATION_LOCATION => {
                location.insert(w[1], w[3]);
            }
            OP_VARIABLE if len >= 4 && w[3] == STORAGE_OUTPUT => {
                outputs.insert(w[2], location.get(&w[2]).copied().unwrap_or(u32::MAX));
            }
            OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN if len == 5 && outputs.contains_key(&w[3]) => match (outputs.get(&w[3]), constant.get(&w[4])) {
                (Some(0), Some(c)) => {
                    component.insert(w[2], *c);
                }
                _ => return false,
            },
            _ => {}
        }
        i += len;
    }
    if outputs.len() != 1 || outputs.values().next() != Some(&0) {
        return false;
    }
    let want = [0x3f80_0000u32, 0x3f80_0000, 0];
    let mut seen = 0u32;
    let mut i = 5;
    while i < spirv.len() {
        let len = (spirv[i] >> 16) as usize;
        let w = &spirv[i..i + len];
        if spirv[i] & 0xFFFF == OP_STORE && len >= 3 {
            if outputs.contains_key(&w[1]) {
                return false;
            }
            if let Some(&c) = component.get(&w[1])
                && c < 3
            {
                match constant.get(&w[2]) {
                    Some(v) if *v == want[c as usize] => seen |= 1 << c,
                    _ => return false,
                }
            }
        }
        i += len;
    }
    seen == 7
}
