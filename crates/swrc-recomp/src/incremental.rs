//! Incremental builds: which object files of an earlier build can be used
//! again, by what went into them rather than by file times.
//!
//! Every Prepare writes the game's C anew (recomp), and since 0.4.4 the C is
//! removed afterwards, so file times say nothing. Instead each object file
//! is listed in a manifest beside it ([`MANIFEST`]) with a fingerprint of
//! everything that made it: the C file's bytes, the headers it includes
//! (the runtime's helpers), the compiler (its path, version and the
//! environment it runs in: the Windows SDK), every flag, and the target.
//! A file whose fingerprint matches and whose object is still the one the
//! manifest recorded (its size and SHA-256) is not compiled again. A
//! missing or unreadable manifest, another compiler or flags, an object
//! changed or cut short: that file is compiled, as before.
//!
//! The manifest is a journal: a line is added as each file finishes, so a
//! build stopped halfway goes on from the files it finished. A file about
//! to be compiled is first marked as not valid (a half-written object is
//! never taken for a finished one).
//!
//! The object a file had before it changed is kept in [`CACHE_DIR`] under
//! its fingerprint, so a code patch turned off again (or a mod tried and
//! removed) gets its old object back without compiling. The cache is kept
//! under a size limit ([`cache_limit`]).

use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The manifest's file name, in the folder of the C files.
pub const MANIFEST: &str = "swrc_build_manifest.txt";
/// Objects of earlier versions of a file, named `<fingerprint>.<object
/// hash>.<obj|o>`.
pub const CACHE_DIR: &str = "swrc_objcache";
/// Changes when what a fingerprint covers changes: every file is compiled.
const VERSION: &str = "swrc-incremental 1";
const HEADER: &str = "# swrc build manifest 1: object, fingerprint, object sha256, object size";

/// Hex of the first 16 bytes of a SHA-256: enough to tell files apart, and
/// short in file names.
fn short(d: &[u8]) -> String {
    hex::encode(&d[..16])
}

/// SHA-256 of a file (short hex), None when it can't be read.
pub fn hash_file(path: &Path) -> Option<String> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).ok()?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        match f.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => h.update(&buf[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    }
    Some(short(&h.finalize()))
}

/// What one build does to every file, apart from the file itself: the
/// compiler's identity and the flags. Made once per build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recipe(String);

impl Recipe {
    /// `compiler`: [`compiler_identity`]; `flags`: every flag the files are
    /// compiled with, in order; `target`: the host triple.
    pub fn new(compiler: &str, flags: &[&str], target: &str) -> Recipe {
        let mut h = Sha256::new();
        for part in [VERSION, compiler, target] {
            h.update(part.as_bytes());
            h.update([0]);
        }
        for f in flags {
            h.update(f.as_bytes());
            h.update([1]);
        }
        Recipe(short(&h.finalize()))
    }
}

/// Who the compiler is: its path, size and time, what it says its version
/// is, the arguments and environment the `cc` crate gives it (the MSVC
/// include folders name the Windows SDK). Cached per path.
pub fn compiler_identity(tool: &cc::Tool) -> String {
    static SEEN: Mutex<Option<HashMap<PathBuf, String>>> = Mutex::new(None);
    let path = tool.path().to_path_buf();
    if let Some(id) = SEEN.lock().unwrap().get_or_insert_with(HashMap::new).get(&path) {
        return id.clone();
    }
    let mut id = format!("{}\n", path.display());
    // The program itself, as found on PATH when the path is bare.
    let exe = if path.is_absolute() {
        Some(path.clone())
    } else {
        std::env::var_os("PATH").and_then(|p| {
            std::env::split_paths(&p).flat_map(|d| [d.join(&path), d.join(path.with_extension("exe"))]).find(|p| p.is_file())
        })
    };
    if let Some(m) = exe.as_ref().and_then(|e| std::fs::metadata(e).ok()) {
        let t = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
        id += &format!("{} bytes, {t}\n", m.len());
    }
    // MSVC's cl prints its version when run without arguments (and fails);
    // clang, clang-cl and gcc take --version.
    let msvc_cl = tool.is_like_msvc() && !path.file_name().is_some_and(|n| n.to_string_lossy().to_ascii_lowercase().contains("clang"));
    let mut c = crate::compile::quiet(tool.to_command());
    if !msvc_cl {
        c.arg("--version");
    }
    if let Ok(out) = c.output() {
        id += &String::from_utf8_lossy(&out.stdout);
        id += &String::from_utf8_lossy(&out.stderr);
    }
    for a in tool.args() {
        id += &format!("arg {}\n", a.to_string_lossy());
    }
    let mut env: Vec<(String, String)> = tool.get_envs().map(|(k, v)| (k.to_string_lossy().into_owned(), v.to_string_lossy().into_owned())).collect();
    env.sort();
    // Not PATH: the compiler is named by its own path above, and a program
    // added to PATH (or PATH in another order) must not rebuild everything.
    for (k, v) in env {
        if k.eq_ignore_ascii_case("PATH") {
            continue;
        }
        id += &format!("env {k}={v}\n");
    }
    SEEN.lock().unwrap().get_or_insert_with(HashMap::new).insert(path, id.clone());
    id
}

/// The `#include "..."` names in C text (local headers; system headers in
/// <> are covered by the compiler's identity).
fn local_includes(text: &[u8]) -> Vec<String> {
    const NEEDLE: &[u8] = b"#include \"";
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(off) = text[i..].windows(NEEDLE.len()).position(|w| w == NEEDLE) {
        let start = i + off + NEEDLE.len();
        let Some(len) = text[start..].iter().take(260).position(|&b| b == b'"' || b == b'\n') else { break };
        if text[start + len] == b'"' {
            out.push(String::from_utf8_lossy(&text[start..start + len]).into_owned());
        }
        i = start + len;
    }
    out
}

/// Headers' fingerprints for one build, each read once.
#[derive(Default)]
pub struct Headers {
    dir: PathBuf,
    seen: Mutex<HashMap<String, String>>,
}

impl Headers {
    pub fn new(dir: &Path) -> Headers {
        Headers { dir: dir.to_path_buf(), seen: Mutex::new(HashMap::new()) }
    }

    /// The hash of `name` and of what it includes in turn.
    fn of(&self, name: &str, stack: &mut Vec<String>) -> String {
        if let Some(h) = self.seen.lock().unwrap().get(name) {
            return h.clone();
        }
        if stack.iter().any(|s| s == name) {
            return "cycle".into();
        }
        let h = match std::fs::read(self.dir.join(name)) {
            Ok(bytes) => {
                stack.push(name.to_string());
                let mut d = Sha256::new();
                d.update(&bytes);
                for inc in local_includes(&bytes) {
                    d.update(inc.as_bytes());
                    d.update(self.of(&inc, stack).as_bytes());
                }
                stack.pop();
                short(&d.finalize())
            }
            // Not there: the compile would fail (or find it elsewhere); a
            // header that turns up later changes the fingerprint.
            Err(_) => "missing".into(),
        };
        self.seen.lock().unwrap().insert(name.to_string(), h.clone());
        h
    }
}

/// A C file's fingerprint: its bytes, its local headers (recursively), the
/// build's recipe, and `variant` (what is special about this file in this
/// build, e.g. forced to another optimisation level; empty for none).
/// None when the file can't be read.
pub fn fingerprint(dir: &Path, src: &str, recipe: &Recipe, headers: &Headers, variant: &str) -> Option<String> {
    let bytes = std::fs::read(dir.join(src)).ok()?;
    let mut d = Sha256::new();
    d.update(recipe.0.as_bytes());
    d.update([0]);
    d.update(variant.as_bytes());
    d.update([0]);
    d.update(&bytes);
    for inc in local_includes(&bytes) {
        d.update(inc.as_bytes());
        d.update(headers.of(&inc, &mut Vec::new()).as_bytes());
    }
    Some(short(&d.finalize()))
}

/// The manifest's line for one object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub fp: String,
    pub obj_hash: String,
    pub size: u64,
}

/// The manifest of a folder: the last line about each object wins.
pub struct Manifest {
    path: PathBuf,
    entries: Mutex<HashMap<String, Entry>>,
    journal: Mutex<Option<std::fs::File>>,
}

fn parse(text: &str) -> HashMap<String, Entry> {
    let mut out = HashMap::new();
    for line in text.lines() {
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        match f.as_slice() {
            [obj, fp, h, size] if fp.len() == 32 && h.len() == 32 => match size.parse() {
                Ok(size) => {
                    out.insert(obj.to_string(), Entry { fp: fp.to_string(), obj_hash: h.to_string(), size });
                }
                Err(_) => {
                    out.remove(*obj);
                }
            },
            // "obj\t-": being compiled, or anything unreadable: not valid.
            [obj, ..] => {
                out.remove(*obj);
            }
            [] => {}
        }
    }
    out
}

impl Manifest {
    pub fn load(dir: &Path) -> Manifest {
        let path = dir.join(MANIFEST);
        let entries = std::fs::read_to_string(&path).map(|t| parse(&t)).unwrap_or_default();
        Manifest { path, entries: Mutex::new(entries), journal: Mutex::new(None) }
    }

    pub fn get(&self, obj: &str) -> Option<Entry> {
        self.entries.lock().unwrap().get(obj).cloned()
    }

    pub fn len(&self) -> usize {
        self.entries.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn append(&self, line: &str) {
        let mut j = self.journal.lock().unwrap();
        if j.is_none() {
            let new = !self.path.exists();
            *j = std::fs::OpenOptions::new().create(true).append(true).open(&self.path).ok();
            if new && let Some(f) = j.as_mut() {
                let _ = writeln!(f, "{HEADER}");
            }
        }
        if let Some(f) = j.as_mut() {
            // One write per line, flushed: a stop between lines loses at
            // most the line being written, which then doesn't parse.
            let _ = f.write_all(format!("{line}\n").as_bytes());
            let _ = f.flush();
        }
    }

    /// `obj` is about to be compiled: not valid until [`record`](Self::record).
    pub fn invalidate(&self, obj: &str) {
        if self.entries.lock().unwrap().remove(obj).is_some() || self.path.exists() {
            self.append(&format!("{obj}\t-"));
        }
    }

    /// `obj` (in `dir`) was just made from a file with fingerprint `fp`.
    /// False when the object isn't there to be read.
    pub fn record(&self, dir: &Path, obj: &str, fp: &str) -> bool {
        let p = dir.join(obj);
        let (Some(h), Ok(m)) = (hash_file(&p), std::fs::metadata(&p)) else {
            self.invalidate(obj);
            return false;
        };
        let e = Entry { fp: fp.to_string(), obj_hash: h, size: m.len() };
        self.append(&format!("{obj}\t{}\t{}\t{}", e.fp, e.obj_hash, e.size));
        self.entries.lock().unwrap().insert(obj.to_string(), e);
        true
    }

    /// Whether `obj` in `dir` is the object the manifest recorded, made
    /// from a file with fingerprint `fp`. Reads the object (its hash).
    pub fn is_current(&self, dir: &Path, obj: &str, fp: &str) -> bool {
        let Some(e) = self.get(obj) else { return false };
        e.fp == fp && object_matches(&dir.join(obj), &e)
    }

    /// `obj` is the object `e` describes (one put back from the cache).
    pub fn put(&self, obj: &str, e: Entry) {
        self.append(&format!("{obj}\t{}\t{}\t{}", e.fp, e.obj_hash, e.size));
        self.entries.lock().unwrap().insert(obj.to_string(), e);
    }

    /// Rewrites the manifest with one line per object still in `dir`
    /// (after a build).
    pub fn compact(&self, dir: &Path) -> std::io::Result<()> {
        let mut j = self.journal.lock().unwrap();
        *j = None;
        let mut entries = self.entries.lock().unwrap();
        entries.retain(|n, _| dir.join(n).is_file());
        let mut names: Vec<&String> = entries.keys().collect();
        names.sort();
        let mut text = format!("{HEADER}\n");
        for n in names {
            let e = &entries[n];
            text += &format!("{n}\t{}\t{}\t{}\n", e.fp, e.obj_hash, e.size);
        }
        let tmp = self.path.with_extension("txt.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, &self.path)
    }
}

fn object_matches(path: &Path, e: &Entry) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == e.size) && hash_file(path).is_some_and(|h| h == e.obj_hash)
}

/// The names of the objects a folder's manifest lists, whose files are
/// there with the recorded size (cheap: nothing is read). For tidying.
pub fn listed_objects(dir: &Path) -> HashSet<String> {
    let m = Manifest::load(dir);
    let entries = m.entries.lock().unwrap();
    entries
        .iter()
        .filter(|(n, e)| std::fs::metadata(dir.join(n)).is_ok_and(|m| m.len() == e.size))
        .map(|(n, _)| n.clone())
        .collect()
}

/// Whether the next build of `dir` can reuse objects: a manifest that
/// lists at least one object still there.
pub fn can_reuse(dir: &Path) -> bool {
    !listed_objects(dir).is_empty()
}

/// A quick look, for a screen drawn many times a second: whether `dir`
/// has a manifest with any object in it (nothing else is read).
pub fn looks_reusable(dir: &Path) -> bool {
    std::fs::metadata(dir.join(MANIFEST)).is_ok_and(|m| m.len() > HEADER.len() as u64 + 40)
}

/// Bytes the cache may hold (SWRC_OBJ_CACHE_MB, default 512 MB; 0 turns it
/// off).
pub fn cache_limit() -> u64 {
    std::env::var("SWRC_OBJ_CACHE_MB").ok().and_then(|v| v.parse::<u64>().ok()).unwrap_or(512) << 20
}

/// The object cache of a folder.
pub struct Cache {
    dir: PathBuf,
    /// fingerprint -> (file name, object hash).
    files: Mutex<HashMap<String, (String, String)>>,
}

impl Cache {
    pub fn open(dir: &Path) -> Cache {
        let dir = dir.join(CACHE_DIR);
        let mut files = HashMap::new();
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let parts: Vec<&str> = name.split('.').collect();
            if let [fp, h, _ext] = parts.as_slice()
                && fp.len() == 32
                && h.len() == 32
            {
                files.insert(fp.to_string(), (name.clone(), h.to_string()));
            }
        }
        Cache { dir, files: Mutex::new(files) }
    }

    /// Keeps `obj` (in `src_dir`, described by `e`) for later: moved in.
    pub fn stash(&self, src_dir: &Path, obj: &str, e: &Entry) {
        if cache_limit() == 0 {
            return;
        }
        let ext = Path::new(obj).extension().map_or("o".into(), |x| x.to_string_lossy().into_owned());
        let name = format!("{}.{}.{ext}", e.fp, e.obj_hash);
        if std::fs::create_dir_all(&self.dir).is_err() {
            return;
        }
        let to = self.dir.join(&name);
        if std::fs::rename(src_dir.join(obj), &to).is_ok() {
            // Its time says when it was last wanted (the oldest go first).
            let _ = std::fs::File::options().write(true).open(&to).and_then(|f| f.set_modified(std::time::SystemTime::now()));
            self.files.lock().unwrap().insert(e.fp.clone(), (name, e.obj_hash.clone()));
        }
    }

    /// The object of a file with fingerprint `fp`, if kept: moved back to
    /// `dir/obj` when it is still whole. Its manifest entry is returned.
    pub fn restore(&self, dir: &Path, obj: &str, fp: &str) -> Option<Entry> {
        let (name, h) = self.files.lock().unwrap().remove(fp)?;
        let from = self.dir.join(&name);
        let size = std::fs::metadata(&from).ok()?.len();
        let e = Entry { fp: fp.to_string(), obj_hash: h, size };
        if !object_matches(&from, &e) {
            let _ = std::fs::remove_file(&from);
            return None;
        }
        let to = dir.join(obj);
        let _ = std::fs::remove_file(&to);
        std::fs::rename(&from, &to).ok()?;
        Some(e)
    }

    /// Removes the oldest kept objects past `limit` bytes. The bytes kept.
    pub fn prune(&self, limit: u64) -> u64 {
        let mut all: Vec<(std::time::SystemTime, u64, PathBuf)> = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let m = e.metadata().ok()?;
                m.is_file().then(|| (m.modified().unwrap_or(std::time::UNIX_EPOCH), m.len(), e.path()))
            })
            .collect();
        all.sort_by(|a, b| b.0.cmp(&a.0));
        let mut kept = 0;
        for (_, n, p) in all {
            if kept + n <= limit {
                kept += n;
            } else {
                let _ = std::fs::remove_file(&p);
            }
        }
        if kept == 0 {
            let _ = std::fs::remove_dir(&self.dir);
        }
        kept
    }
}

/// What a build did with its files.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reuse {
    /// Files compiled.
    pub compiled: usize,
    /// Files whose object was used as it was.
    pub reused: usize,
    /// Files whose earlier object came back from the cache.
    pub restored: usize,
}

impl Reuse {
    pub fn total(&self) -> usize {
        self.compiled + self.reused + self.restored
    }
}

/// Runs `f` over `items` on all threads, results in order.
pub fn par_map<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let n = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 16);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let out: Vec<Mutex<Option<R>>> = items.iter().map(|_| Mutex::new(None)).collect();
    std::thread::scope(|s| {
        for _ in 0..n.min(items.len()) {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if i >= items.len() {
                        break;
                    }
                    *out[i].lock().unwrap() = Some(f(&items[i]));
                }
            });
        }
    });
    out.into_iter().map(|m| m.into_inner().unwrap().expect("every item mapped")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("swrc_incr_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn finds_local_includes() {
        let t = b"/* x */\n#include \"swrc_runtime.h\"\n#include <stdint.h>\nint a;\n#include \"swrc_image.h\"\n#include \"broken\n";
        assert_eq!(local_includes(t), ["swrc_runtime.h", "swrc_image.h"]);
    }

    #[test]
    fn fingerprints_cover_source_headers_flags_and_compiler() {
        let d = scratch("fp");
        std::fs::write(d.join("a.c"), "#include \"h.h\"\nint a;\n").unwrap();
        std::fs::write(d.join("h.h"), "#include \"g.h\"\n").unwrap();
        std::fs::write(d.join("g.h"), "int g;\n").unwrap();
        let r = Recipe::new("clang 22", &["-O2", "-c"], "x86_64");
        let fp = |r: &Recipe, v: &str| fingerprint(&d, "a.c", r, &Headers::new(&d), v).unwrap();
        let base = fp(&r, "");
        assert_eq!(base, fp(&r, ""), "the same inputs, the same fingerprint");
        assert_ne!(base, fp(&Recipe::new("clang 22", &["-O1", "-c"], "x86_64"), ""), "flags");
        assert_ne!(base, fp(&Recipe::new("clang 21", &["-O2", "-c"], "x86_64"), ""), "compiler");
        assert_ne!(base, fp(&Recipe::new("clang 22", &["-O2", "-c"], "aarch64"), ""), "target");
        assert_ne!(base, fp(&r, "O0"), "a per-file variant");
        // Flags are told apart, not just joined.
        assert_ne!(Recipe::new("c", &["-O2", "-c"], "t"), Recipe::new("c", &["-O2-c"], "t"));
        // A header included by a header.
        std::fs::write(d.join("g.h"), "int g2;\n").unwrap();
        assert_ne!(base, fp(&r, ""));
        std::fs::write(d.join("g.h"), "int g;\n").unwrap();
        assert_eq!(base, fp(&r, ""));
        // The file itself.
        std::fs::write(d.join("a.c"), "#include \"h.h\"\nint b;\n").unwrap();
        assert_ne!(base, fp(&r, ""));
        assert!(fingerprint(&d, "gone.c", &r, &Headers::new(&d), "").is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn manifest_is_a_journal_that_survives_a_stop() {
        let d = scratch("journal");
        let fp = "0123456789abcdef0123456789abcdef";
        std::fs::write(d.join("a.o"), b"object a").unwrap();
        std::fs::write(d.join("b.o"), b"object b").unwrap();
        {
            let m = Manifest::load(&d);
            assert!(m.is_empty());
            assert!(m.record(&d, "a.o", fp));
            assert!(m.record(&d, "b.o", fp));
            // b is being compiled again when the build stops.
            m.invalidate("b.o");
        }
        let m = Manifest::load(&d);
        assert!(m.is_current(&d, "a.o", fp));
        assert!(!m.is_current(&d, "b.o", fp), "a file that was being compiled is not taken");
        assert!(!m.is_current(&d, "a.o", "ffffffffffffffffffffffffffffffff"), "another fingerprint");
        // A half-written last line (a stop mid-write) is not taken.
        let mut t = std::fs::read_to_string(d.join(MANIFEST)).unwrap();
        t += "b.o\t0123456789abcdef";
        std::fs::write(d.join(MANIFEST), &t).unwrap();
        let m = Manifest::load(&d);
        assert!(m.is_current(&d, "a.o", fp) && m.get("b.o").is_none());
        // A changed or cut object is not taken.
        std::fs::write(d.join("a.o"), b"object A").unwrap();
        assert!(!m.is_current(&d, "a.o", fp), "same size, other bytes");
        std::fs::write(d.join("a.o"), b"object").unwrap();
        assert!(!m.is_current(&d, "a.o", fp), "cut short");
        // Compacted: one line per object.
        std::fs::write(d.join("a.o"), b"object a").unwrap();
        m.record(&d, "a.o", fp);
        m.compact(&d).unwrap();
        let t = std::fs::read_to_string(d.join(MANIFEST)).unwrap();
        assert_eq!(t.lines().count(), 2, "{t}");
        assert!(Manifest::load(&d).is_current(&d, "a.o", fp));
        assert_eq!(listed_objects(&d), HashSet::from(["a.o".to_string()]));
        assert!(can_reuse(&d) && looks_reusable(&d));
        // Garbage: nothing taken.
        std::fs::write(d.join(MANIFEST), "\u{0}\u{1}garbage\n\t\t\t\n").unwrap();
        assert!(Manifest::load(&d).is_empty() && !can_reuse(&d));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn cache_gives_back_whole_objects_only() {
        let d = scratch("cache");
        let (fp1, fp2) = ("11111111111111111111111111111111", "22222222222222222222222222222222");
        std::fs::write(d.join("a.o"), b"first object").unwrap();
        let m = Manifest::load(&d);
        m.record(&d, "a.o", fp1);
        let c = Cache::open(&d);
        c.stash(&d, "a.o", &m.get("a.o").unwrap());
        assert!(!d.join("a.o").exists());
        std::fs::write(d.join("a.o"), b"second").unwrap();
        m.record(&d, "a.o", fp2);
        // Opened again (the next build): fp1's object comes back.
        let c = Cache::open(&d);
        assert!(c.restore(&d, "a.o", fp2).is_none(), "never stashed");
        let e = c.restore(&d, "a.o", fp1).unwrap();
        assert_eq!(std::fs::read(d.join("a.o")).unwrap(), b"first object");
        assert_eq!(e.fp, fp1);
        // A damaged one is dropped, not used.
        c.stash(&d, "a.o", &e);
        let kept: Vec<_> = std::fs::read_dir(d.join(CACHE_DIR)).unwrap().flatten().map(|e| e.path()).collect();
        assert_eq!(kept.len(), 1);
        std::fs::write(&kept[0], b"first objecT").unwrap();
        let c = Cache::open(&d);
        assert!(c.restore(&d, "a.o", fp1).is_none());
        assert!(!kept[0].exists());
        // Pruned to the limit, newest kept.
        std::fs::create_dir_all(d.join(CACHE_DIR)).unwrap();
        for i in 0..4u8 {
            let p = d.join(CACHE_DIR).join(format!("{}.{}.o", format!("{i}").repeat(32), "a".repeat(32)));
            std::fs::write(&p, vec![i; 100]).unwrap();
            let t = std::time::SystemTime::now() - std::time::Duration::from_secs(100 - i as u64);
            std::fs::File::options().write(true).open(&p).unwrap().set_modified(t).unwrap();
        }
        assert_eq!(Cache::open(&d).prune(250), 200);
        let left: HashSet<String> = std::fs::read_dir(d.join(CACHE_DIR)).unwrap().flatten().map(|e| e.file_name().to_string_lossy()[..1].to_string()).collect();
        assert_eq!(left, HashSet::from(["2".to_string(), "3".to_string()]));
        assert_eq!(Cache::open(&d).prune(0), 0);
        assert!(!d.join(CACHE_DIR).exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn par_map_keeps_order() {
        let v: Vec<u32> = (0..100).collect();
        assert_eq!(par_map(&v, |x| x * 2), (0..100).map(|x| x * 2).collect::<Vec<_>>());
        assert!(par_map(&Vec::<u32>::new(), |x| *x).is_empty());
    }
}
