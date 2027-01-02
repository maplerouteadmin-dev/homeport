use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand};
use serde::Serialize;
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};
use swrc_formats::{
    elf,
    keys::KeySet,
    nca::{ContentType, Nca, SubReader},
    nso,
    pfs0::{Entry, Pfs0},
    romfs::RomFs,
    ticket,
};

mod hang;
#[macro_use]
mod say;
mod presence;
mod cri;
mod narc;
mod xeno;
mod nros;
mod resume;
mod setup;
mod space;

#[derive(Parser)]
#[command(name = "swrc", version, about = "Inspect, extract and recompile user-supplied Nintendo Switch software")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
#[allow(clippy::large_enum_variant)]
enum Command {
    Info(Common),
    Extract(Extract),
    /// Recompile an NRO, NSO or extracted ELF to C source
    Recomp(Recomp),
    /// Compile `recomp` output into a module that `run` can load
    Build(Build),
    /// Check that a working C compiler is there (Prepare does this first,
    /// so a missing one is found in seconds, not after the long steps)
    CheckCompiler(CheckCompiler),
    /// Run a built module on the Horizon runtime
    Run(Run),
    /// Extract the system shared fonts (.bfttf) from your console's firmware
    Fonts(Fonts),
    /// Extract only the game's name and icons (control data) into OUT/control
    Control(Extract),
    /// Check that OUT's drive has room for what `extract` (and the rest of
    /// a Prepare) writes, without writing anything
    CheckSpace(CheckSpace),
    /// Check a game's setup before Prepare, in a second or two and without
    /// writing (Homeport's checklist): the keys open the files, each file is
    /// what it was chosen as, the version is supported, the folder can be
    /// written and the drive has room. One line of JSON
    CheckSetup(CheckSetup),
    /// Check that the console firmware's fonts can be read with the keys,
    /// without extracting anything
    CheckFonts(CheckFonts),
    /// Remove a prepared game's browsable romfs folder (the game runs from
    /// romfs.bin; earlier versions left both)
    RemoveRomfsFolder(RemoveRomfsFolder),
    /// Remove a prepared game's build files (the C code and object files
    /// in recomp/; playing needs only the module and its data files, and
    /// preparing again makes them anew). Homeport's Prepare ends with this
    RemoveBuildFiles(RemoveBuildFiles),
    /// Look for files an older Homeport (before 0.4.4) built with clang's
    /// scheduler off, which clang 18 can get wrong (Linux); with --fix,
    /// build just those again at -O0 and relink
    OldCode(OldCode),
    /// Translate the shaders found in the game's files ahead of play (into
    /// the game's shader cache), so they don't hitch the first time
    Shaders(Shaders),
    /// Build a shader cache's pipelines (its warm-up list) and shader
    /// libraries with the graphics driver, so its caches hold them before
    /// the first play (`shaders` runs this for the games that need it)
    Prebuild(Prebuild),
    /// Extract the NRO modules registered by the game's NRR files
    Nros(nros::Nros),
    /// Compile for a linked machine (a Steam Deck's `swrc build` with
    /// SWRC_HELPER=<this machine>:<port>): Homeport does this by itself;
    /// this is for a PC without it, or testing
    CompileHelper(CompileHelper),
}
#[derive(Args)]
struct CompileHelper {
    #[arg(long, default_value_t = 47831)]
    port: u16,
    /// The secret both sides know (64 hex digits; the other side's
    /// SWRC_HELPER_SECRET)
    #[arg(long)]
    secret: String,
}
#[derive(Args)]
struct Shaders {
    /// The game's RomFS image (romfs.bin from `extract`), or an unpacked
    /// RomFS folder (romfs/ from `extract --browse`)
    #[arg(long)]
    romfs: PathBuf,
    /// The shader cache to fill (the game folder's shader_cache)
    #[arg(long)]
    out: PathBuf,
    /// Only count how many are found and already cached
    #[arg(long)]
    check: bool,
}
#[derive(Args)]
struct Prebuild {
    /// The game's shader cache (with its pipelines.list)
    #[arg(long)]
    cache: PathBuf,
    /// Also build the cache's compute shaders
    #[arg(long)]
    computes: bool,
}
#[derive(Args)]
struct Fonts {
    #[arg(long, value_name = "PROD.KEYS")]
    keys: PathBuf,
    /// Folder of firmware content (.nca files, or folders named *.nca holding
    /// a file "00", as emulators store installed firmware)
    #[arg(long)]
    firmware: PathBuf,
    /// Output folder for the .bfttf files (pass it to `swrc run --shared-fonts`)
    #[arg(long)]
    out: PathBuf,
}
#[derive(Args)]
struct Build {
    /// Directory written by `swrc recomp`
    #[arg(long)]
    recomp: PathBuf,
    /// Output module (default: <recomp>/game.dll, .so or .dylib)
    #[arg(long)]
    out: Option<PathBuf>,
    /// C optimisation level (0-2)
    #[arg(long, default_value_t = 2)]
    opt: u32,
    /// Compile only these files again (comma separated, e.g.
    /// swrc_funcs_27.c,swrc_funcs_66.c), at -O0, and relink: files an older
    /// Homeport built with the scheduler off (see swrc_recomp::oldsched).
    /// Their old objects come back if it fails.
    #[arg(long, value_delimiter = ',')]
    at_o0: Vec<String>,
}
#[derive(Args)]
struct Run {
    /// Module built by `swrc build`
    #[arg(long)]
    module: PathBuf,
    /// Relocated image (default: swrc_image.bin beside the module)
    #[arg(long)]
    image: Option<PathBuf>,
    /// Heap size in MiB
    #[arg(long, default_value_t = 128)]
    heap_mb: u64,
    /// Host folder used as the SD card (default: `sdmc` beside the module)
    #[arg(long)]
    sdmc: Option<PathBuf>,
    /// The program's RomFS image (`romfs.bin` from `swrc extract`; default:
    /// romfs.bin beside the module, if present)
    #[arg(long, value_name = "ROMFS.BIN")]
    romfs: Option<PathBuf>,
    /// A mod folder laid out like the RomFS (a mod's `romfs` folder): its
    /// files replace the game's or are added. Repeatable; later ones win
    #[arg(long = "mod", value_name = "FOLDER")]
    mods: Vec<PathBuf>,
    /// Folder for save data (default: `save` beside the module)
    #[arg(long)]
    saves: Option<PathBuf>,
    /// Folder with the system shared fonts (.bfttf) dumped from your console
    #[arg(long)]
    shared_fonts: Option<PathBuf>,
    /// Let unknown services and commands succeed with empty replies
    #[arg(long)]
    lenient: bool,
    /// What the software keyboard answers (for example your trainer name)
    #[arg(long, value_name = "TEXT")]
    keyboard_text: Option<String>,
    /// Do not open a window (frames are still decoded; see --screenshot)
    #[arg(long)]
    headless: bool,
    /// Ask the program to exit after this many frames have been displayed
    #[arg(long, value_name = "N")]
    exit_after_frames: Option<u64>,
    /// Do not play audio (it is still consumed in real time)
    #[arg(long)]
    mute: bool,
    /// Save the last displayed frame as a .bmp when the program exits
    #[arg(long, value_name = "FILE.bmp")]
    screenshot: Option<PathBuf>,
    /// Ask which save to play, in the game window, before the game starts
    /// (the saves in saves.json in the game's folder, beside recomp/)
    #[arg(long)]
    choose_save: bool,
    /// The window's title (the game's name)
    #[arg(long, value_name = "TEXT")]
    title: Option<String>,
    /// The window's icon (an .ico file; Windows)
    #[arg(long, value_name = "FILE.ico")]
    icon: Option<PathBuf>,
    /// Write everything the game logs to FILE instead of the console (for
    /// launches from Steam; on Windows no console window is shown)
    #[arg(long, value_name = "FILE")]
    log: Option<PathBuf>,
    /// Record the audio the program plays to a .wav (it is not played)
    #[arg(long, value_name = "FILE.wav")]
    capture_audio: Option<PathBuf>,
    /// Start without the applet framework (libnx AppletType None; no hid)
    #[arg(long)]
    no_applet: bool,
    /// Log every IPC request with its result
    #[arg(long)]
    trace: bool,
    /// Log every system call
    #[arg(long)]
    trace_svc: bool,
    /// Log GPU draws and dump shader programs
    #[arg(long)]
    trace_gpu: bool,
    /// Do not echo guest debug output and runtime diagnostics
    #[arg(long)]
    quiet: bool,
    /// Local wireless play over the LAN (the game's "local play"; ldn_mitm's
    /// protocol, UDP and TCP port 11452). Same as SWRC_LDN=1
    #[arg(long)]
    local_play: bool,
    /// 60 fps in a game that has that setting (Kirby and the Forgotten Land; off by default)
    #[arg(long)]
    fps60: bool,
    /// The console's system language (ja, en-US, fr, de, it, es, zh-CN, ko,
    /// nl, pt, ru, zh-TW, en-GB, fr-CA, es-419, zh-Hans, zh-Hant, pt-BR;
    /// en-US by default). Games that follow it start in it, or in the
    /// closest language they have. Same as SWRC_LANGUAGE
    #[arg(long, value_name = "CODE")]
    language: Option<String>,
    /// This machine's address for local play, and what its sockets bind to
    /// (two copies on one PC: 127.0.0.1 and 127.0.0.2). Same as SWRC_LDN_IP
    #[arg(long, value_name = "A.B.C.D")]
    ldn_ip: Option<String>,
    /// A friend's address to search besides the broadcast (a VPN without
    /// broadcasts; repeatable). Same as SWRC_LDN_PEERS
    #[arg(long, value_name = "A.B.C.D[:PORT]")]
    ldn_peer: Vec<String>,
    /// Arguments passed to the program (after `--`)
    #[arg(last = true)]
    args: Vec<String>,
}
#[derive(Args)]
struct Recomp {
    /// Executable to recompile (.nro, .nso, or .elf from `extract`), or an
    /// ExeFS folder from `extract` (rtld, main, subsdk*, sdk as one program)
    #[arg(long)]
    input: PathBuf,
    /// Output directory for generated C sources
    #[arg(long)]
    out: PathBuf,
    /// Optional TOML config (load base, extra functions, jump tables)
    #[arg(long)]
    config: Option<PathBuf>,
    /// NROs the program loads itself through nn::ro (from `swrc nros`),
    /// recompiled with it (default: the `nro` folder beside an ExeFS input)
    #[arg(long)]
    nros: Option<PathBuf>,
    /// Directory of IPS/pchtxt code patches (repeatable). Files may be in the
    /// directory itself or its `exefs` child, as in emulator mod layouts.
    #[arg(long, value_name = "DIR")]
    patches: Vec<PathBuf>,
}
#[derive(Args)]
struct Common {
    #[arg(long, value_name = "PROD.KEYS")]
    keys: PathBuf,
    #[arg(long, value_name = "TITLE.KEYS")]
    title_keys: Option<PathBuf>,
    /// The game, dumped from your own cartridge (.xci) or account (.nsp)
    #[arg(long, value_name = "GAME.NSP|XCI")]
    nsp: PathBuf,
    /// The game's update, dumped from your own console as its own NSP: its
    /// code replaces the base game's, and its RomFS patches the base one.
    /// Repeatable: updates include the ones before them, so the newest is
    /// applied and the others are skipped.
    #[arg(long, value_name = "UPDATE.NSP")]
    update: Vec<PathBuf>,
    /// DLC (add-on content) NSPs dumped from your own console (repeatable;
    /// one file may hold several)
    #[arg(long, value_name = "DLC.NSP")]
    dlc: Vec<PathBuf>,
    /// For a title of several programs (a launcher and the games it starts):
    /// the program to take, by index (default 0; SWRC_PROGRAM=<index> too)
    #[arg(long, value_name = "INDEX")]
    program: Option<u64>,
}
#[derive(Args)]
struct Extract {
    #[command(flatten)]
    common: Common,
    #[arg(long)]
    out: PathBuf,
    /// Also unpack every RomFS file into OUT/romfs to browse (as much space
    /// again as romfs.bin; nothing Homeport does needs it). SWRC_BROWSE=1
    /// does the same.
    #[arg(long)]
    browse: bool,
}
#[derive(Args)]
struct CheckSpace {
    #[command(flatten)]
    extract: Extract,
    /// Count this many programs of the title (a launcher and the games it
    /// starts), the later ones in OUT/programs/<index>
    #[arg(long, value_name = "COUNT", default_value_t = 1)]
    programs: u64,
}
#[derive(Args)]
struct CheckSetup {
    #[command(flatten)]
    space: CheckSpace,
    /// Also read every file through and compare it with its own checksums
    /// (minutes: as long as reading the whole dump)
    #[arg(long)]
    deep: bool,
}
#[derive(Args)]
struct CheckFonts {
    #[arg(long, value_name = "PROD.KEYS")]
    keys: PathBuf,
    #[arg(long)]
    firmware: PathBuf,
}
#[derive(Args)]
struct CheckCompiler {
    /// Only say whether one works (and what Prepare would do), setting
    /// nothing up: "compiler: ready|set up by prepare|box|missing"
    #[arg(long)]
    no_setup: bool,
}
#[derive(Args)]
struct RemoveRomfsFolder {
    /// The prepared game's folder (with romfs.bin and romfs)
    #[arg(long)]
    game: PathBuf,
    /// Only say how much it would free
    #[arg(long)]
    dry_run: bool,
}

#[derive(Args)]
struct OldCode {
    /// The prepared game's folder (the one holding prepare.log and recomp/)
    #[arg(long)]
    game: PathBuf,
    /// Build the files found again (`swrc build --at-o0`)
    #[arg(long)]
    fix: bool,
}

#[derive(Args)]
struct RemoveBuildFiles {
    /// The prepared game's folder (the one holding recomp/)
    #[arg(long)]
    game: PathBuf,
    /// Only say how much it would free
    #[arg(long)]
    dry_run: bool,
    /// The compiled code kept for a quicker next Prepare too (that one then
    /// compiles everything again)
    #[arg(long)]
    all: bool,
}

#[derive(Clone, Serialize)]
struct ContentInfo {
    file: String,
    size: u64,
    content_type: ContentType,
    program_id: String,
    key_generation: u8,
    rights_id: String,
}
#[derive(Serialize)]
struct Metadata {
    title_id: String,
    version: u32,
    key_generation: u8,
    contents: Vec<ContentInfo>,
    nsos: Vec<String>,
}
struct Loaded {
    file: File,
    ncas: Vec<(Entry, Nca)>,
    meta: Metadata,
    /// The update's file and NCAs, when one was given.
    update: Option<(File, Vec<(Entry, Nca)>)>,
    /// The version players see, from the chosen update's file name.
    update_hint: Option<String>,
    /// DLC: the file each came from, and its add-on content NCAs.
    dlc: Vec<(PathBuf, File, NcaList)>,
}

/// An NSP's NCAs (with the keys of its tickets).
/// An opened dump: its file, its NCAs (with their container entries) and
/// what they are.
type NcaList = Vec<(Entry, Nca)>;
type OpenedArchive = (File, NcaList, Vec<ContentInfo>);

/// Opens a game dump: an .nsp (a PFS0 with NCAs and maybe tickets) or an
/// .xci (a game card image; its secure partition's NCAs).
fn open_archive(path: &Path, keys: &KeySet) -> Result<OpenedArchive> {
    let mut file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let len = file.metadata()?.len();
    let mut tickets = HashMap::new();
    let entries = if swrc_formats::xci::is_xci(&mut file) {
        swrc_formats::xci::game_entries(&mut file, len).with_context(|| format!("reading {} (game card image)", path.display()))?
    } else {
        let nsp = Pfs0::parse(&mut file, 0, len).with_context(|| format!("reading {}: not an .nsp or .xci dump", path.display()))?;
        for e in nsp.entries.iter().filter(|e| e.name.to_ascii_lowercase().ends_with(".tik")) {
            if e.size > 1024 * 1024 {
                bail!("ticket `{}` is unreasonably large", e.name);
            }
            file.seek(SeekFrom::Start(e.offset))?;
            let mut b = vec![0; e.size as usize];
            file.read_exact(&mut b)?;
            let t = ticket::parse(&b).with_context(|| format!("parsing ticket `{}`", e.name))?;
            tickets.insert(t.rights_id, t.encrypted_title_key);
        }
        nsp.entries
    };
    let mut ncas = Vec::new();
    let mut contents = Vec::new();
    for e in entries.iter().filter(|e| e.name.to_ascii_lowercase().ends_with(".nca")) {
        let n = Nca::parse(&mut file, e.offset, e.size, keys, Some(&tickets)).with_context(|| format!("parsing NCA `{}`", e.name))?;
        contents.push(ContentInfo {
            file: e.name.clone(),
            size: e.size,
            content_type: n.content_type,
            program_id: format!("{:016x}", n.program_id),
            key_generation: n.key_generation,
            rights_id: hex::encode(n.rights_id),
        });
        ncas.push((e.clone(), n));
    }
    Ok((file, ncas, contents))
}

/// An update's NCAs without the Program NCAs of other programs than
/// `program` (hex title id): every later step takes the first Program NCA.
fn programs_of(ncas: NcaList, program: &str) -> NcaList {
    ncas.into_iter()
        .filter(|(_, n)| n.content_type != ContentType::Program || format!("{:016x}", n.program_id) == program)
        .collect()
}

/// An update's NCA: the patch title id (ending 800), or patched sections.
fn is_update_nca(n: &Nca) -> bool {
    n.program_id & 0xFFF == 0x800 || n.sections.iter().any(|s| matches!(s.encryption_type, 4 | 6))
}

/// What a dump file holds, by its NCAs (not by its name or where it was
/// put): a base game, an update and DLC, each with the game it is for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Holds {
    /// The base game's title id.
    pub game: Option<u64>,
    /// The game an update in it is for.
    pub update_for: Option<u64>,
    /// The game its add-on content is for (the first one's).
    pub dlc_for: Option<u64>,
}

pub(crate) fn holds(ncas: &NcaList) -> Holds {
    let program = |update: bool| ncas.iter().filter(|(_, n)| n.content_type == ContentType::Program && is_update_nca(n) == update).map(|(_, n)| n.program_id).min();
    Holds {
        game: program(false).map(|id| id & !0xFFF),
        update_for: program(true).map(|id| id & !0xFFF),
        dlc_for: ncas
            .iter()
            .filter(|(_, n)| matches!(n.content_type, ContentType::Data | ContentType::PublicData) && n.program_id & 0xFFF != 0)
            .map(|(_, n)| dlc_base(n.program_id))
            .next(),
    }
}

/// The chosen files, each in the place its contents belong: a file given
/// as DLC that is the game's update becomes the update, one given as an
/// update that is its DLC becomes DLC, the base game given among the extras
/// while an update sits in its place is swapped with it, and a second copy
/// of the base game among the extras is left out. `files`: what each file
/// holds (None: it couldn't be read; it stays where it was put, and the
/// step that opens it says why). Anything else (another game's files) stays
/// too, for the same reason. The second value: what was moved, in words.
///
/// Homeport's window can only guess a file's kind from its ticket or its
/// name; a dump with neither (a cartridge's update, a renamed file) was
/// "not a game dump" or "has no update program" at the first step.
pub(crate) fn sorted_roles(common: &Common, files: &dyn Fn(&Path) -> Option<Holds>) -> (Common, Vec<String>) {
    let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string());
    let mut notes = Vec::new();
    let mut c = Common {
        keys: common.keys.clone(),
        title_keys: common.title_keys.clone(),
        nsp: common.nsp.clone(),
        update: Vec::new(),
        dlc: Vec::new(),
        program: common.program,
    };
    let mut extras: Vec<(PathBuf, bool)> = common.update.iter().map(|p| (p.clone(), true)).chain(common.dlc.iter().map(|p| (p.clone(), false))).collect();
    // The base game among the extras, and something else in its place.
    let base = files(&c.nsp);
    if let Some(b) = base.filter(|b| b.game.is_none())
        && let Some(of) = b.update_for.or(b.dlc_for)
        && let Some(at) = extras.iter().position(|(p, _)| files(p).is_some_and(|h| h.game == Some(of)))
    {
        let (game, _) = extras.remove(at);
        notes.push(format!("{} is the base game and {} is {}: used that way round.", name(&game), name(&c.nsp), if b.update_for.is_some() { "its update" } else { "its DLC" }));
        extras.push((std::mem::replace(&mut c.nsp, game), b.update_for.is_some()));
    }
    let game = files(&c.nsp).and_then(|h| h.game);
    for (p, as_update) in extras {
        let (update, dlc) = match (files(&p), game) {
            (Some(h), Some(g)) => {
                if h.game == Some(g) && h.update_for != Some(g) && h.dlc_for != Some(g) {
                    notes.push(format!("{} is the base game again: left out.", name(&p)));
                    continue;
                }
                match (h.update_for == Some(g), h.dlc_for == Some(g)) {
                    (false, false) => (as_update, !as_update),
                    found => found,
                }
            }
            _ => (as_update, !as_update),
        };
        if update && !as_update {
            notes.push(format!("{} is the game's update, not DLC: used as the update.", name(&p)));
        }
        if dlc && as_update && !update {
            notes.push(format!("{} is the game's DLC, not an update: used as DLC.", name(&p)));
        }
        if update {
            c.update.push(p.clone());
        }
        if dlc {
            c.dlc.push(p);
        }
    }
    (c, notes)
}

fn load(common: &Common) -> Result<Loaded> {
    let mut keys = KeySet::from_prod_file(&common.keys).with_context(|| format!("reading {}", common.keys.display()))?;
    if let Some(p) = &common.title_keys {
        keys.add_title_keys_file(p).with_context(|| format!("reading {}", p.display()))?;
    }
    // Each file in the place its contents belong (`sorted_roles`); with no
    // update or DLC chosen there is nothing to sort.
    let sorted;
    let common = if common.update.is_empty() && common.dlc.is_empty() {
        common
    } else {
        let (c, notes) = sorted_roles(common, &|p| open_archive(p, &keys).ok().map(|(_, ncas, _)| holds(&ncas)));
        for n in notes {
            println!("Note: {n}");
        }
        sorted = c;
        &sorted
    };
    let mut loaded = load_base(common, &keys)?;
    let base_id = loaded.meta.title_id.clone();
    // Program n of a multi-program title (Super Mario 3D All-Stars: ...001
    // to ...003) takes its patch from the title's one update file.
    let base_group = u64::from_str_radix(&base_id, 16).unwrap_or(0) & !0xFFF;
    let same_game = |id: u64| id & !0xFFF == base_group;
    // Updates: the newest (by its CNMT version) wins, including one on the
    // game card itself.
    for up in &common.update {
        let (mut file, ncas, contents) = open_archive(up, &keys)?;
        // Its control data too: that NCA carries the base title id and no
        // patched sections, so the newer name, icon and display version
        // were dropped and the base game's used (Mario Kart 8 Deluxe showed
        // "Ver. 1.0.0" with update 4.0.1).
        let ncas: Vec<(Entry, Nca)> =
            ncas.into_iter().filter(|(_, n)| is_update_nca(n) || n.content_type == ContentType::Control).collect();
        let program = ncas
            .iter()
            .find(|(_, n)| n.content_type == ContentType::Program)
            .ok_or_else(|| anyhow::anyhow!("{} has no update program: is it the game's update?", up.display()))?;
        if !same_game(program.1.program_id) {
            bail!(
                "{} is an update for {:016x}, not this game ({base_id})",
                up.display(),
                program.1.program_id & !0xFFF
            );
        }
        // An update may patch several programs (Bayonetta 3's 1.2.0: ...000
        // and ...001), in any order in its file: only the base program's
        // patch is used (the first found, another program's, made the RomFS
        // fail its hashes).
        let ncas = programs_of(ncas, &base_id);
        let Some(program) = ncas.iter().find(|(_, n)| n.content_type == ContentType::Program) else {
            bail!("{} has no update program for this game's program {base_id}", up.display());
        };
        let version = read_version(&mut file, &ncas).unwrap_or(0);
        if loaded.update.is_some() && version <= loaded.meta.version {
            println!(
                "Skipping update v{} ({}): v{} is newer.",
                version >> 16,
                up.display(),
                loaded.meta.version >> 16
            );
            continue;
        }
        loaded.meta.nsos = list_nsos(&mut file, &program.1).context("reading the update's ExeFS")?;
        loaded.meta.version = version;
        loaded.meta.contents.extend(contents);
        println!("Update v{} found ({}).", version >> 16, up.display());
        loaded.update = Some((file, ncas));
        loaded.update_hint = up.file_name().and_then(|n| n.to_str()).and_then(swrc_profiles::support::version_in_name);
    }
    // DLC: every add-on content NCA in each file (a file may hold several).
    let mut seen = std::collections::HashSet::new();
    for d in &common.dlc {
        let (file, ncas, contents) = open_archive(d, &keys)?;
        let data: Vec<(Entry, Nca)> = ncas
            .into_iter()
            .filter(|(_, n)| matches!(n.content_type, ContentType::Data | ContentType::PublicData))
            .collect();
        if data.is_empty() {
            bail!("{} has no add-on content: is it DLC?", d.display());
        }
        let mut mine = Vec::new();
        for (e, n) in data {
            if !same_game(dlc_base(n.program_id)) || n.program_id & 0xFFF == 0 {
                bail!("{} is DLC for another game ({:016x})", d.display(), dlc_base(n.program_id));
            }
            if seen.insert(n.program_id) {
                println!("DLC {:016x} found ({}).", n.program_id, d.display());
                mine.push((e, n));
            } else {
                println!("Skipping DLC {:016x} in {}: it was given twice.", n.program_id, d.display());
            }
        }
        loaded.meta.contents.extend(contents);
        if !mine.is_empty() {
            loaded.dlc.push((d.clone(), file, mine));
        }
    }
    Ok(loaded)
}

/// The game a DLC title ID belongs to (DLC IDs are the game's + 0x1000 + n).
fn dlc_base(id: u64) -> u64 {
    id.wrapping_sub(0x1000) & !0xFFF
}

fn load_base(common: &Common, keys: &KeySet) -> Result<Loaded> {
    let (mut file, ncas, contents) = open_archive(&common.nsp, keys)?;
    // A game card image may carry the game's update beside the base game.
    let (update_ncas, ncas): (NcaList, NcaList) = ncas.into_iter().partition(|(_, n)| is_update_nca(n));
    // A multi-program title (Kingdom Hearts HD 1.5+2.5 ReMIX: a launcher and
    // the collection's games as programs ...000 to ...005) is one program at
    // a time: the lowest index unless --program (or SWRC_PROGRAM) picks another.
    // Single-program games are unchanged.
    let programs: Vec<u64> = ncas.iter().filter(|(_, n)| n.content_type == ContentType::Program).map(|(_, n)| n.program_id).collect();
    let ncas = if programs.len() > 1 {
        let base = programs.iter().min().copied().unwrap_or(0);
        let want = common.program.or_else(|| std::env::var("SWRC_PROGRAM").ok().and_then(|v| v.trim().parse::<u64>().ok())).unwrap_or(0);
        let id = base + want;
        if !programs.contains(&id) {
            bail!("{} has no program {want} ({} programs)", common.nsp.display(), programs.len());
        }
        println!("Program {id:016x} ({} programs in this title).", programs.len());
        ncas.into_iter().filter(|(_, n)| n.program_id == id).collect()
    } else {
        ncas
    };
    let Some(program) = ncas.iter().find(|(_, n)| n.content_type == ContentType::Program) else {
        if update_ncas.iter().any(|(_, n)| n.content_type == ContentType::Program) {
            bail!(
                "{} is an update, not the base game: choose the base game, and this as its update",
                common.nsp.display()
            );
        }
        bail!("{} contains no program", common.nsp.display());
    };
    let nsos = list_nsos(&mut file, &program.1).context("reading Program ExeFS")?;
    let meta = Metadata {
        title_id: format!("{:016x}", program.1.program_id),
        version: read_version(&mut file, &ncas).unwrap_or(0),
        key_generation: program.1.key_generation,
        contents,
        nsos,
    };
    let mut loaded = Loaded {
        file,
        ncas,
        meta,
        update: None,
        update_hint: None,
        dlc: Vec::new(),
    };
    // The card's update for this program only (see `programs_of`).
    let update_ncas = programs_of(update_ncas, &loaded.meta.title_id);
    if let Some((_, up)) = update_ncas.iter().find(|(_, n)| n.content_type == ContentType::Program) {
        // The update in the same file, read through a handle of its own.
        let mut ufile = File::open(&common.nsp)?;
        loaded.meta.nsos = list_nsos(&mut ufile, up).context("reading the card's update ExeFS")?;
        loaded.meta.version = read_version(&mut ufile, &update_ncas).unwrap_or(0);
        println!("Update v{} found in {}.", loaded.meta.version >> 16, common.nsp.display());
        loaded.update = Some((ufile, update_ncas));
    }
    Ok(loaded)
}

fn pfs0_for_section<'a>(file: &'a mut File, nca: &Nca, index: usize) -> Result<(SubReader<swrc_formats::nca::CtrReader<'a, File>>, Pfs0)> {
    let (off, size) = nca.pfs0_region(index)?;
    let sr = nca.section_reader(file, index)?;
    let mut sub = SubReader::new(sr, off, size)?;
    let p = Pfs0::parse(&mut sub, 0, size)?;
    Ok((sub, p))
}
fn exefs_index(n: &Nca) -> Result<usize> {
    n.sections
        .iter()
        .position(|s| s.fs_type == 1 && s.hash_type == 2)
        .ok_or_else(|| anyhow::anyhow!("Program NCA has no ExeFS PFS0 section"))
}
fn list_nsos(file: &mut File, nca: &Nca) -> Result<Vec<String>> {
    let idx = exefs_index(nca)?;
    let (mut r, p) = pfs0_for_section(file, nca, idx)?;
    let mut out = Vec::new();
    for e in &p.entries {
        r.seek(SeekFrom::Start(e.offset))?;
        let mut m = [0u8; 4];
        if e.size >= 4 && r.read_exact(&mut m).is_ok() && &m == b"NSO0" {
            out.push(e.name.clone());
        }
    }
    Ok(out)
}
fn read_version(file: &mut File, ncas: &[(Entry, Nca)]) -> Result<u32> {
    for (_, n) in ncas.iter().filter(|(_, n)| n.content_type == ContentType::Meta) {
        for i in 0..n.sections.len() {
            if n.sections[i].fs_type != 1 || n.sections[i].hash_type != 2 {
                continue;
            }
            let (mut r, p) = pfs0_for_section(file, n, i)?;
            if let Some(e) = p.entries.iter().find(|e| e.name.ends_with(".cnmt")) {
                r.seek(SeekFrom::Start(e.offset + 8))?;
                let mut b = [0; 4];
                r.read_exact(&mut b)?;
                return Ok(u32::from_le_bytes(b));
            }
        }
    }
    bail!("no CNMT version found")
}

/// Fails when a copied RomFS did not match its dump's hash tree.
fn hashes_match(check: swrc_formats::nca::BlockCheck, what: &str) -> Result<()> {
    match check.finish() {
        None => {
            println!("Checked {what}: every block matches the dump's own hashes.");
            Ok(())
        }
        Some(at) => {
            bail!("{what} do not match the dump's hashes (first difference at 0x{at:x}): the dump is damaged, or the update is for another version of the game")
        }
    }
}

/// Why the updated RomFS failed its hashes at image offset `at`, which
/// comes from the update's own data (`from_update`) or the base game's
/// RomFS section at `phys`: a damaged update, a damaged base game, or a base
/// game whose files are whole but not the ones this update patches.
fn explain_patch_mismatch(loaded: &mut Loaded, base: &Nca, bi: usize, update: &(Entry, Nca), at: u64, from_update: bool, phys: u64) -> String {
    let base_name = loaded.ncas.iter().find(|(_, n)| n.content_type == ContentType::Program).map(|(e, _)| e.name.clone()).unwrap_or_default();
    let ids = format!("(base program {base_name}, update program {})", update.0.name);
    if from_update {
        return format!(
            "the updated game's files do not match the dump's hashes (first difference at 0x{at:x}, in the update's own data): the update file is damaged; dump the update again {ids}"
        );
    }
    let block = base.ivfc(bi).ok().and_then(|t| t.levels.last().map(|l| (t.clone(), l.offset, l.block)));
    let own = block.and_then(|(tree, image_off, len)| {
        let mut r = base.section_reader(&mut loaded.file, bi).ok()?;
        phys.checked_sub(image_off).map(|o| tree.check_range(&mut r, o, len))
    });
    match own {
        Some(Ok(None)) => format!(
            "the updated game's files do not match the dump's hashes (first difference at 0x{at:x}, in data the update takes from the base game): the base game file is whole (its own hashes match) but is not the release this update was made for, or the update is for another version of the game {ids}"
        ),
        Some(Ok(Some(_))) => format!(
            "the updated game's files do not match the dump's hashes (first difference at 0x{at:x}, in data the update takes from the base game): the base game file is damaged (its own hashes fail there); dump the base game again {ids}"
        ),
        _ => format!(
            "the updated game's files do not match the dump's hashes (first difference at 0x{at:x}, in data the update takes from the base game at 0x{phys:x}): the base game file is damaged, or is not the one this update was made for {ids}"
        ),
    }
}

/// Replaces a RomFS just copied (and checked) with its expanded image when
/// its section says it is stored compressed. Returns whether it was.
fn expand_romfs(path: &Path, section: &swrc_formats::nca::Section) -> Result<bool> {
    let Some(table) = section.compression else {
        return Ok(false);
    };
    let packed = path.with_extension("packed");
    fs::rename(path, &packed)?;
    println!("Expanding the RomFS (the game stores it compressed)...");
    let mut report = reporter();
    let mut src = std::io::BufReader::with_capacity(1 << 20, File::open(&packed)?);
    let mut dst = std::io::BufWriter::with_capacity(8 << 20, File::create(path)?);
    let size = swrc_formats::compressed::expand(&mut src, table, &mut dst, |done, size| report("romfs-expand", done, size))
        .context("expanding the RomFS")?;
    dst.flush().context("writing the expanded RomFS")?;
    drop(src);
    fs::remove_file(&packed)?;
    println!("Expanded to {}.", megabytes(size));
    Ok(true)
}

fn safe_name(name: &str) -> Result<&str> {
    if !swrc_formats::plain_name(name) {
        bail!("unsafe ExeFS name `{name}`");
    }
    Ok(name)
}
fn extract(loaded: Loaded, out: &Path, browse: bool) -> Result<Metadata> {
    let mut one = [(loaded, out.to_path_buf())];
    space::check(&mut one, browse, None)?;
    let [(mut loaded, _)] = one;
    fs::create_dir_all(out)?;
    // An earlier extract's browsable copy is out of date now (and as large
    // as the game): gone first, so its room is there for the new image.
    if fs::symlink_metadata(out.join("romfs")).is_ok_and(|m| m.is_dir()) {
        println!("Removing the earlier browsable romfs folder...");
        fs::remove_dir_all(out.join("romfs")).context("removing the earlier romfs folder")?;
    }
    let program = loaded.ncas.iter().find(|(_, n)| n.content_type == ContentType::Program).unwrap().clone();
    let exedir = out.join("exefs");
    // A new conversion replaces the old code (an update's may differ).
    let _ = fs::remove_dir_all(&exedir);
    fs::create_dir_all(&exedir)?;
    // The code: the update's, which is complete, or the base game's.
    let update_program = loaded
        .update
        .as_ref()
        .and_then(|(_, ncas)| ncas.iter().find(|(_, n)| n.content_type == ContentType::Program).cloned());
    let code = update_program.clone().unwrap_or_else(|| program.clone());
    let code_file = match loaded.update.as_mut() {
        Some((f, _)) if update_program.is_some() => f,
        _ => &mut loaded.file,
    };
    let idx = exefs_index(&code.1)?;
    let (mut r, p) = pfs0_for_section(code_file, &code.1, idx)?;
    println!("Unpacking the game's code (ExeFS: {} files)...", p.entries.len());
    for e in &p.entries {
        let name = safe_name(&e.name)?;
        println!("  {name} ({})", megabytes(e.size));
        r.seek(SeekFrom::Start(e.offset))?;
        let mut magic = [0; 4];
        let is_nso = e.size >= 4 && r.read_exact(&mut magic).is_ok() && &magic == b"NSO0";
        r.seek(SeekFrom::Start(e.offset))?;
        let path = exedir.join(if is_nso { format!("{name}.nso") } else { name.to_owned() });
        let mut dst = File::create(&path)?;
        std::io::copy(&mut (&mut r).take(e.size), &mut dst)?;
        dst.flush()?;
        drop(dst);
        let mut src = File::open(&path)?;
        if is_nso {
            let mut bytes = Vec::with_capacity(e.size.try_into().unwrap_or(0));
            src.read_to_end(&mut bytes)?;
            let parsed = nso::parse(&bytes).with_context(|| format!("parsing NSO `{name}`"))?;
            fs::write(exedir.join(format!("{name}.elf")), elf::from_nso(&parsed))?;
        }
    }
    // An update's RomFS patches the base game's.
    let patch = update_program.as_ref().and_then(|u| {
        u.1.sections
            .iter()
            .position(|s| s.fs_type == 0 && s.hash_type == 3 && matches!(s.encryption_type, 4 | 6))
            .map(|i| (u.clone(), i))
    });
    if let (Some((u, ui)), Some(bi)) = (patch, program.1.sections.iter().position(|s| s.fs_type == 0 && s.hash_type == 3)) {
        let (off, size) = u.1.romfs_region(ui)?;
        let base = program.1.section_reader(&mut loaded.file, bi)?;
        let update_file = &mut loaded.update.as_mut().unwrap().0;
        let mut bktr = u.1.bktr(ui, base, update_file).context("reading the update's RomFS tables")?;
        // Every block is checked against the update's own hashes as it is
        // written: a wrong patch can't pass as the game's files.
        let mut check = u.1.ivfc(ui)?.checker(&mut bktr).context("checking the updated RomFS's hashes")?;
        let mut sub = SubReader::new(bktr, off, size)?;
        println!("Applying the update to the RomFS, all of the game's assets ({})...", megabytes(size));
        let mut report = reporter();
        let mut buf = vec![0u8; 8 << 20];
        let mut done = 0u64;
        // SWRC_RESUME=1: goes on with the romfs.bin an interrupted run left
        // (a slow network share, a full disk). What is there is checked
        // against the hashes like the rest.
        let image = out.join("romfs.bin");
        let mut dst = if swrc_runtime::envs::flag("SWRC_RESUME") && image.is_file() {
            let mut dst = fs::OpenOptions::new().read(true).write(true).open(&image)?;
            let keep = dst.metadata()?.len().min(size) >> 23 << 23;
            while done < keep {
                let n = buf.len().min((keep - done) as usize);
                dst.read_exact(&mut buf[..n]).context("reading romfs.bin")?;
                check.update(&buf[..n]);
                done += n as u64;
            }
            dst.set_len(keep)?;
            sub.seek(SeekFrom::Start(keep))?;
            println!("Going on from {}.", megabytes(keep));
            dst
        } else {
            File::create(&image)?
        };
        loop {
            let n = sub.read(&mut buf).context("reading the updated RomFS")?;
            if n == 0 {
                break;
            }
            dst.write_all(&buf[..n]).context("writing romfs.bin")?;
            check.update(&buf[..n]);
            done += n as u64;
            report("romfs-image", done, size);
            // A wrong block: no use copying the rest (14 GB for Bayonetta 3).
            if let Some(at) = check.first_bad() {
                drop(dst);
                let _ = fs::remove_file(&image);
                let bktr = sub.into_inner();
                let (from_update, phys) = bktr.source(off + at);
                drop(bktr);
                bail!("{}", explain_patch_mismatch(&mut loaded, &program.1, bi, &u, at, from_update, phys));
            }
        }
        if done != size {
            bail!(
                "the updated RomFS ended early ({} of {}): is the update for this version of the game?",
                megabytes(done),
                megabytes(size)
            );
        }
        dst.flush()?;
        drop(dst);
        hashes_match(check, "the updated game's files")?;
        expand_romfs(&out.join("romfs.bin"), &u.1.sections[ui])?;
        let mut img = File::open(out.join("romfs.bin"))?;
        let rom = RomFs::parse(&mut img).context("the updated RomFS")?;
        // --browse (SWRC_BROWSE=1): a browsable copy too (a game runs from
        // the image alone, and the copy is as large again).
        if browse {
            println!("Unpacking RomFS files into romfs\\ so you can browse them...");
            let mut report = reporter();
            let mut done = 0u64;
            let files = rom.extract(&mut img, &out.join("romfs"), |_, path| {
                done += fs::metadata(path).map(|m| m.len()).unwrap_or(0);
                report("romfs-files", done, size);
            })?;
            println!("Unpacked {} RomFS files.", thousands(files));
        }
    } else if let Some(ri) = program.1.sections.iter().position(|s| s.fs_type == 0 && s.hash_type == 3) {
        let (off, size) = program.1.romfs_region(ri)?;
        // The image itself, which `swrc run --romfs` serves to the program.
        {
            let mut sr = program.1.section_reader(&mut loaded.file, ri)?;
            let mut check = program.1.ivfc(ri)?.checker(&mut sr).context("checking the RomFS's hashes")?;
            let mut sub = SubReader::new(sr, off, size)?;
            let mut dst = File::create(out.join("romfs.bin"))?;
            println!("Copying the RomFS image, all of the game's assets ({})...", megabytes(size));
            let mut report = reporter();
            let mut buf = vec![0u8; 8 << 20];
            let mut done = 0u64;
            loop {
                let n = sub.read(&mut buf).context("reading the RomFS")?;
                if n == 0 {
                    break;
                }
                dst.write_all(&buf[..n]).context("writing romfs.bin")?;
                check.update(&buf[..n]);
                done += n as u64;
                report("romfs-image", done, size);
            }
            dst.flush()?;
            hashes_match(check, "the game's files")?;
        }
        expand_romfs(&out.join("romfs.bin"), &program.1.sections[ri])?;
        // Read back from the (checked) image: the section's own bytes may
        // be compressed.
        let mut sub = File::open(out.join("romfs.bin"))?;
        let rom = RomFs::parse(&mut sub)?;
        // --browse (SWRC_BROWSE=1): a browsable copy too (a game runs from
        // the image alone, and the copy is as large again).
        if browse {
            println!("Unpacking RomFS files into romfs\\ so you can browse them...");
            let mut report = reporter();
            let mut done = 0u64;
            let files = rom.extract(&mut sub, &out.join("romfs"), |_, path| {
                done += fs::metadata(path).map(|m| m.len()).unwrap_or(0);
                report("romfs-files", done, size);
            })?;
            println!("Unpacked {} RomFS files.", thousands(files));
        }
    }
    // The game's name and icon (control.nacp, icon_<language>.dat), for
    // Homeport's Add to Steam. The update's are newer when there is one.
    let control = loaded
        .update
        .as_mut()
        .and_then(|(f, n)| n.iter().any(|(_, n)| n.content_type == ContentType::Control).then_some((f, n)))
        .map(|(f, n)| (f, &*n))
        .unwrap_or((&mut loaded.file, &loaded.ncas));
    if let Some((_, n)) = control.1.iter().find(|(_, n)| n.content_type == ContentType::Control)
        && let Err(e) = extract_control(control.0, n, &out.join("control"))
    {
        println!("Note: the game's name and icon could not be read ({e:#}).");
    }
    // DLC: each one's RomFS as dlc/<content id>.bin (served by fsp-srv).
    let dlc_dir = out.join("dlc");
    let _ = fs::remove_dir_all(&dlc_dir);
    for (path, file, ncas) in loaded.dlc.iter_mut() {
        for (_, n) in ncas.iter() {
            fs::create_dir_all(&dlc_dir)?;
            let dst = dlc_dir.join(format!("{:016x}.bin", n.program_id));
            let Some(ri) = n.sections.iter().position(|s| s.fs_type == 0 && s.hash_type == 3) else {
                println!("Note: DLC {:016x} has no RomFS; it is owned but has no data.", n.program_id);
                File::create(&dst)?;
                continue;
            };
            let (off, size) = n.romfs_region(ri)?;
            println!("Copying DLC {:016x} ({}) from {}...", n.program_id, megabytes(size), path.display());
            let mut sr = n.section_reader(file, ri)?;
            let mut check = n.ivfc(ri)?.checker(&mut sr).context("checking the DLC's hashes")?;
            let mut sub = SubReader::new(sr, off, size)?;
            let mut out = File::create(&dst)?;
            let mut buf = vec![0u8; 8 << 20];
            loop {
                let got = sub.read(&mut buf).context("reading DLC")?;
                if got == 0 {
                    break;
                }
                out.write_all(&buf[..got]).context("copying DLC")?;
                check.update(&buf[..got]);
            }
            hashes_match(check, &format!("DLC {:016x}", n.program_id))?;
            drop(out);
            expand_romfs(&dst, &n.sections[ri])?;
        }
    }
    let json = serde_json::to_vec_pretty(&loaded.meta)?;
    fs::write(out.join("meta.json"), json)?;
    Ok(loaded.meta)
}

/// The main module's build ID (NSO header 0x40..0x60, hex) in the code
/// the game runs: the update's, else the base game's.
fn main_build_id(loaded: &mut Loaded) -> Result<String> {
    let update_program = loaded
        .update
        .as_ref()
        .and_then(|(_, ncas)| ncas.iter().find(|(_, n)| n.content_type == ContentType::Program).map(|(_, n)| n.clone()));
    match (update_program, loaded.update.as_mut()) {
        (Some(n), Some((f, _))) => nso_build_id(f, &n),
        _ => base_build_id(loaded),
    }
}

/// The base game's own main module's build ID (whatever update is chosen).
fn base_build_id(loaded: &mut Loaded) -> Result<String> {
    let n = loaded.ncas.iter().find(|(_, n)| n.content_type == ContentType::Program).map(|(_, n)| n.clone()).context("no program")?;
    nso_build_id(&mut loaded.file, &n)
}

fn nso_build_id(file: &mut File, nca: &Nca) -> Result<String> {
    let idx = exefs_index(nca)?;
    let (mut r, p) = pfs0_for_section(file, nca, idx)?;
    let e = p.entries.iter().find(|e| e.name == "main").context("no main module")?;
    let mut h = [0u8; 0x60];
    r.seek(SeekFrom::Start(e.offset))?;
    r.read_exact(&mut h)?;
    if &h[..4] != b"NSO0" {
        bail!("main is not an NSO");
    }
    Ok(hex::encode(&h[0x40..0x60]))
}

/// What the version check looks at: the title, the version Prepare uses
/// and the main module's build ID. A later program of a multi-program
/// title (Kingdom Hearts HD 1.5+2.5 ReMIX's games): the title is checked,
/// its build where program 0 is.
fn version_facts(loaded: &mut Loaded) -> (u64, u32, Option<String>) {
    use swrc_profiles::support;
    let title = u64::from_str_radix(&loaded.meta.title_id, 16).unwrap_or(0);
    let mut build = main_build_id(loaded).ok();
    let title = if title & 0xF != 0 && support::tested(title).is_none() && support::tested(title & !0xF).is_some() {
        build = None;
        title & !0xF
    } else {
        title
    };
    (title, loaded.meta.version, build)
}

/// Prepare's gate: Homeport only prepares the games it supports, at the
/// versions it supports (swrc_profiles::support), checked here before the
/// long steps so no way of preparing gets past it. Developers:
/// SWRC_ALLOW_UNSUPPORTED=1.
fn check_supported(loaded: &mut Loaded) -> Result<()> {
    use swrc_profiles::support;
    u64::from_str_radix(&loaded.meta.title_id, 16).context("reading the title id")?;
    let (title, _, build) = version_facts(loaded);
    let verdict = support::check(title, loaded.meta.version, build.as_deref(), loaded.update_hint.as_deref());
    match verdict {
        Ok(()) => {
            // For Homeport's window: a later step's failure (a damaged
            // dump) is reported with this version.
            println!("{}", support::passed_line(title, loaded.meta.version));
            Ok(())
        }
        Err(r) if support::override_set() => {
            println!("{} is set: preparing anyway ({r})", support::OVERRIDE);
            Ok(())
        }
        Err(r) => {
            // For Homeport's window (its game stats and help): which refusal,
            // and the version found, on a line of fixed words.
            println!("{}", support::refusal_line(&r, title, loaded.meta.version));
            bail!("{r}\n(Homeport only prepares the games and game versions it supports.)")
        }
    }
}

/// The NVN programs in a BNSH shader file: each record holds the control
/// section's offset, the code's offset and the code size (then a 4-byte
/// value), all from the file's start.
fn bnsh_programs(b: &[u8]) -> Vec<swrc_runtime::vk::shader::Program> {
    use swrc_runtime::vk::shader::{CONTROL_SIZE, Program};
    let u64at = |o: usize| b.get(o..o + 8).map(|x| u64::from_le_bytes(x.try_into().unwrap()) as usize);
    let u32at = |o: usize| b.get(o..o + 4).map(|x| u32::from_le_bytes(x.try_into().unwrap()) as usize);
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for p in (0..b.len().saturating_sub(24)).step_by(8) {
        let (Some(ctl), Some(code), Some(size)) = (u64at(p), u64at(p + 8), u32at(p + 16)) else {
            continue;
        };
        if ctl == 0 || code == 0 || size < 0x40 || ctl + CONTROL_SIZE > b.len() || code + size > b.len() || code % 0x10 != 0 {
            continue;
        }
        // The control section names the same code length.
        if u32at(ctl + 0x704) != Some(size) || !seen.insert((ctl, code)) {
            continue;
        }
        if let Ok(prog) = Program::parse(&b[ctl..ctl + CONTROL_SIZE], &b[code..code + size]) {
            // A compute program's first instructions can read as a
            // graphics header (Kirby's effects: 13 compute shaders were
            // taken for vertex ones). For a game with a list of the
            // programs it uses, both readings: the list keeps the right one.
            if prog.stage != swrc_runtime::vk::shader::Stage::Compute
                && BOTH_READINGS.load(std::sync::atomic::Ordering::Relaxed)
                && let Ok(cs) = Program::parse_as(&b[ctl..ctl + CONTROL_SIZE], &b[code..code + size], Some(swrc_runtime::vk::shader::Stage::Compute))
            {
                ALTERNATE.lock().unwrap().insert(cs.key());
                out.push(cs);
            }
            out.push(prog);
        }
    }
    out
}

/// Whether `bnsh_programs` gives each graphics program's compute reading
/// too (see there): for games with a list of the programs they use.
static BOTH_READINGS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The keys of the second readings (see BOTH_READINGS).
static ALTERNATE: std::sync::Mutex<std::collections::BTreeSet<String>> = std::sync::Mutex::new(std::collections::BTreeSet::new());

/// A Yaz0 stream ("Yaz0", the size big-endian, then groups of eight
/// chunks under a flag byte: a literal byte, or a copy of 3 to 273 bytes
/// from up to 4096 back), decompressed. None if it isn't one or is cut short.
fn yaz0(b: &[u8]) -> Option<Vec<u8>> {
    if b.get(0..4) != Some(b"Yaz0") {
        return None;
    }
    let size = u32::from_be_bytes(b.get(4..8)?.try_into().ok()?) as usize;
    let mut out = Vec::with_capacity(size);
    let mut i = 16;
    while out.len() < size {
        let flags = *b.get(i)?;
        i += 1;
        for bit in (0..8).rev() {
            if out.len() >= size {
                break;
            }
            if flags >> bit & 1 != 0 {
                out.push(*b.get(i)?);
                i += 1;
                continue;
            }
            let (b0, b1) = (*b.get(i)? as usize, *b.get(i + 1)? as usize);
            i += 2;
            let back = ((b0 & 0xf) << 8 | b1) + 1;
            let n = if b0 >> 4 == 0 {
                i += 1;
                *b.get(i - 1)? as usize + 0x12
            } else {
                (b0 >> 4) + 2
            };
            let from = out.len().checked_sub(back)?;
            for k in 0..n {
                out.push(out[from + k]);
            }
        }
    }
    Some(out)
}

/// The files in a SARC archive (header: its data's offset at 0xC; then
/// "SFAT" with a node count at +6 and 16-byte nodes whose last two words
/// are each file's start and end within the data). Little-endian only.
fn sarc_files(b: &[u8]) -> Vec<&[u8]> {
    let u32at = |o: usize| b.get(o..o + 4).map(|x| u32::from_le_bytes(x.try_into().unwrap()) as usize);
    let u16at = |o: usize| b.get(o..o + 2).map(|x| u16::from_le_bytes(x.try_into().unwrap()) as usize);
    if b.get(0..4) != Some(b"SARC") || b.get(6..8) != Some(&[0xff, 0xfe]) {
        return Vec::new();
    }
    let (Some(header), Some(data)) = (u16at(4), u32at(0xc)) else {
        return Vec::new();
    };
    if b.get(header..header + 4) != Some(b"SFAT") {
        return Vec::new();
    }
    let count = u16at(header + 6).unwrap_or(0);
    let mut out = Vec::new();
    for n in 0..count {
        let node = header + 12 + n * 16;
        if let (Some(start), Some(end)) = (u32at(node + 8), u32at(node + 12))
            && let Some(f) = b.get(data + start..data + end)
        {
            out.push(f);
        }
    }
    out
}

/// Whether a file that starts with `b` (21 bytes are enough) is of a kind
/// `shader_files` looks in. What a Yaz0 stream holds shows in its first four
/// bytes, which it can only give as they are.
/// ("YB", a little-endian BYML: Tomodachi Life keeps each effect file as
/// binary data in one, Effect/*.esetb.byml.zs.)
fn may_hold_shaders(b: &[u8]) -> bool {
    let kind = if b.get(0..4) == Some(b"Yaz0") { b.get(17..21) } else { b.get(0..4) };
    kind.is_some_and(|k| k.starts_with(b"YB") || [b"SARC", b"BAHS", b"BNSH", b"FSHA", b"VFXB"].iter().any(|m| k == *m))
}

/// The shader files in `b`: itself, or those in the archives it is made of.
/// Breath of the Wild keeps its own in SARCs within SARCs, each of them and
/// each file in them a Yaz0 stream or not (Pack/Bootup_Graphics.pack >
/// agl_resource.Nin_NX_NVN.release.ssarc > agl_technique.sharcb).
fn shader_files(b: &[u8], depth: u32, found: &mut impl FnMut(&[u8])) {
    if !may_hold_shaders(b) {
        return;
    }
    let yaz = b.get(0..4) == Some(b"Yaz0");
    let kind = if yaz { b.get(17..21) } else { b.get(0..4) };
    let plain = if yaz { yaz0(b) } else { None };
    let b = match &plain {
        Some(p) => p,
        None if yaz => return,
        None => b,
    };
    if kind != Some(b"SARC") {
        found(b);
    } else if depth < 4 {
        for inner in sarc_files(b) {
            shader_files(inner, depth + 1, found);
        }
    }
}

/// The programs in a model or effect file of Mario Kart 8 Deluxe: a .bfres
/// or .ptcl with BNSHs in it, or such a file Yaz0 (.szs), or a SARC of them.
fn model_programs(b: &[u8], depth: u32, out: &mut Vec<swrc_runtime::vk::shader::Program>) {
    let plain = if b.get(0..4) == Some(b"Yaz0") { yaz0(b) } else { None };
    let b = plain.as_deref().unwrap_or(b);
    if b.get(0..4) == Some(b"SARC") {
        if depth < 4 {
            for inner in sarc_files(b) {
                model_programs(inner, depth + 1, out);
            }
        }
        return;
    }
    out.extend(embedded_bnsh_programs(b));
    if !no_shab() {
        out.extend(bahs_programs(b));
    }
}

/// The files in a Game Freak pack ("GFLXPACK": Pokémon Sword and Shield's
/// .gfpak): the count at 0x10, the file table's offset at 0x18, and 0x18
/// bytes for each file (u16 level, u16 compression: 0 none, 1 zlib, 2 an
/// LZ4 block, 3 Oodle (not read); u32 size, u32 stored size, u32 padding,
/// u64 offset).
fn gfpak_members(b: &[u8]) -> Vec<Vec<u8>> {
    use std::io::Read;
    let mut out = Vec::new();
    if b.get(0..8) != Some(b"GFLXPACK") {
        return out;
    }
    let u32at = |o: usize| b.get(o..o + 4).map(|x| u32::from_le_bytes(x.try_into().unwrap()) as usize);
    let u64at = |o: usize| b.get(o..o + 8).map(|x| u64::from_le_bytes(x.try_into().unwrap()) as usize);
    let (Some(n), Some(table)) = (u32at(0x10), u64at(0x18)) else {
        return out;
    };
    for i in 0..n.min(1 << 20) {
        let e = table + 0x18 * i;
        let (Some(kind), Some(size), Some(stored), Some(off)) =
            (b.get(e + 2..e + 4).map(|x| u16::from_le_bytes([x[0], x[1]])), u32at(e + 4), u32at(e + 8), u64at(e + 0x10))
        else {
            break;
        };
        let Some(data) = off.checked_add(stored).and_then(|end| b.get(off..end)) else {
            continue;
        };
        let plain = match kind {
            0 => Some(data.to_vec()),
            1 => {
                let mut v = Vec::new();
                flate2::read::ZlibDecoder::new(data).take(1 << 30).read_to_end(&mut v).ok().map(|_| v)
            }
            2 if size <= 1 << 30 => lz4_flex::block::decompress(data, size).ok(),
            _ => None,
        };
        // Only those that may hold shaders.
        if let Some(p) = plain.filter(|p| p.windows(8).any(|w| w == b"BNSH\0\0\0\0")) {
            out.push(p);
        }
    }
    out
}

/// `b` decompressed when it starts as a zstd stream, an LZ4 frame or a zlib
/// stream (up to 1 GB). None for anything else.
fn unpack_by_magic(b: &[u8]) -> Option<Vec<u8>> {
    unpack_up_to(b, 1 << 30)
}

/// The first `limit` bytes of what `unpack_by_magic` gives. A zstd stream
/// gives them block by block: its first 128 KB and a little are enough for
/// the first bytes, and the rest isn't decompressed.
fn unpack_up_to(b: &[u8], limit: u64) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut out = Vec::new();
    match b.get(0..4)? {
        [0x28, 0xb5, 0x2f, 0xfd] => {
            ruzstd::decoding::StreamingDecoder::new(b).ok()?.take(limit).read_to_end(&mut out).ok()?;
        }
        [0x04, 0x22, 0x4d, 0x18] => {
            lz4_flex::frame::FrameDecoder::new(b).take(limit).read_to_end(&mut out).ok()?;
        }
        [0x78, 0x01 | 0x5e | 0x9c | 0xda, ..] => {
            flate2::read::ZlibDecoder::new(b).take(limit).read_to_end(&mut out).ok()?;
        }
        _ => return None,
    }
    Some(out)
}

/// Looks for the kept shader code in `dir` (<key>.bin, SWRC_KEEP_SHADER_CODE)
/// in `b` (the file `path`), as it is and decompressed, and prints where.
fn hunt(dir: &Path, path: &Path, b: &[u8]) {
    use std::io::Read;
    static SNIPPETS: std::sync::OnceLock<HashMap<[u8; 16], Vec<String>>> = std::sync::OnceLock::new();
    let snippets = SNIPPETS.get_or_init(|| {
        let mut m: HashMap<[u8; 16], Vec<String>> = HashMap::new();
        for e in fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Some(key) = name.strip_suffix(".bin") else { continue };
            if let Ok(code) = fs::read(e.path())
                && code.len() >= 0x140
            {
                m.entry(code[0x100..0x110].try_into().unwrap()).or_default().push(key.to_string());
            }
        }
        eprintln!("[hunt] {} programs' code to look for", m.len());
        m
    });
    fn scan(b: &[u8], what: &str, path: &Path, snippets: &HashMap<[u8; 16], Vec<String>>, depth: u32) {
        let mut hits = std::collections::BTreeSet::new();
        for at in (0..b.len().saturating_sub(16)).step_by(4) {
            if let Some(keys) = snippets.get(&b[at..at + 16]) {
                hits.extend(keys.iter().cloned());
            }
        }
        if !hits.is_empty() {
            let first = hits.iter().take(3).cloned().collect::<Vec<_>>().join(" ");
            println!("[hunt] {} ({what}): {} programs, e.g. {first}", path.display(), hits.len());
        }
        if depth < 3 {
            for inner in sarc_files(b) {
                scan(inner, &format!("{what} > sarc"), path, snippets, depth + 1);
            }
        }
    }
    scan(b, "raw", path, snippets, 0);
    let un = |name: &str, out: Option<Vec<u8>>| {
        if let Some(o) = out.filter(|o| !o.is_empty()) {
            scan(&o, name, path, snippets, 0);
        }
    };
    let zstd = |b: &[u8]| -> Option<Vec<u8>> {
        let mut out = Vec::new();
        ruzstd::decoding::StreamingDecoder::new(b).ok()?.take(1 << 31).read_to_end(&mut out).ok()?;
        Some(out)
    };
    match b.get(0..4) {
        Some(b"Yaz0") => un("yaz0", yaz0(b)),
        Some([0x28, 0xb5, 0x2f, 0xfd]) => un("zstd", zstd(b)),
        Some([0x04, 0x22, 0x4d, 0x18]) => {
            let mut out = Vec::new();
            let _ = lz4_flex::frame::FrameDecoder::new(b).read_to_end(&mut out);
            un("lz4", Some(out));
        }
        Some([0x78, 0x01 | 0x5e | 0x9c | 0xda]) => {
            let mut out = Vec::new();
            let _ = flate2::read::ZlibDecoder::new(b).take(1 << 31).read_to_end(&mut out);
            un("zlib", Some(out));
        }
        _ => {}
    }
    un("hal", hal_unpack(b));
}

/// A HAL compressed file (`.cmp`, `.cmpbin`): its size as a 32-bit word,
/// then a zstd stream or an LZ4 frame. None for anything else.
fn hal_unpack(b: &[u8]) -> Option<Vec<u8>> {
    use std::io::Read;
    let size = u32::from_le_bytes(b.get(0..4)?.try_into().ok()?) as usize;
    let body = &b[4..];
    if size == 0 || size > 1 << 30 {
        return None;
    }
    let mut out = Vec::with_capacity(size);
    match body.get(0..4)? {
        [0x28, 0xb5, 0x2f, 0xfd] => {
            let mut d = ruzstd::decoding::StreamingDecoder::new(body).ok()?;
            d.by_ref().take(size as u64 + 1).read_to_end(&mut out).ok()?;
        }
        [0x04, 0x22, 0x4d, 0x18] => {
            lz4_flex::frame::FrameDecoder::new(body).take(size as u64 + 1).read_to_end(&mut out).ok()?;
        }
        _ => return None,
    }
    (out.len() == size).then_some(out)
}

/// The programs of every BNSH in `b` (a shader file of its own, or held in
/// another: a .bfsha shader archive, an effect file). A BNSH's offsets are
/// from its own start, and its size is at +0x1C.
/// NVN programs kept bare, in no shader file: a control section (its magic
/// 0x98761234, 8-byte aligned) with the code right after it, as long as the
/// control section says (Tomodachi Life's executable holds its face paint
/// editor's compute programs so). Both readings of each, as in
/// `bnsh_programs`: the game's list keeps the right one.
fn bare_programs(b: &[u8]) -> Vec<swrc_runtime::vk::shader::Program> {
    use swrc_runtime::vk::shader::{CONTROL_SIZE, Program, Stage};
    let u32at = |o: usize| b.get(o..o + 4).map(|x| u32::from_le_bytes(x.try_into().unwrap()) as usize);
    let mut out = Vec::new();
    for ctl in (0..b.len().saturating_sub(CONTROL_SIZE)).step_by(8) {
        if b[ctl..ctl + 4] != [0x34, 0x12, 0x76, 0x98] {
            continue;
        }
        let code = ctl + CONTROL_SIZE;
        let Some(length) = u32at(ctl + 0x704).filter(|&n| n >= 0x40 && code + n <= b.len()) else {
            continue;
        };
        let (control, code) = (&b[ctl..code], &b[code..code + length]);
        if let Ok(prog) = Program::parse(control, code) {
            if prog.stage != Stage::Compute
                && let Ok(cs) = Program::parse_as(control, code, Some(Stage::Compute))
            {
                out.push(cs);
            }
            out.push(prog);
        }
    }
    out
}

/// The graphics programs of a shader compiler's output kept as it is (The
/// Legend of Zelda: Skyward Sword HD: the 30 files of Shaders/custom, and
/// the 2,096 in Shaders/Shaders.arc.gz, a gzip of an archive that is read
/// here as one block): each stage's control section with its code right
/// after it, at a multiple of 8 bytes. As `bare_programs`, without its
/// second reading of each as a compute program.
fn compiler_output_programs(b: &[u8]) -> Vec<swrc_runtime::vk::shader::Program> {
    use swrc_runtime::vk::shader::{CONTROL_SIZE, Program, Stage};
    let u32at = |o: usize| b.get(o..o + 4).map(|x| u32::from_le_bytes(x.try_into().unwrap()) as usize);
    let mut out = Vec::new();
    for ctl in (0..b.len().saturating_sub(CONTROL_SIZE)).step_by(8) {
        if b[ctl..ctl + 4] != [0x34, 0x12, 0x76, 0x98] {
            continue;
        }
        let code = ctl + CONTROL_SIZE;
        let Some(length) = u32at(ctl + 0x704).filter(|&n| n >= 0x40 && code + n <= b.len()) else {
            continue;
        };
        if let Ok(prog) = Program::parse(&b[ctl..code], &b[code..code + length])
            && prog.stage != Stage::Compute
        {
            out.push(prog);
        }
    }
    out
}

/// The NVN programs a game keeps bare, each with a control section longer
/// than the 0x880 bytes other games' have (its own size is the word at
/// 0x20: the fixed part, then the shader's reflection data), in no shader
/// file we know: Metroid Dread's system/shd/*.bshdat (1,342 in 478 files),
/// Civilization VII's one ShaderAutoGen file (801) and Unicorn Overlord's
/// executable (2,188). Prepare found none of them, so a first play
/// translated every shader it drew with.
/// A control section starts with 0x98761234, at any offset (Civilization
/// VII's file is packed without alignment); its stage is the word at
/// 0x714 (0 vertex, 1 pixel, 2 geometry, 3 and 4 tessellation, 5 compute)
/// and its code's length the word at 0x704. The code lies
/// - after the control section (Dread, Unicorn Overlord): at its end, or
///   a little later (Dread's pixel programs have a record of compiler
///   options between), starting with the code's own magic, 0x12345678; or
/// - right before it (Civilization VII), ending where the control
///   section starts. Its compute programs' code starts with 0x12345679.
/// Which of the two a file does is told from its graphics programs (in a
/// file of the first kind the next program's code follows too, and in one
/// of the second a neighbour's code can end where a section starts): the
/// code is before when it is for most of them. A graphics program counts
/// only when the code's header says the stage the control section does.
/// The game hands NVN the first 0x880 bytes of the control section, so
/// the keys are those of play.
fn long_control_programs(b: &[u8]) -> Vec<swrc_runtime::vk::shader::Program> {
    use swrc_runtime::vk::shader::{CONTROL_SIZE, Program, Stage};
    const CONTROL_MAGIC: [u8; 4] = [0x34, 0x12, 0x76, 0x98];
    const CODE_MAGIC: [u8; 4] = [0x78, 0x56, 0x34, 0x12];
    const COMPUTE_MAGIC: [u8; 4] = [0x79, 0x56, 0x34, 0x12];
    /// How far behind a control section's end its code may start.
    const GAP: usize = 0x1000;
    let u32at = |o: usize| b.get(o..o + 4).map(|x| u32::from_le_bytes(x.try_into().unwrap()) as usize);
    let find = |from: usize, to: usize, what: &[u8; 4]| -> Option<usize> {
        let to = to.min(b.len());
        (from < to).then(|| b[from..to].windows(4).position(|w| w == what).map(|i| from + i)).flatten()
    };
    // Each control section: where it is, its end, its code's length, its stage.
    let mut sections = Vec::new();
    let mut at = 0;
    while let Some(ctl) = find(at, b.len(), &CONTROL_MAGIC) {
        at = ctl + 4;
        if ctl + CONTROL_SIZE > b.len() {
            break;
        }
        let (Some(own), Some(length), Some(number)) = (u32at(ctl + 0x20), u32at(ctl + 0x704), u32at(ctl + 0x714)) else {
            continue;
        };
        let stage = match number {
            0 => Stage::Vertex,
            1 => Stage::Fragment,
            2 => Stage::Geometry,
            3 => Stage::TessControl,
            4 => Stage::TessEval,
            5 => Stage::Compute,
            _ => continue,
        };
        if own < CONTROL_SIZE || own > 16 << 20 || length < 0x40 || length > 16 << 20 {
            continue;
        }
        sections.push((ctl, ctl + own, length, stage));
    }
    let read = |&(ctl, _, length, stage): &(usize, usize, usize, Stage), code: usize| -> Option<Program> {
        let control = &b[ctl..ctl + CONTROL_SIZE];
        let code = b.get(code..code.checked_add(length)?)?;
        if stage == Stage::Compute {
            return (code[..4] == COMPUTE_MAGIC).then(|| Program::parse_as(control, code, Some(Stage::Compute)).ok()).flatten();
        }
        if code[..4] != CODE_MAGIC {
            return None;
        }
        Program::parse(control, code).ok().filter(|p| p.stage == stage)
    };
    let before = |s: &(usize, usize, usize, Stage)| s.0.checked_sub(s.2).and_then(|code| read(s, code));
    let graphics = sections.iter().filter(|s| s.3 != Stage::Compute).count();
    let code_first = sections.iter().filter(|s| s.3 != Stage::Compute && before(s).is_some()).count() * 2 > graphics;
    let mut out = Vec::new();
    for (i, s) in sections.iter().enumerate() {
        let found = if code_first {
            before(s)
        } else if s.3 == Stage::Compute {
            None
        } else {
            // (Not past the next control section's start.)
            let next = sections.get(i + 1).map_or(b.len(), |n| n.0);
            find(s.1, (s.1 + GAP + 4).min(next), &CODE_MAGIC).and_then(|code| read(s, code))
        };
        out.extend(found);
    }
    out
}

/// What gzip packed (up to 512 MB).
fn gunzip(b: &[u8]) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut out = Vec::new();
    flate2::read::GzDecoder::new(b).take(512 << 20).read_to_end(&mut out).ok()?;
    Some(out)
}

fn embedded_bnsh_programs(b: &[u8]) -> Vec<swrc_runtime::vk::shader::Program> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(i) = b[at..].windows(8).position(|w| w == b"BNSH\0\0\0\0") {
        let start = at + i;
        let size = b.get(start + 0x1c..start + 0x20).map(|x| u32::from_le_bytes(x.try_into().unwrap()) as usize);
        let end = size.map(|n| start + n).filter(|&e| e > start + 0x20 && e <= b.len()).unwrap_or(b.len());
        out.extend(bnsh_programs(&b[start..end]));
        at = start + 8;
    }
    out
}

/// The NVN programs in a SHAB shader archive ("BAHS", version 9 or 11: Super Mario
/// Odyssey's al*Shader.szs, Breath of the Wild's .sharcb). The file is a region of records and control
/// sections (its size is the word at 0x1C), then the code. Each stage of
/// each program variation has a record:
///   +0x00 the record's size, +0x04 the stage (0 vertex, 1 fragment,
///   2 geometry, 3 compute), +0x08 0, +0x0C the size less 0x10,
///   +0x10 the code's offset in the code region, +0x14 0, +0x18 0x7D1
///   (0x7D0 in Breath of the Wild's, of an older SDK; 0x880 or 0x88C in
///   version 11, Tomodachi Life's .sharcb, otherwise the same; 0x848 in
///   Animal Crossing's and BotW's agl_*.sharcb, Park_Proc and
///   gsys_resource: 62 and 81 of the shaders a cold run drew with, missed
///   until 0.4.4; SHAB_848),
///   +0x1C where the control section is, from +0x10 (0x60 when it follows
///   the record; negative when the variation shares an earlier one).
/// The code's length is in the control section (0x704), as in a BNSH.
/// Worked out from the files and the shaders a run asked for (their code
/// and control sections kept by SWRC_KEEP_SHADER_CODE).
/// Whether bahs_programs reads records saying 0x848: for games with a list
/// and BotW. Odyssey's files have 7,000 more programs with them that its
/// play didn't use (17,131 of the 18,336 it did are found either way).
static SHAB_848: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn bahs_programs(b: &[u8]) -> Vec<swrc_runtime::vk::shader::Program> {
    use swrc_runtime::vk::shader::{CONTROL_SIZE, Program, Stage};
    let u32at = |o: usize| b.get(o..o + 4).map(|x| u32::from_le_bytes(x.try_into().unwrap()) as usize);
    let mut out = Vec::new();
    if b.get(0..4) != Some(b"BAHS") || !matches!(u32at(4), Some(9 | 11)) {
        return out;
    }
    let Some(base) = u32at(0x1c).filter(|&n| n <= b.len()) else {
        return out;
    };
    let mut seen = std::collections::HashSet::new();
    for r in (0..base.saturating_sub(0x20)).step_by(4) {
        if !(matches!(u32at(r + 0x18), Some(0x7d0 | 0x7d1 | 0x880 | 0x88c)) || (u32at(r + 0x18) == Some(0x848) && SHAB_848.load(std::sync::atomic::Ordering::Relaxed))) || u32at(r + 8) != Some(0) || u32at(r + 0x14) != Some(0) {
            continue;
        }
        let (Some(size), Some(stage), Some(less), Some(code), Some(rel)) = (u32at(r), u32at(r + 4), u32at(r + 0xc), u32at(r + 0x10), u32at(r + 0x1c)) else {
            continue;
        };
        if stage > 3 || size < 0x10 || less != size - 0x10 || code % 0x100 != 0 {
            continue;
        }
        let ctl = r as i64 + 0x10 + rel as u32 as i32 as i64;
        if ctl < 0 || ctl as usize >= base {
            continue;
        }
        let ctl = ctl as usize;
        if b.get(ctl..ctl + 4) != Some(&[0x34, 0x12, 0x76, 0x98]) {
            continue;
        }
        let Some(length) = u32at(ctl + 0x704) else {
            continue;
        };
        let start = base + code;
        if length < 0x40 || start + length > b.len() || !seen.insert((ctl, code)) {
            continue;
        }
        // A control section near the region's end is read short of
        // CONTROL_SIZE: the rest is zero (the key leaves it out anyway).
        let mut control = b[ctl..(ctl + CONTROL_SIZE).min(base)].to_vec();
        control.resize(CONTROL_SIZE, 0);
        let known = (stage == 3).then_some(Stage::Compute);
        if let Ok(prog) = Program::parse_as(&control, &b[start..start + length], known) {
            out.push(prog);
        }
    }
    out
}

/// sead's primitive drawer shaders (SystemData/primitive_drawer_nvn_shader.bin,
/// 3D World's Bowser's Fury draws with them): four words, where the vertex
/// and fragment programs' control sections are and where their code is.
const PRIMITIVE_DRAWER: &str = "primitive_drawer_nvn_shader.bin";

fn primitive_drawer_programs(b: &[u8]) -> Vec<swrc_runtime::vk::shader::Program> {
    use swrc_runtime::vk::shader::{CONTROL_SIZE, Program};
    let u32at = |o: usize| b.get(o..o + 4).map(|x| u32::from_le_bytes(x.try_into().unwrap()) as usize);
    let mut out = Vec::new();
    for (c, k) in [(0, 8), (4, 12)] {
        let (Some(ctl), Some(code)) = (u32at(c), u32at(k)) else {
            continue;
        };
        let (Some(control), Some(length)) = (b.get(ctl..ctl + CONTROL_SIZE), u32at(ctl + 0x704)) else {
            continue;
        };
        if control[0..4] != [0x34, 0x12, 0x76, 0x98] {
            continue;
        }
        if let Some(code) = b.get(code..code + length)
            && let Ok(p) = Program::parse_as(control, code, None)
        {
            out.push(p);
        }
    }
    out
}

fn no_shab() -> bool {
    std::env::var("SWRC_NO_SHAB").is_ok_and(|v| v == "1")
}

/// Whether a file of Super Mario Bros. Wonder's RomFS is one of the zstd
/// streams its shaders are in: the game's shader archives (Shader/: a
/// .bfsha and a SARC), the engine's (Lib/agl, Lib/gsys: SARCs of .sharcb),
/// its effects (Effect/*.esetb.byml.zs) and its layouts (Layout/*.blarc.zs,
/// each with its own). The other 18,000 files (sound, models, stages) hold
/// none of the programs two plays drew with, and aren't read.
fn wonder_shader_stream(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("zs"))
        && path.components().any(|c| ["Shader", "Lib", "Effect", "Layout"].iter().any(|d| c.as_os_str() == *d))
}

/// `swrc shaders`: every program in the RomFS's .bnsh* files, and in the
/// shader files inside its archives (.szs, Yaz0 over SARC: Super Mario
/// Odyssey keeps all of its shaders that way; Breath of the Wild's packs,
/// effects and layouts), and for the latter game in its
/// executable, translated into the shader
/// cache (skipping those already there).
fn shaders(s: &Shaders) -> Result<()> {
    unsafe { std::env::set_var("SWRC_SYNC_SHADERS", "1") };
    // Named from the start, before there is a count: reading the RomFS's
    // list of files took 7 s on a Steam Deck (Mario Tennis Aces, SD card).
    reporter()("shader archives", 0, 0);
    /// A file to look in: its path, and where it is in the RomFS image
    /// (None: a file of its own on disk).
    type Item = (PathBuf, Option<(u64, u64)>);
    /// `zstd`: .zs files are read for what they hold (beside a dictionary
    /// pack: Tears of the Kingdom); otherwise a .zs is kind 0, as before.
    fn kind(p: &Path, zstd: bool) -> u8 {
        let outer = p.extension().map(|x| x.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        let zstd = zstd && outer == "zs";
        let ext = if zstd {
            p.file_stem()
                .and_then(|stem| Path::new(stem).extension())
                .map(|x| x.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default()
        } else {
            outer
        };
        if p.file_name().is_some_and(|n| n == PRIMITIVE_DRAWER) {
            3
        } else if ext.starts_with("bnsh") {
            1
        } else if ext == "szs" {
            2
        } else if matches!(ext.as_str(), "pack" | "sbeventpack" | "sesetlist" | "ssarc" | "sblarc" | "sbfarc" | "sbfsha")
            || zstd && matches!(ext.as_str(), "bfsha" | "sarc")
        {
            3
        } else if ext == "bfsha" {
            5
        } else if matches!(ext.as_str(), "cmp" | "cmpbin") {
            4
        } else if ext == "gfpak" {
            6
        } else if ext == "cpk" {
            7
        } else if ext == "arh" {
            8
        } else {
            0
        }
    }
    fn walk(dir: &Path, found: &mut Vec<Item>) {
        for e in fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, found);
            } else {
                found.push((p, None));
            }
        }
    }
    // Super Mario Odyssey's and Breath of the Wild's keys leave out what
    // follows a control section (as the runtime does for them: quirks.rs); the title is in meta.json
    // beside the RomFS.
    let meta = s.romfs.parent().map(|d| d.join("meta.json")).and_then(|f| fs::read(f).ok());
    let title = meta
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| u64::from_str_radix(v["title_id"].as_str()?, 16).ok());
    // So do other games' settings (quirks::set_shader_keys).
    if let Some(t) = title {
        swrc_runtime::quirks::set_shader_keys(t);
    }
    // The parts this step will do, for the one bar Homeport shows (about,
    // until the counts are known: shader_plan).
    let prebuilds = title.is_some_and(prebuild_wanted);
    let computes = prebuilds && title.is_some_and(|t| PREBUILD_COMPUTE_TITLES.contains(&t));
    let romfs_gb = fs::metadata(&s.romfs).map_or(1.0, |m| m.len() as f64 / 1e9);
    plan(&shader_plan(romfs_gb, None, prebuilds, computes, None));
    // SWRC_ALIKE_OF=<folder of programs kept in play (SWRC_KEEP_SHADER_CODE:
    // <key>.bin, .ctl, .c1)>: prints "<key>\t<alike key>" for each (for a
    // game's list), and stops.
    if let Some(dir) = std::env::var_os("SWRC_ALIKE_OF").map(PathBuf::from) {
        use swrc_runtime::vk::shader::{Program, Stage};
        for e in fs::read_dir(&dir)?.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let Some(key) = name.strip_suffix(".bin").filter(|k| !k.contains("_v")) else {
                continue;
            };
            let (Some(stage), Ok(code), Ok(control), Ok(c1)) =
                (Stage::from_key(key), fs::read(e.path()), fs::read(dir.join(format!("{key}.ctl"))), fs::read(dir.join(format!("{key}.c1"))))
            else {
                continue;
            };
            let p = Program { stage, control, code, c1: c1.into(), untrimmed: None };
            // (A check that the parts are the program's.)
            let mark = if p.key() == key { "" } else { "\tkey differs" };
            println!("{key}\t{}{mark}", p.alike_key());
        }
        return Ok(());
    }
    // The image (romfs.bin, what Prepare leaves) is read in place; an
    // unpacked folder (extract --browse) file by file.
    let mut image = None;
    let mut all = Vec::new();
    if s.romfs.is_file() {
        let mut f = File::open(&s.romfs).with_context(|| format!("opening {}", s.romfs.display()))?;
        let rom = RomFs::parse(&mut f).with_context(|| format!("reading {}", s.romfs.display()))?;
        all = rom.files(&mut f)?.into_iter().map(|(p, at, size)| (p, Some((at, size)))).collect();
        image = Some(f);
    } else {
        walk(&s.romfs, &mut all);
    }
    let mut read_raw = |item: &Item| -> Result<Vec<u8>> {
        match (item.1, image.as_mut()) {
            (Some((at, size)), Some(f)) => {
                let mut b = Vec::with_capacity(size as usize);
                f.seek(SeekFrom::Start(at))?;
                f.take(size).read_to_end(&mut b)?;
                if b.len() as u64 != size {
                    bail!("{} is cut short in {}", item.0.display(), s.romfs.display());
                }
                Ok(b)
            }
            _ => Ok(fs::read(&item.0)?),
        }
    };
    // (Tears of the Kingdom only: other games with such a pack keep what
    // they found before.)
    let dictionary_pack = all
        .iter()
        .find(|item| title == Some(swrc_runtime::quirks::TEARS_OF_THE_KINGDOM) && item.0 == Path::new("Pack/ZsDic.pack.zs"))
        .cloned();
    let mut zstd = swrc_formats::zstd::Decoder::new();
    if let Some(pack) = &dictionary_pack {
        let sarc = zstd.decode(&read_raw(pack)?)?;
        for dictionary in sarc_files(&sarc) {
            zstd.add_dictionary(dictionary)?;
        }
    }
    let has_dictionaries = dictionary_pack.is_some();
    let mut read = |item: &Item| -> Result<Vec<u8>> {
        let data = read_raw(item)?;
        // (Without a dictionary pack, .zs files are read as they are:
        // Echoes of Wisdom's are unpacked by what they start with.)
        if has_dictionaries && item.0.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("zs")) {
            // One that doesn't decompress is skipped, not the whole step.
            Ok(zstd.decode(&data).unwrap_or_default())
        } else {
            Ok(data)
        }
    };
    // SWRC_SHADER_HUNT=<folder of kept shader code, <key>.bin>: says which
    // of the game's files hold that code (raw or decompressed), and stops.
    if let Some(dir) = std::env::var_os("SWRC_SHADER_HUNT") {
        let mut n = 0;
        // The files inside CRI CPK archives too, one by one, decompressed.
        for item in all.iter().filter(|i| kind(&i.0, has_dictionaries) == 6) {
            let (Ok(mut file), base) = (File::open(item.1.map_or(item.0.as_path(), |_| s.romfs.as_path())), item.1.map_or(0, |(at, _)| at)) else {
                continue;
            };
            let mut range = |at: u64, len: usize| -> Option<Vec<u8>> {
                let mut b = vec![0u8; len];
                file.seek(SeekFrom::Start(base + at)).ok()?;
                file.read_exact(&mut b).ok()?;
                Some(b)
            };
            for e in cri::entries(&mut range).unwrap_or_default() {
                if e.size < 256 << 20
                    && let Some(b) = range(e.offset, e.size as usize)
                {
                    hunt(&PathBuf::from(&dir), &item.0.join(&e.path), &cri::unpack(b));
                }
            }
        }
        for item in &all {
            n += 1;
            if n % 500 == 0 {
                eprintln!("[hunt] {n} of {} files", all.len());
            }
            // (One archive of many GB, Smash's data.arc: not read whole.)
            if item.1.is_none_or(|(_, size)| size < 1 << 30)
                && let Ok(b) = read(item)
            {
                hunt(&PathBuf::from(&dir), &item.0, &b);
            }
        }
        return Ok(());
    }
    // SWRC_SHADER_LIST=<file>: a list of program keys to use instead of
    // the game's own (for making one).
    let list_text = match std::env::var_os("SWRC_SHADER_LIST") {
        Some(f) => fs::read_to_string(f).unwrap_or_default(),
        None => title.map(known_shaders_text).unwrap_or_default(),
    };
    // A list's lines: a key, or "<key>\t<alike key>" for a program the
    // game changes a little once loaded (Program::alike_key).
    let known: std::collections::HashSet<String> = list_text.split_whitespace().map(str::to_string).collect();
    let aliases: Vec<(String, String)> =
        list_text.lines().filter_map(|l| l.split_once('\t')).map(|(k, a)| (k.to_string(), a.trim().to_string())).collect();
    let hal = !known.is_empty();
    BOTH_READINGS.store(hal, std::sync::atomic::Ordering::Relaxed);
    SHAB_848.store(hal || title == Some(swrc_runtime::quirks::MARIO_WONDER) || title == Some(swrc_runtime::quirks::BREATH_OF_THE_WILD), std::sync::atomic::Ordering::Relaxed);
    let (mut files, mut archives, mut nested, mut packed, mut sniffed) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    // Programs in SARCs within an archive's SARCs (see the archives below).
    let mut deep: Vec<swrc_runtime::vk::shader::Program> = Vec::new();
    let mut gfpaks = Vec::new();
    // Mario Kart 8 Deluxe keeps its shaders in plain .sarc files
    // (Common/Gfx/TurboAppPackage.Nin_NX_NVN.release.sarc and the agl and
    // gsys resources): Prepare found 10 programs of the thousands a first
    // play translated. SWRC_SHADER_SARC=1 reads them for another game.
    // Its models and effects carry their own: a BNSH in each .bfres (on
    // its own, or Yaz0 in a .szs with no SARC: course_model.szs) and in
    // each effect file (.ptcl). Read for its list (models below).
    let mk8 = title == Some(swrc_runtime::quirks::MARIO_KART_8_DELUXE);
    let sarcs = mk8 || swrc_runtime::envs::flag("SWRC_SHADER_SARC");
    let mut models = Vec::new();
    // Tokyo Mirage Sessions' CRI CPK archives.
    let mut cpks = Vec::new();
    // Mario Tennis Aces' NARC archives (models and effects; textures, .ntex,
    // left out), read for its list (narc.rs).
    let tennis = title == Some(swrc_runtime::quirks::TENNIS_ACES);
    let mut narcs = Vec::new();
    // Skyward Sword HD keeps its shader compiler's output as it is, in a
    // folder of its own (files with no extension, and a gzip of an archive
    // of them): Prepare found none, so a first play translated every
    // shader it drew with (225 from the start to Skyloft).
    let sshd = title == Some(swrc_runtime::quirks::SKYWARD_SWORD_HD);
    let mut compiled = Vec::new();
    // Super Mario Bros. Wonder keeps every shader in zstd streams (.zs),
    // which only games with a list were read for: Prepare found none, so a
    // first play translated each one it drew with (649 from the title to
    // the end of a first course). See `wonder_shader_stream`; its
    // executable holds the rest (15 of a first play's 435 programs).
    let wonder = title == Some(swrc_runtime::quirks::MARIO_WONDER);
    let mut streams = Vec::new();
    // Xenoblade Chronicles 3's archive: each index (.arh) with its data
    // file (.ard) beside it.
    let mut xeno_archives = Vec::new();
    for item in all.iter().filter(|i| kind(&i.0, has_dictionaries) == 8) {
        if let Some(data) = all.iter().find(|d| d.0 == item.0.with_extension("ard")) {
            xeno_archives.push((item.clone(), data.clone()));
        }
    }
    // Metroid Dread, Civilization VII and Unicorn Overlord keep their
    // programs bare, with long control sections (`long_control_programs`):
    // Dread in system/shd/*.bshdat, Civilization VII in its ShaderAutoGen
    // .bs file, Unicorn Overlord in its executable (below).
    let long_controls = match title {
        Some(swrc_runtime::quirks::METROID_DREAD) => Some("bshdat"),
        Some(swrc_runtime::quirks::CIVILIZATION_7) => Some("bs"),
        Some(swrc_runtime::quirks::UNICORN_OVERLORD) => Some("elf"),
        _ => None,
    };
    let mut bare = Vec::new();
    for item in all {
        // .zs files are looked in only beside a dictionary pack (Tears of
        // the Kingdom) or in a game with a list (sniffed below): other
        // games keep what they found before.
        if dictionary_pack.as_ref() == Some(&item)
            || (dictionary_pack.is_none() && !hal && item.0.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("zs")))
        {
            continue;
        }
        let ext = item.0.extension().map(|x| x.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        if long_controls == Some(ext.as_str()) && item.1.is_none_or(|(_, size)| size <= 512 << 20) {
            bare.push(item);
            continue;
        }
        if wonder && wonder_shader_stream(&item.0) && item.1.is_none_or(|(_, size)| size <= 512 << 20) {
            streams.push(item);
            continue;
        }
        let sarc = sarcs && ext == "sarc";
        if sshd {
            if item.0.components().any(|c| c.as_os_str() == "Shaders") && item.1.is_none_or(|(_, size)| size <= 64 << 20) {
                compiled.push(item);
            }
            continue;
        }
        if mk8 && matches!(ext.as_str(), "bfres" | "ptcl" | "szs") {
            if hal && item.1.is_none_or(|(_, size)| size <= 512 << 20) {
                models.push(item);
            }
            continue;
        }
        if tennis && hal && matches!(ext.as_str(), "narc" | "nptl") {
            narcs.push(item);
            continue;
        }
        match kind(&item.0, has_dictionaries) {
            0 if sarc => nested.push(item),
            1 => files.push(item),
            7 => cpks.push(item),
            2 => archives.push(item),
            3 => nested.push(item),
            // Plain shader archives and HAL's compressed files: only for a
            // game with a list of the programs it uses (they hold many more).
            5 if hal => sniffed.push(item),
            4 if hal => packed.push(item),
            6 if hal => gfpaks.push(item),
            // Every other file of such a game, up to 512 MB, by what it
            // starts with (a SARC, an effect file, a shader archive, or
            // one of those compressed: Echoes of Wisdom's .arc, .ptcl and
            // .bfsha, zstd's .zs).
            0 if hal && item.1.is_none_or(|(_, size)| size <= 512 << 20) => sniffed.push(item),
            _ => {}
        }
    }
    // This game's executable has two shader files that no archive has.
    // So have Breath of the Wild's and Kirby's (the list games: `hal`), and
    // Tokyo Mirage Sessions' (most of what it draws with: 23 of the first 35
    // programs a run used are in its main.elf, the rest in its CPKs).
    if (title == Some(swrc_runtime::quirks::BREATH_OF_THE_WILD) || title == Some(swrc_runtime::quirks::TOKYO_MIRAGE) || wonder || hal)
        && let Some(main) = s.romfs.parent().map(|d| d.join("exefs").join("main.elf")).filter(|f| f.is_file())
    {
        nested.push((main, None));
    }
    if long_controls == Some("elf")
        && let Some(main) = s.romfs.parent().map(|d| d.join("exefs").join("main.elf")).filter(|f| f.is_file())
    {
        bare.push((main, None));
    }
    let mut programs = Vec::new();
    let mut keys = std::collections::HashSet::new();
    // (Progress from the first file: a Steam Deck spent 45 s reading 3D
    // World's shader files with the bar at "Starting…".) One count for all
    // of the files below, by their size: counted per kind of file, the bar
    // went from 0 to 100% several times.
    let mut report = reporter();
    let size_of = |i: &Item| i.1.map_or_else(|| fs::metadata(&i.0).map_or(0, |m| m.len()), |(_, size)| size);
    let scan_total: u64 = [&files, &archives, &nested, &bare, &compiled, &cpks, &streams, &models, &gfpaks, &narcs, &sniffed, &packed]
        .iter()
        .flat_map(|l| l.iter())
        .map(size_of)
        .sum::<u64>()
        .max(1);
    let scanned = std::cell::Cell::new(0u64);
    // The bytes before `i`, and `i` counted.
    let scan = |i: &Item| {
        let at = scanned.get();
        scanned.set(at + size_of(i));
        at.min(scan_total)
    };
    for f in files.iter() {
        report("shader archives", scan(f), scan_total);
        for p in bnsh_programs(&read(f)?) {
            if keys.insert(p.key()) {
                programs.push(p);
            }
        }
    }
    for f in archives.iter() {
        report("shader archives", scan(f), scan_total);
        let Some(sarc) = yaz0(&read(f)?) else {
            continue;
        };
        let before = programs.len();
        let mut add = |b: &[u8]| {
            // SWRC_NO_SHAB=1: BNSH files only (as before SHAB was read).
            let shab = if no_shab() { Vec::new() } else { bahs_programs(b) };
            for p in embedded_bnsh_programs(b).into_iter().chain(shab) {
                if keys.insert(p.key()) {
                    programs.push(p);
                }
            }
        };
        for inner in sarc_files(&sarc) {
            add(inner);
            // A SARC in it, for a game with a list (3D World's
            // SystemData/AglResource.szs > agl_resource...release.sarc >
            // agl_*.sharcb: 33 of the shaders a cold run drew with).
            // Only those on the list are kept (deep below).
            if inner.get(0..4) == Some(b"SARC") && SHAB_848.load(std::sync::atomic::Ordering::Relaxed) {
                for deeper in sarc_files(inner) {
                    shader_files(deeper, 2, &mut |b: &[u8]| {
                        for p in bahs_programs(b).into_iter().chain(embedded_bnsh_programs(b)) {
                            deep.push(p);
                        }
                    });
                }
            }
        }
        if programs.len() > before {
            files.push(f.clone());
        }
    }
    for f in nested.iter() {
        report("shader archives", scan(f), scan_total);
        let b = read(f)?;
        let before = programs.len();
        let mut add = |b: &[u8]| {
            let shab = if no_shab() { Vec::new() } else { bahs_programs(b) };
            for p in embedded_bnsh_programs(b).into_iter().chain(shab) {
                if keys.insert(p.key()) {
                    programs.push(p);
                }
            }
        };
        if f.0.file_name().is_some_and(|n| n == PRIMITIVE_DRAWER) {
            for p in primitive_drawer_programs(&b) {
                if keys.insert(p.key()) {
                    programs.push(p);
                }
            }
        } else if f.0.extension().is_some_and(|e| e == "elf") {
            add(&b);
            // Tomodachi Life's face paint editor: 28 of its 38 compute programs
            // are kept bare in its executable (a control section, the code
            // after it; the other 10 have their code elsewhere).
            // Only those on its list: the rest of what reads as programs
            // there (90 more) was never drawn with, and 47 of them failed.
            if title == Some(swrc_runtime::quirks::TOMODACHI_LIFE) {
                for p in bare_programs(&b) {
                    // (SWRC_KEY_MAP_UNFOLDED: also those listed by their
                    // key before, to map it.)
                    let listed = known.contains(&p.key())
                        || std::env::var_os("SWRC_KEY_MAP_UNFOLDED").is_some() && {
                            let was = swrc_runtime::vk::shader::unfolded_compute();
                            swrc_runtime::vk::shader::set_unfolded_compute(false);
                            let k = p.key();
                            swrc_runtime::vk::shader::set_unfolded_compute(was);
                            known.contains(&k)
                        };
                    if listed && keys.insert(p.key()) {
                        programs.push(p);
                    }
                }
            }
        } else {
            shader_files(&b, 0, &mut add);
        }
        if programs.len() > before {
            files.push(f.clone());
        }
    }
    for f in bare.iter() {
        report("shader archives", scan(f), scan_total);
        let before = programs.len();
        for p in long_control_programs(&read(f)?) {
            if keys.insert(p.key()) {
                programs.push(p);
            }
        }
        if programs.len() > before {
            files.push(f.clone());
        }
    }
    for f in compiled.iter() {
        report("shader archives", scan(f), scan_total);
        let b = read(f)?;
        let plain = if b.starts_with(&[0x1f, 0x8b]) { gunzip(&b) } else { None };
        let before = programs.len();
        for p in compiler_output_programs(plain.as_deref().unwrap_or(&b)) {
            if keys.insert(p.key()) {
                programs.push(p);
            }
        }
        if programs.len() > before {
            files.push(f.clone());
        }
    }
    // CRI's CPK archives (Tokyo Mirage Sessions #FE Encore: all of its
    // RomFS): the shader files inside (.pso/.vso BNSHs, .pspk/.vspk/.cspk
    // packs of them), models (.apak) and effects (.ptcl), which carry their
    // own, CRILAYLA-compressed or not. With models and effects, 118 of the
    // 124 programs a first play used were prepared (74 without): 12,676
    // programs, translated in about 2 minutes on a PC (579 MB). SWRC_CPK_ALL=1 reads
    // every file in them (working out where a game's shaders are).
    for f in cpks.iter() {
        report("shader archives", scan(f), scan_total);
        let (mut file, base) = match f.1 {
            Some((at, _)) => (File::open(&s.romfs)?, at),
            None => (File::open(&f.0)?, 0),
        };
        let limit = f.1.map_or(u64::MAX, |(_, size)| size);
        let mut range = |at: u64, len: usize| -> Option<Vec<u8>> {
            if at.checked_add(len as u64)? > limit {
                return None;
            }
            let mut b = vec![0u8; len];
            file.seek(SeekFrom::Start(base + at)).ok()?;
            file.read_exact(&mut b).ok()?;
            Some(b)
        };
        let Some(list) = cri::entries(&mut range) else {
            continue;
        };
        let every = std::env::var_os("SWRC_CPK_ALL").is_some_and(|v| v != "0");
        // SWRC_CPK_EXTS=ptcl,apak: these extensions instead (measuring).
        let exts: Option<Vec<String>> = std::env::var("SWRC_CPK_EXTS").ok().map(|v| v.split(',').map(|x| x.trim().to_ascii_lowercase()).collect());
        let before = programs.len();
        for e in list {
            let ext = e.path.rsplit_once('.').map(|(_, x)| x.to_ascii_lowercase()).unwrap_or_default();
            if let Some(x) = &exts {
                if !x.contains(&ext) {
                    continue;
                }
            } else if !every && !matches!(ext.as_str(), "pso" | "vso" | "gso" | "cso" | "hso" | "dso" | "pspk" | "vspk" | "cspk" | "gspk" | "hspk" | "dspk" | "apak" | "ptcl") {
                continue;
            }
            if e.size > 256 << 20 {
                continue;
            }
            let Some(b) = range(e.offset, e.size as usize) else { continue };
            for p in embedded_bnsh_programs(&cri::unpack(b)) {
                if keys.insert(p.key()) {
                    programs.push(p);
                }
            }
        }
        if programs.len() > before {
            files.push(f.clone());
        }
    }
    for f in streams.iter() {
        report("shader archives", scan(f), scan_total);
        let b = read(f)?;
        let Some(plain) = unpack_by_magic(&b) else { continue };
        let before = programs.len();
        shader_files(&plain, 0, &mut |b: &[u8]| {
            let shab = if no_shab() { Vec::new() } else { bahs_programs(b) };
            for p in embedded_bnsh_programs(b).into_iter().chain(shab) {
                if keys.insert(p.key()) {
                    programs.push(p);
                }
            }
        });
        if programs.len() > before {
            files.push(f.clone());
        }
    }
    // Monolith Soft's archives (Xenoblade Chronicles 3: bf3.ard, 9.7 GB,
    // 76,445 files, and one in each DLC's RomFS, dlc/<id>.bin beside the
    // game's): the programs in their shader files, models, effects, map
    // parts and the first stream of each model's stream file, and those
    // loose in the executable. 29,000 programs with all four DLC, 94% of
    // what a first play to the battle tutorial drew with (1,572 of 1,677).
    // SWRC_NO_XENO_SHADERS=1 leaves them out.
    if !xeno_archives.is_empty() && !swrc_runtime::envs::flag("SWRC_NO_XENO_SHADERS") {
        // Each archive: the file its index and data are in (the RomFS image
        // or the files themselves), where they are in it, and its item.
        type Source = (PathBuf, (u64, u64), (u64, u64), Item);
        let mut sources: Vec<Source> = Vec::new();
        let whole = |p: &Path| (0, fs::metadata(p).map(|m| m.len()).unwrap_or(0));
        for (index, data) in &xeno_archives {
            match (index.1, data.1) {
                (Some(i), Some(d)) => sources.push((s.romfs.clone(), i, d, index.clone())),
                // (An unpacked folder: two files.)
                _ => {
                    sources.push((index.0.clone(), whole(&index.0), (0, 0), index.clone()));
                    sources.push((data.0.clone(), (0, 0), whole(&data.0), index.clone()));
                }
            }
        }
        for image in s.romfs.parent().map(|d| d.join("dlc")).and_then(|d| fs::read_dir(d).ok()).into_iter().flatten().flatten() {
            let path = image.path();
            let Ok(mut f) = File::open(&path) else { continue };
            let Ok(list) = RomFs::parse(&mut f).and_then(|rom| rom.files(&mut f)) else {
                continue;
            };
            for (name, at, size) in list.iter().filter(|(n, _, _)| n.extension().is_some_and(|e| e == "arh")) {
                if let Some((_, data_at, data_size)) = list.iter().find(|(n, _, _)| *n == name.with_extension("ard")) {
                    sources.push((path.clone(), (*at, *size), (*data_at, *data_size), (path.clone(), None)));
                }
            }
        }
        let mut index = Vec::new();
        let mut found = Vec::new();
        for (path, (index_at, index_size), (base, limit), item) in &sources {
            let mut file = File::open(path)?;
            if *index_size != 0 {
                index = vec![0u8; *index_size as usize];
                file.seek(SeekFrom::Start(*index_at))?;
                file.read_exact(&mut index)?;
            }
            if *limit == 0 {
                continue;
            }
            let list = xeno::entries(&index);
            let before = programs.len();
            for (i, e) in list.iter().enumerate() {
                if i % 256 == 0 {
                    report("shader archives", i as u64, list.len() as u64);
                }
                if e.stored < 0x30 || e.stored > 1536 << 20 || e.offset.checked_add(e.stored).is_none_or(|end| end > *limit) {
                    continue;
                }
                // By its first bytes: most files (text, textures) aren't read.
                let mut b = vec![0u8; 0x30];
                if file.seek(SeekFrom::Start(*base + e.offset)).is_err() || file.read_exact(&mut b).is_err() || !xeno::wanted(&b, e.stored) {
                    continue;
                }
                b.resize(e.stored as usize, 0);
                if file.read_exact(&mut b[0x30..]).is_err() {
                    continue;
                }
                xeno::file_programs(&b, &mut found);
                for p in found.drain(..) {
                    if keys.insert(p.key()) {
                        programs.push(p);
                    }
                }
            }
            if programs.len() > before {
                files.push(item.clone());
            }
        }
        if let Some(main) = s.romfs.parent().map(|d| d.join("exefs").join("main.elf")).filter(|f| f.is_file()) {
            let before = programs.len();
            xeno::programs(&fs::read(&main)?, &mut found);
            for p in found.drain(..) {
                if keys.insert(p.key()) {
                    programs.push(p);
                }
            }
            if programs.len() > before {
                files.push((main, None));
            }
        }
    }
    // What the files every game is read for hold (those above) is kept
    // whether or not it's on a game's list.
    let standard = keys.clone();
    for p in deep.drain(..) {
        if keys.insert(p.key()) {
            programs.push(p);
        }
    }
    // Mario Kart 8 Deluxe's models and effects (see above): only those on
    // its list are kept, as for the archives below.
    for f in models.iter() {
        report("shader archives", scan(f), scan_total);
        let before = programs.len();
        let mut found = Vec::new();
        model_programs(&read(f)?, 0, &mut found);
        for p in found {
            if keys.insert(p.key()) {
                programs.push(p);
            }
        }
        if programs.len() > before {
            files.push(f.clone());
        }
    }
    // Game Freak's packs (Pokémon Sword and Shield: 59,262 BNSH files in
    // 7,699 .gfpak, LZ4 blocks), read for a game with a list (filtered by it:
    // 36,110 programs, of which our play drew with a few hundred).
    for f in gfpaks.iter() {
        report("shader archives", scan(f), scan_total);
        let before = programs.len();
        for m in gfpak_members(&read(f)?) {
            for p in embedded_bnsh_programs(&m) {
                if keys.insert(p.key()) {
                    programs.push(p);
                }
            }
        }
        if programs.len() > before {
            files.push(f.clone());
        }
    }
    // Mario Tennis Aces: every file in its NARCs, decompressed. The models
    // hold .bfsha archives with BNSHs in them.
    // SWRC_NARC_FOUND=<file>: "<archive>\t<key>\t<alike key>" for each
    // program in each archive (to see which archives a game's play uses).
    let mut narc_found = std::env::var_os("SWRC_NARC_FOUND").and_then(|f| fs::File::create(f).ok()).map(std::io::BufWriter::new);
    // Read and unpacked on several threads, a batch at a time, then taken
    // in order (one at a time, a Steam Deck spent 204 s of the step's 447
    // on these, a PC 13 s).
    let workers = std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(1, 8);
    let romfs_image = s.romfs.is_file().then_some(s.romfs.as_path());
    let narc_programs = |item: &Item| -> Result<Vec<swrc_runtime::vk::shader::Program>> {
        let b = match (item.1, romfs_image) {
            (Some((at, size)), Some(image)) => {
                let mut f = File::open(image)?;
                let mut b = Vec::with_capacity(size as usize);
                f.seek(SeekFrom::Start(at))?;
                f.take(size).read_to_end(&mut b)?;
                if b.len() as u64 != size {
                    bail!("{} is cut short in {}", item.0.display(), image.display());
                }
                b
            }
            _ => fs::read(&item.0)?,
        };
        let mut out = Vec::new();
        for stored in narc::files(&b).unwrap_or_default() {
            let Some(plain) = narc::unpack(stored) else { continue };
            out.extend(embedded_bnsh_programs(&plain));
        }
        Ok(out)
    };
    for batch in narcs.chunks(workers * 4) {
        let mut found: Vec<Option<Result<Vec<swrc_runtime::vk::shader::Program>>>> = std::thread::scope(|sc| {
            let parts: Vec<_> = (0..workers)
                .map(|w| {
                    let narc_programs = &narc_programs;
                    sc.spawn(move || batch.iter().enumerate().skip(w).step_by(workers).map(|(i, f)| (i, narc_programs(f))).collect::<Vec<_>>())
                })
                .collect();
            let mut all: Vec<Option<_>> = (0..batch.len()).map(|_| None).collect();
            for h in parts {
                for (i, r) in h.join().unwrap_or_default() {
                    all[i] = Some(r);
                }
            }
            all
        });
        for (f, got) in batch.iter().zip(found.iter_mut()) {
            report("shader archives", scan(f), scan_total);
            let got = got.take().unwrap_or_else(|| Err(anyhow::anyhow!("reading {} stopped", f.0.display())))?;
            let before = programs.len();
            for p in got {
                if let Some(w) = narc_found.as_mut() {
                    use std::io::Write;
                    let _ = writeln!(w, "{}\t{}\t{}", f.0.display(), p.key(), p.alike_key());
                }
                if keys.insert(p.key()) {
                    programs.push(p);
                }
            }
            if programs.len() > before {
                files.push(f.clone());
            }
        }
    }
    for f in sniffed.iter() {
        report("shader archives", scan(f), scan_total);
        let b = read(f)?;
        // (Tomodachi Life has 40,000 textures as zstd streams: only the
        // start of each is decompressed, to see that it is one.)
        if unpack_up_to(&b, 21).is_some_and(|start| !may_hold_shaders(&start)) {
            continue;
        }
        let plain = unpack_by_magic(&b);
        let before = programs.len();
        shader_files(plain.as_deref().unwrap_or(&b), 0, &mut |b: &[u8]| {
            let shab = if no_shab() { Vec::new() } else { bahs_programs(b) };
            for p in embedded_bnsh_programs(b).into_iter().chain(shab) {
                if keys.insert(p.key()) {
                    programs.push(p);
                }
            }
        });
        if programs.len() > before {
            files.push(f.clone());
        }
    }
    // HAL's compressed files (Kirby and the Forgotten Land: models, effects
    // and archives, *.cmp): their shaders are in BNSHs inside (models carry
    // shader archives of their own).
    for f in packed.iter() {
        report("shader archives", scan(f), scan_total);
        let Some(b) = hal_unpack(&read(f)?) else {
            continue;
        };
        let before = programs.len();
        for p in embedded_bnsh_programs(&b) {
            if keys.insert(p.key()) {
                programs.push(p);
            }
        }
        if programs.len() > before {
            files.push(f.clone());
        }
    }
    // A game whose shader archives hold far more programs than it draws
    // with (Kirby and the Forgotten Land: 27,000 found, 2,500 used), or
    // keeps them where other games' files are not read: of what only such
    // a game is read for, those our own play used are translated here (the
    // rest when the game needs one, as without a list).
    // SWRC_SHADERS_FOUND=<file>: the keys of every program found, one a
    // line with its alike key after a tab (for working out which of a
    // game's shaders Prepare finds).
    if let Some(f) = std::env::var_os("SWRC_SHADERS_FOUND") {
        let _ = fs::write(f, programs.iter().map(|p| format!("{}\t{}\n", p.key(), p.alike_key())).collect::<String>());
    }
    // SWRC_SHADER_DUMP=<dir>: each program found as <key>.bin (code), .ctl
    // (control section) and .c1, as the runtime's SWRC_KEEP_SHADER_CODE
    // keeps those it translates (to see how a game changes its programs).
    if let Some(d) = std::env::var_os("SWRC_SHADER_DUMP").map(PathBuf::from) {
        let _ = fs::create_dir_all(&d);
        for p in &programs {
            let k = p.key();
            let _ = fs::write(d.join(format!("{k}.bin")), &p.code);
            let _ = fs::write(d.join(format!("{k}.ctl")), &p.control);
            let _ = fs::write(d.join(format!("{k}.c1")), &p.c1[..]);
        }
    }
    // SWRC_KEY_MAP=<file>: each program's key before 0.4.9 and now, where
    // they differ (texture tables: vk::shader::OLD_TABLE_KEYS), for carrying
    // a game's lists over. With SWRC_KEY_MAP_UNFOLDED=1: before and after
    // its compute shaders were translated unfolded (Tomodachi Life after
    // 0.4.9, vk::shader::set_unfolded_compute).
    if let Some(f) = std::env::var_os("SWRC_KEY_MAP") {
        use std::sync::atomic::Ordering::Relaxed;
        let unfolded = std::env::var_os("SWRC_KEY_MAP_UNFOLDED").is_some();
        let was = swrc_runtime::vk::shader::unfolded_compute();
        let mut out = String::new();
        for p in &programs {
            let new = p.key();
            let old = if unfolded {
                swrc_runtime::vk::shader::set_unfolded_compute(false);
                let k = p.key();
                swrc_runtime::vk::shader::set_unfolded_compute(was);
                k
            } else {
                swrc_runtime::vk::shader::OLD_TABLE_KEYS.store(true, Relaxed);
                let k = p.key();
                swrc_runtime::vk::shader::OLD_TABLE_KEYS.store(false, Relaxed);
                k
            };
            if old != new {
                out += &format!("{old}\t{new}\n");
            }
        }
        fs::write(f, out)?;
    }
    if hal {
        let all = programs.len();
        let alternate = ALTERNATE.lock().unwrap();
        // A list holds keys from play and, for programs a game changes a
        // little once loaded, the keys they have alike (shorter).
        let on_list = |p: &swrc_runtime::vk::shader::Program| known.contains(&p.key()) || known.contains(&p.alike_key());
        programs.retain(|p| {
            let k = p.key();
            on_list(p) || (standard.contains(&k) && !alternate.contains(&k))
        });
        // Mario Kart 8 Deluxe's models hold the same programs many times
        // over (each .bfres its own copy, with a control section the game
        // changes once loaded: 1,783 listed came to 13,085 found): one of
        // each alike is enough, play finds it by that (vk::shader::ALIKE).
        // Mario Tennis Aces' too (each model and effect archive its own).
        if mk8 || tennis {
            let mut seen = std::collections::HashSet::new();
            programs.retain(|p| standard.contains(&p.key()) || known.contains(&p.key()) || seen.insert(p.alike_key()));
        }
        let listed = programs.iter().filter(|p| on_list(p)).count();
        println!("{listed} of the {all} programs found are on the list of those the game draws with ({} listed); {} in all", known.len(), programs.len());
    }
    // Not those whose header disagrees with itself (see Program::header_agrees).
    programs.retain(|p| p.header_agrees());
    let cached = |k: &str| s.out.join(format!("{k}.spv")).is_file();
    let have = programs.iter().filter(|p| cached(&p.key())).count();
    println!("{} shader files, {} programs, {have} already in the cache", files.len(), programs.len());
    if s.check {
        return Ok(());
    }
    // Translate here, one at a time, into the cache the game reads (set at
    // the start: the runtime reads its settings from the environment once).
    fs::create_dir_all(&s.out)?;
    let mut t = swrc_runtime::vk::shader::Translator::new(&s.out);
    let todo: Vec<_> = programs.iter().filter(|p| !cached(&p.key())).collect();
    let listed = fs::read_to_string(s.out.join("pipelines.list")).map_or(0, |l| l.lines().count());
    plan(&shader_plan(romfs_gb, Some(todo.len()), prebuilds, computes, Some(listed)));
    let (mut ok, mut failed) = (0, 0);
    let mut worked = false;
    // Programs alike (the same code, a word of the control section the
    // translation doesn't use apart: Sword and Shield's 8,648 listed are a
    // few hundred) are translated once and copied.
    let mut made: HashMap<String, String> = HashMap::new();
    for (i, p) in todo.iter().enumerate() {
        report("shaders", i as u64, todo.len() as u64);
        let alike = p.alike_key();
        if let Some(first) = made.get(&alike)
            && ["spv", "res.json"].iter().all(|ext| fs::copy(s.out.join(format!("{first}.{ext}")), s.out.join(format!("{}.{ext}", p.key()))).is_ok())
        {
            ok += 1;
            continue;
        }
        match t.translate(p) {
            Ok(_) => {
                made.insert(alike, p.key());
                ok += 1
            }
            Err(e) => {
                // The first few, to see why.
                if failed < 3 {
                    println!("Could not translate {}: {e}", p.key());
                }
                failed += 1
            }
        }
    }
    report("shaders", todo.len() as u64, todo.len() as u64);
    // What comes before the variants' count (reading the translations for
    // the variants they need) is shown as that step, with no count yet.
    report("shader variants", 0, 0);
    worked |= ok > 0;
    let mut broken = failed > 0;
    println!("Prepared {ok} shaders ahead of play ({failed} could not be translated; the game translates those when it needs them).");
    // The keys a list names for a program found alike (its key in play):
    // the translation copied to it, so the warm-up list's pipelines that
    // use it are built ahead too, and its variants made below.
    let by_alike: HashMap<String, &swrc_runtime::vk::shader::Program> = programs.iter().map(|p| (p.alike_key(), p)).collect();
    let copy_translation = |from: &str, to: &str| {
        cached(from)
            && !cached(to)
            && ["res.json", "spv"].iter().all(|ext| fs::copy(s.out.join(format!("{from}.{ext}")), s.out.join(format!("{to}.{ext}"))).is_ok())
    };
    let mut alias_of: HashMap<String, &swrc_runtime::vk::shader::Program> = HashMap::new();
    for (k, a) in &aliases {
        if let Some(p) = by_alike.get(a) {
            copy_translation(&p.key(), k);
            alias_of.insert(k.clone(), *p);
        }
    }
    // A program the game changes a little once loaded (in parts of its
    // control section the translation doesn't use) finds its translation
    // by what it is made from (vk::shader::ALIKE).
    if let Err(e) = swrc_runtime::vk::shader::write_alike(&s.out, &programs) {
        println!("Could not write {} ({e}).", swrc_runtime::vk::shader::ALIKE);
    }
    // Variants of them for the state they are drawn with (integer vertex
    // inputs or colour targets, the alpha test...): those our own play of
    // the game needed and those of earlier plays here (variants.list).
    let mut text = title.map(known_variants).unwrap_or_default();
    text.push('\n');
    text.push_str(&fs::read_to_string(swrc_runtime::vk::shader::variants_list(&s.out)).unwrap_or_default());
    let mut by_key: std::collections::HashMap<String, &swrc_runtime::vk::shader::Program> = programs.iter().map(|p| (p.key(), p)).collect();
    for (k, p) in &alias_of {
        by_key.entry(k.clone()).or_insert(*p);
    }
    // And those of the warm-up list's pipelines (our own play's, and the
    // game's earlier plays here), worked out from each one's state: most of
    // its pipelines have such a stage, and couldn't be built ahead without.
    let added = title.map_or(0, |t| add_known_pipelines(t, &s.out));
    let mut from_list = Vec::new();
    for l in fs::read_to_string(s.out.join("pipelines.list")).unwrap_or_default().lines() {
        if let Some(k) = serde_json::from_str(l).ok().and_then(|v| swrc_runtime::vk::pipeline::Key::from_json(&v)) {
            from_list.extend(swrc_runtime::nvn::list_variants(&k).into_iter().filter(|(base, _)| by_key.contains_key(base)));
        }
    }
    // Mario Tennis Aces: the variant each of its programs is drawn with,
    // worked out from the program (tennis_variant).
    let mut ruled = Vec::new();
    if tennis && std::env::var_os("SWRC_NO_VARIANT_RULE").is_none() {
        for p in &programs {
            if let Some(extra) = tennis_variant(&s.out, p) {
                ruled.push((p.key(), extra));
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    let variants: Vec<_> = swrc_runtime::vk::shader::parse_variants(&text)
        .into_iter()
        .chain(from_list)
        .chain(ruled)
        .filter_map(|(k, extra)| {
            // A list may name a program by its alike key (a game whose keys
            // in play differ from its files'): made under the key the
            // program has here, where play looks for it (adopt_alike).
            let (p, key) = match by_key.get(&k) {
                // (For a list's key of a program alike: under that key too.)
                Some(p) => (*p, swrc_runtime::vk::shader::Translator::variant_key_of(&k, &extra)),
                None => {
                    let p = *by_alike.get(&k)?;
                    (p, swrc_runtime::vk::shader::Translator::variant_key(p, &extra))
                }
            };
            (!cached(&key) && seen.insert(key.clone())).then_some((p, extra, key))
        })
        .collect();
    // The variants' count is known now, and the pack's.
    plan(&[("shader variants", variants.len() as f64 * SECS_PER_TRANSLATION), ("shader pack", (programs.len() + variants.len()) as f64 * SECS_PER_PACKED)]);
    if !variants.is_empty() {
        let (mut ok, mut failed) = (0, 0);
        for (i, (p, extra, key)) in variants.iter().enumerate() {
            report("shader variants", i as u64, variants.len() as u64);
            match t.translate_with(p, extra) {
                Ok(_) => {
                    let made = swrc_runtime::vk::shader::Translator::variant_key(p, extra);
                    if made != *key {
                        copy_translation(&made, key);
                    }
                    ok += 1
                }
                Err(_) => failed += 1,
            }
        }
        report("shader variants", variants.len() as u64, variants.len() as u64);
        worked |= ok > 0;
        broken |= failed > 0;
        println!("Prepared {ok} shader variants ahead of play ({failed} could not be translated).");
    }
    // All of the cache's translations in one file, read at the game's start
    // in one go (vk::shader::PACK).
    match swrc_runtime::vk::shader::write_pack_with(&s.out, &mut |done, total| report("shader pack", done as u64, total as u64)) {
        Ok(n) if n > 0 => println!("Packed {n} translations into one file for a quick start."),
        Ok(_) => {}
        Err(e) => println!("Could not pack the translations ({e}); the game reads them one by one."),
    }
    if let Some(t) = title {
        if added > 0 {
            println!("Added {added} graphics pipelines from our own play to build in the background from the first minute you play.");
        }
        // Built here, a separate process: a driver that fails on one
        // fails this step's helper, not Prepare.
        if prebuilds && let Ok(exe) = std::env::current_exe() {
            prebuild_guarded(&exe, &s.out, PREBUILD_COMPUTE_TITLES.contains(&t));
        }
        // This step's version for the game: Homeport runs it again when a
        // newer one does more for the game (swrc_profiles::shaderprep).
        // Nothing of what was left could be translated (the translator is
        // missing, the disk is full): again a few times, then left at that.
        let noted = if broken && !worked { swrc_profiles::shaderprep::failed(&s.out, t) } else { swrc_profiles::shaderprep::stamp(&s.out, t) };
        if let Err(e) = noted {
            println!("Could not note the shader step in {}: {e}", s.out.display());
        }
    }
    // On the disk before the game starts (swrc_runtime::host::flush_dir).
    if cfg!(target_os = "linux") {
        let t0 = std::time::Instant::now();
        swrc_runtime::host::flush_dir(&s.out);
        let secs = t0.elapsed().as_secs_f64();
        if secs >= 1.0 {
            println!("Wrote the shaders to the disk in {secs:.0} s.");
        }
    }
    Ok(())
}

/// Mario Tennis Aces: the variant (extra job fields) the program `p`,
/// translated into `cache`, is drawn with. Each of its programs is drawn
/// in one pass (measured: of 4,524 pixel programs in play 33 were drawn
/// both plain and as a variant), and the pass decides the variant:
/// - a model's pixel program that writes four targets draws into the
///   G-buffer, whose third is unsigned float ("uflt": [2]);
/// - one that writes fewer (effects, the deferred lighting, transparent
///   parts) draws into the unsigned float scene ("uflt": [0]), or a plain
///   target (its translation without a variant: made anyway);
/// - a vertex program that reads input 7 and not 3 is a skinned model's,
///   its bone indices integers ("attr": {"7": "uint"}).
///
/// Without these a first match translated 284 variants while playing (a
/// list from play covers only the courts and characters played).
fn tennis_variant(cache: &Path, p: &swrc_runtime::vk::shader::Program) -> Option<serde_json::Map<String, serde_json::Value>> {
    use swrc_runtime::vk::shader::Stage;
    let key = p.key();
    let extra = match p.stage {
        Stage::Fragment => {
            let res: serde_json::Value = serde_json::from_slice(&fs::read(cache.join(format!("{key}.res.json"))).ok()?).ok()?;
            // Four bits a target: the components written.
            let written = res["frag_out_map"].as_u64()?;
            let target = if written >> 8 & 0xF != 0 { 2 } else { 0 };
            serde_json::json!({ "uflt": [target] })
        }
        Stage::Vertex => {
            let b = fs::read(cache.join(format!("{key}.spv"))).ok()?;
            let words: Vec<u32> = b.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
            let inputs = spirv_input_locations(&words);
            if !inputs.contains(&7) || inputs.contains(&3) {
                return None;
            }
            serde_json::json!({ "attr": { "7": "uint" } })
        }
        _ => return None,
    };
    extra.as_object().cloned()
}

/// The locations of a SPIR-V module's input variables.
fn spirv_input_locations(words: &[u32]) -> Vec<u32> {
    let (mut location, mut inputs) = (HashMap::new(), Vec::new());
    let mut i = 5;
    while i < words.len() {
        let (op, n) = (words[i] & 0xffff, (words[i] >> 16) as usize);
        if n == 0 || i + n > words.len() {
            break;
        }
        match op {
            // OpDecorate <id> Location <n>
            71 if n == 4 && words[i + 2] == 30 => {
                location.insert(words[i + 1], words[i + 3]);
            }
            // OpVariable <type> <id> Input
            59 if n >= 4 && words[i + 3] == 1 => inputs.push(words[i + 2]),
            _ => {}
        }
        i += n;
    }
    inputs.iter().filter_map(|id| location.get(id).copied()).collect()
}

/// Games whose pipelines Prepare builds with the graphics driver (`swrc
/// prebuild`; SWRC_PREBUILD=1 for any game, 0 for none): built while
/// playing, a Steam Deck spent the first minute of Kirby and the Forgotten
/// Land on them, a draw waiting each time it needed one. Those whose
/// warm-up list Prepare can build most of (each one's shaders and
/// variants translated), each started afterwards to check.
const PREBUILD_TITLES: &[u64] = &[
    swrc_runtime::quirks::KIRBY_FORGOTTEN_LAND,
    swrc_runtime::quirks::KIRBY_DREAM_LAND, // 954 of 954 (0.4.13)
    0x0100_8cf0_1baa_c000, // Echoes of Wisdom: 1,083 of 1,083
    0x0100_1f50_10df_a000, // Pokémon Legends: Arceus: 1,027 of 1,032
    0x0100_6f80_0232_6000, // Animal Crossing: 1,736 of 3,775
    0x0100_2860_0ebd_a000, // Super Mario 3D World: 862 of 957
    0x0100_0000_0001_0000, // Super Mario Odyssey: 963 of 2,455
    0x0100_8db0_08c2_c000, // Pokémon Shield: 161 of 199
    0x0100_abf0_0896_8000, // Pokémon Sword (Shield's list)
    0x0100_51f0_207b_2000, // Tomodachi Life: Living the Dream: 1,394 of 1,428
    swrc_runtime::quirks::MARIO_KART_8_DELUXE,
    swrc_runtime::quirks::TENNIS_ACES, // Mario Tennis Aces: all of two first matches' (542 took 21 s)
    swrc_runtime::quirks::SKYWARD_SWORD_HD, // 315 of 315
    swrc_runtime::quirks::MARIO_WONDER,
    // Xenoblade Chronicles 3: 29,461 prepared shaders. Their libraries
    // built in the background of a first play held it at 11-13 fps for
    // five and a half minutes on a PC; built before, 30 fps from the start.
    swrc_runtime::quirks::XENOBLADE_3,
    swrc_runtime::quirks::METROID_DREAD, // 196 of 196 (20 s)
    swrc_runtime::quirks::CIVILIZATION_7, // 124 of 124 (5 s)
    swrc_runtime::quirks::UNICORN_OVERLORD, // 340 of 340 (23 s)
];

/// Whether the shader step builds `title`'s pipelines ahead (`swrc
/// prebuild`): PREBUILD_TITLES, or as SWRC_PREBUILD says (0: none).
fn prebuild_wanted(title: u64) -> bool {
    match std::env::var("SWRC_PREBUILD").ok().as_deref() {
        Some("0") => false,
        Some(_) => true,
        None => PREBUILD_TITLES.contains(&title),
    }
}

/// About how long the shader step's parts take, for one bar: Mario Tennis
/// Aces on a PC (0.4.17, a 16-thread processor): 9,220 translations in
/// 30 s and 6,619 variants in 23 s (3.3 ms each), 16,286 packed in 1.6 s,
/// 12,960 pipelines and 16,275 libraries (counted six each: nvn::prebuild)
/// in 104 s on 15 threads, about 14 ms of one thread each; the 2.4 GB RomFS
/// looked through in 9 s.
const SECS_PER_TRANSLATION: f64 = 0.0033;
const SECS_PER_PACKED: f64 = 0.0001;
const SECS_PER_GB_SCANNED: f64 = 4.0;
/// A pipeline or a sixth of a library, on one thread.
const SECS_PER_PIPELINE_UNIT: f64 = 0.014;

/// The shader step's plan (swrc_profiles::onebar::SHADER_STEP's parts and
/// seconds) from what is known: the RomFS's size, the translations to do
/// (None: not yet known), whether pipelines are built ahead, and how many
/// the game's list holds (None: not yet known).
fn shader_plan(romfs_gb: f64, translations: Option<usize>, prebuilds: bool, computes: bool, listed: Option<usize>) -> Vec<(&'static str, f64)> {
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get()).saturating_sub(1).max(1) as f64;
    // Before the scan: as for Tennis's.
    let (translations, variants) = match translations {
        Some(n) => (n as f64 * SECS_PER_TRANSLATION, n as f64 * SECS_PER_TRANSLATION / 4.0),
        None => (30.0, 8.0),
    };
    // A pipeline of the list and, with pipeline libraries, about one and a
    // quarter libraries (Tennis: 16,275 for 12,960), six units each.
    let pipelines = listed.map_or(100.0, |n| (n as f64 * 8.5 * SECS_PER_PIPELINE_UNIT / threads).max(2.0));
    let ahead = |w: f64| if prebuilds { w } else { 0.0 };
    vec![
        ("shader archives", (romfs_gb * SECS_PER_GB_SCANNED).max(1.0)),
        ("shaders", translations),
        ("shader variants", variants),
        ("shader pack", 2.0),
        ("graphics driver", ahead(2.0)),
        ("compute shaders", if computes { ahead(5.0) } else { 0.0 }),
        ("pipelines", ahead(pipelines)),
        ("pipeline cache", ahead(1.0)),
    ]
}

/// The parts a step will do and about how long each takes, for the GUI's
/// one bar (`SWRC_PROGRESS=1`): `@plan <part>=<seconds>;...` on stderr
/// (swrc_profiles::onebar). A later plan changes the parts it names.
fn plan(parts: &[(&str, f64)]) {
    if std::env::var_os("SWRC_PROGRESS").is_some() {
        eprintln!("@plan {}", swrc_profiles::onebar::plan_text(parts));
    }
}

/// Of PREBUILD_TITLES, those whose compute shaders Prepare builds too
/// (`swrc prebuild --computes`): Tomodachi Life's face paint editor makes
/// 38 compute pipelines in the frame it opens (13 s on a Steam Deck the
/// first time).
const PREBUILD_COMPUTE_TITLES: &[u64] = &[0x0100_51f0_207b_2000];

/// Runs `swrc prebuild` on `cache`. If the graphics driver crashes in it,
/// the shaders it was building then (nvn::PREBUILD_JOURNAL) go on the
/// cache's vk::shader::DRIVER_SKIP list, which prebuild and play leave
/// out of the shader libraries and the warm-up, and it builds again
/// without them: at most three times in all, so a driver that keeps
/// crashing doesn't keep the step going. The game still starts either way.
fn prebuild_guarded(exe: &Path, cache: &Path, computes: bool) {
    use swrc_runtime::{nvn::PREBUILD_JOURNAL, vk::shader::DRIVER_SKIP};
    for attempt in 1..=3 {
        let _ = fs::remove_file(cache.join(PREBUILD_JOURNAL));
        let mut cmd = std::process::Command::new(exe);
        cmd.arg("prebuild").arg("--cache").arg(cache);
        if computes {
            cmd.arg("--computes");
        }
        let st = match cmd.status() {
            Ok(st) if st.success() => return,
            Ok(st) => st,
            Err(e) => {
                println!("Building the graphics pipelines ahead could not start ({e}); the game builds them while it plays.");
                return;
            }
        };
        let journal = fs::read_to_string(cache.join(PREBUILD_JOURNAL)).unwrap_or_default();
        let _ = fs::remove_file(cache.join(PREBUILD_JOURNAL));
        let mut skips: std::collections::BTreeSet<String> = fs::read_to_string(cache.join(DRIVER_SKIP)).unwrap_or_default().split_whitespace().map(str::to_string).collect();
        let before = skips.len();
        skips.extend(journal.split_whitespace().map(str::to_string));
        let added = skips.len() - before;
        if added == 0 || attempt == 3 || fs::write(cache.join(DRIVER_SKIP), skips.iter().map(|k| format!("{k}\n")).collect::<String>()).is_err() {
            println!("Building the graphics pipelines ahead stopped ({st}); the game builds them while it plays.");
            return;
        }
        println!("The graphics driver stopped on {added} shaders ({st}); building again without them.");
    }
}

fn prebuild(p: &Prebuild) -> Result<()> {
    unsafe { std::env::set_var("SWRC_SHADER_CACHE", &p.cache) };
    let started = std::time::Instant::now();
    let report = std::sync::Mutex::new(reporter());
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get()).saturating_sub(1).max(1);
    // Before the first count: the graphics driver starts and reads its
    // cache (a few seconds on a Steam Deck).
    (report.lock().unwrap())("graphics driver", 0, 0);
    let Some((built, total)) = swrc_runtime::nvn::prebuild(threads, p.computes, &|phase, done, total| {
        // The pipelines' count: how long they take, for the one bar.
        if phase == "pipelines" && done == 0 {
            plan(&[("pipelines", (total as f64 * SECS_PER_PIPELINE_UNIT / threads as f64).max(1.0))]);
        }
        (report.lock().unwrap())(phase, done as u64, total as u64)
    }) else {
        println!("No Vulkan device: the game builds its graphics pipelines while it plays.");
        return Ok(());
    };
    println!("Built {built} of {total} graphics pipelines ahead of play in {:.0} s.", started.elapsed().as_secs_f64());
    Ok(())
}

/// The pipelines (graphics state and shader fingerprints, no game content)
/// our own runs of each game built: put in the game's warm-up list, the
/// runtime builds them in the background from the start of the first play
/// instead of the first time each effect shows (a hitch each).
const KNOWN_PIPELINES: &[(&str, &[u8])] = &[
    ("0100000000010000", include_bytes!("../../../games/pipelines/0100000000010000.list.gz")),
    ("01001f5010dfa000", include_bytes!("../../../games/pipelines/01001f5010dfa000.list.gz")),
    ("010028600ebda000", include_bytes!("../../../games/pipelines/010028600ebda000.list.gz")),
    ("01003d200baa2000", include_bytes!("../../../games/pipelines/01003d200baa2000.list.gz")),
    ("01004d300c5ae000", include_bytes!("../../../games/pipelines/01004d300c5ae000.list.gz")),
    // Kirby's Return to Dream Land Deluxe: the title, menus, the opening, the map, Lor Starcutter, Stage 1-1 (0.4.13).
    ("01006b601380e000", include_bytes!("../../../games/pipelines/01006b601380e000.list.gz")),
    // FireRed and LeafGreen (list_title): what their own shader compiler makes at the start.
    ("0100554023408000", include_bytes!("../../../games/pipelines/0100554023408000.list.gz")),
    ("010069401adb8000", include_bytes!("../../../games/pipelines/010069401adb8000.list.gz")),
    ("010051f0207b2000", include_bytes!("../../../games/pipelines/010051f0207b2000.list.gz")),
    ("01006a800016e000", include_bytes!("../../../games/pipelines/01006a800016e000.list.gz")),
    ("01006bb00c6f0000", include_bytes!("../../../games/pipelines/01006bb00c6f0000.list.gz")),
    ("01006f8002326000", include_bytes!("../../../games/pipelines/01006f8002326000.list.gz")),
    ("01007ef00011e000", include_bytes!("../../../games/pipelines/01007ef00011e000.list.gz")),
    ("01008cf01baac000", include_bytes!("../../../games/pipelines/01008cf01baac000.list.gz")),
    ("01008db008c2c000", include_bytes!("../../../games/pipelines/01008db008c2c000.list.gz")),
    ("01008f6008c5e000", include_bytes!("../../../games/pipelines/01008f6008c5e000.list.gz")),
    ("010093801237c000", include_bytes!("../../../games/pipelines/010093801237c000.list.gz")),
    ("0100a3d008c5c000", include_bytes!("../../../games/pipelines/0100a3d008c5c000.list.gz")),
    ("0100bde00862a000", include_bytes!("../../../games/pipelines/0100bde00862a000.list.gz")),
    ("0100c3601518c000", include_bytes!("../../../games/pipelines/0100c3601518c000.list.gz")),
    ("0100c9c00e25c000", include_bytes!("../../../games/pipelines/0100c9c00e25c000.list.gz")),
    // Pokémon: Let's Go, Pikachu! and Eevee! (one list: the same shaders).
    ("010003f003a34000", include_bytes!("../../../games/pipelines/010003f003a34000.list.gz")),
    ("0100187003a36000", include_bytes!("../../../games/pipelines/010003f003a34000.list.gz")),
    // Mario Kart 8 Deluxe: menus and Grand Prix races (0.4.5).
    ("0100152000022000", include_bytes!("../../../games/pipelines/0100152000022000.list.gz")),
    // Skyward Sword HD: the opening and the first hour around Skyloft (0.4.11).
    ("01002da013484000", include_bytes!("../../../games/pipelines/01002da013484000.list.gz")),
    // Super Mario Bros. Wonder: the opening, the first world's map and its first course (0.4.11).
    ("010015100b514000", include_bytes!("../../../games/pipelines/010015100b514000.list.gz")),
];

/// The shader variants (program key and extra job fields, as in a
/// variants.list: vk::shader::variants_list) our own runs of each game
/// translated while playing: Prepare translates them ahead.
const KNOWN_VARIANTS: &[(&str, &[u8])] = &[
    ("010028600ebda000", include_bytes!("../../../games/variants/010028600ebda000.list.gz")),
    ("01004d300c5ae000", include_bytes!("../../../games/variants/01004d300c5ae000.list.gz")),
    // Kirby's Return to Dream Land Deluxe: the title, menus, the opening, the map, Lor Starcutter, Stage 1-1 (0.4.13).
    ("01006b601380e000", include_bytes!("../../../games/variants/01006b601380e000.list.gz")),
    ("010051f0207b2000", include_bytes!("../../../games/variants/010051f0207b2000.list.gz")),
    ("0100152000022000", include_bytes!("../../../games/variants/0100152000022000.list.gz")),
    // Mario Tennis Aces: by alike key, those play needed that its rule
    // (tennis_variant) doesn't give.
    ("0100bde00862a000", include_bytes!("../../../games/variants/0100bde00862a000.list.gz")),
];

/// The shader programs (keys) our own runs of each game translated, for
/// games whose files hold many more than they use, or keep them where
/// other games' files aren't read (Pokémon Legends: Arceus, Kirby, Link's
/// Awakening, Animal Crossing, Echoes of Wisdom, 3D World, Pokémon Sword and Shield:
/// their .gfpak hold 36,110): of what only these games are read for,
/// Prepare translates only these. Keys of programs a game changes a little
/// once loaded are here alike too (`Program::alike_key`, shorter). Sword's
/// is Shield's (the same shaders; not checked on Sword).
const KNOWN_SHADERS: &[(&str, &[u8])] = &[
    ("01001f5010dfa000", include_bytes!("../../../games/shaders/01001f5010dfa000.list.gz")),
    ("010028600ebda000", include_bytes!("../../../games/shaders/010028600ebda000.list.gz")),
    ("01004d300c5ae000", include_bytes!("../../../games/shaders/01004d300c5ae000.list.gz")),
    // Kirby's Return to Dream Land Deluxe: the title, menus, the opening, the map, Lor Starcutter, Stage 1-1 (0.4.13).
    ("01006b601380e000", include_bytes!("../../../games/shaders/01006b601380e000.list.gz")),
    ("010051f0207b2000", include_bytes!("../../../games/shaders/010051f0207b2000.list.gz")),
    ("01006bb00c6f0000", include_bytes!("../../../games/shaders/01006bb00c6f0000.list.gz")),
    ("01006f8002326000", include_bytes!("../../../games/shaders/01006f8002326000.list.gz")),
    ("01008cf01baac000", include_bytes!("../../../games/shaders/01008cf01baac000.list.gz")),
    ("01008db008c2c000", include_bytes!("../../../games/shaders/01008db008c2c000.list.gz")),
    ("0100abf008968000", include_bytes!("../../../games/shaders/0100abf008968000.list.gz")),
    // Mario Kart 8 Deluxe: its models' and effects' BNSHs hold 68,721
    // programs (25,315 alike); a race uses about a thousand, nearly all
    // changed a little once loaded (alike).
    ("0100152000022000", include_bytes!("../../../games/shaders/0100152000022000.list.gz")),
    // Mario Tennis Aces: its NARCs (models, effects) hold 49,797 programs
    // (43,377 keys, 9,936 graphics programs alike). The list: every NARC
    // graphics program's alike key (one translation each; play finds the
    // other copies by it), the stages of its listed pipelines by key, and
    // what earlier play drew with.
    ("0100bde00862a000", include_bytes!("../../../games/shaders/0100bde00862a000.list.gz")),
];

/// The title id a game's known lists are kept under: FireRed and LeafGreen's
/// twelve titles run the same emulator with the same shaders, listed once
/// under English FireRed.
fn list_title(title: u64) -> String {
    let id = format!("{title:016x}");
    if swrc_profiles::support::FIRERED_LEAFGREEN.contains(&id.as_str()) {
        return swrc_profiles::support::FIRERED_LEAFGREEN[0].to_string();
    }
    id
}

fn known_shaders_text(title: u64) -> String {
    use std::io::Read;
    let id = list_title(title);
    let mut text = String::new();
    if let Some((_, gz)) = KNOWN_SHADERS.iter().find(|(t, _)| *t == id) {
        let _ = flate2::read::GzDecoder::new(*gz).read_to_string(&mut text);
    }
    text
}


fn known_variants(title: u64) -> String {
    use std::io::Read;
    let id = list_title(title);
    let mut text = String::new();
    if let Some((_, gz)) = KNOWN_VARIANTS.iter().find(|(t, _)| *t == id) {
        let _ = flate2::read::GzDecoder::new(*gz).read_to_string(&mut text);
    }
    text
}

/// Adds the known pipelines of `title` to `cache`'s warm-up list
/// (pipelines.list), leaving out those already there. Returns how many.
fn add_known_pipelines(title: u64, cache: &Path) -> usize {
    use std::io::{Read, Write};
    let id = list_title(title);
    let Some((_, gz)) = KNOWN_PIPELINES.iter().find(|(t, _)| *t == id) else { return 0 };
    let mut text = String::new();
    if flate2::read::GzDecoder::new(*gz).read_to_string(&mut text).is_err() {
        return 0;
    }
    let path = cache.join("pipelines.list");
    let old = fs::read_to_string(&path).unwrap_or_default();
    let have: std::collections::HashSet<&str> = old.lines().collect();
    let new: Vec<&str> = text.lines().filter(|l| !l.is_empty() && !have.contains(*l)).collect();
    if new.is_empty() {
        return 0;
    }
    let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&path) else { return 0 };
    // A list cut off mid-line (a game closed while writing) ends without a
    // newline: start on a line of our own.
    let mut out = if old.is_empty() || old.ends_with('\n') { String::new() } else { "\n".to_string() };
    out.push_str(&new.join("\n"));
    out.push('\n');
    if f.write_all(out.as_bytes()).is_err() {
        return 0;
    }
    new.len()
}

/// The control NCA's RomFS (control.nacp and the icons) into `dir`.
fn extract_control(file: &mut File, n: &Nca, dir: &Path) -> Result<u64> {
    let ri = n.sections.iter().position(|s| s.fs_type == 0 && s.hash_type == 3).context("no RomFS section")?;
    let (off, size) = n.romfs_region(ri)?;
    let sr = n.section_reader(file, ri)?;
    let mut sub = SubReader::new(sr, off, size)?;
    let rom = RomFs::parse(&mut sub)?;
    let _ = fs::remove_dir_all(dir);
    Ok(rom.extract(&mut sub, dir, |_, _| {})?)
}

fn run() -> Result<()> {
    match Cli::parse().command {
        Command::Info(c) => {
            let loaded = load(&c)?;
            println!("{}", serde_json::to_string_pretty(&loaded.meta)?);
        }
        Command::Extract(e) => {
            let mut loaded = load(&e.common)?;
            check_supported(&mut loaded)?;
            let browse = e.browse || swrc_runtime::envs::flag("SWRC_BROWSE");
            // The same files as the last Prepare, and everything it took
            // out of them still there: not copied again (resume.rs).
            let program = e.common.program.or_else(|| std::env::var("SWRC_PROGRAM").ok().and_then(|v| v.trim().parse().ok()));
            let inputs = resume::extract_inputs(&e.common.nsp, &e.common.update, &e.common.dlc, program, browse);
            if resume::extract_done(&e.out, inputs.as_deref(), browse) {
                let size = fs::metadata(e.out.join("romfs.bin")).map(|m| m.len()).unwrap_or(0);
                println!(
                    "The game's files are the same as at the last Prepare, and what it took out of them is all there ({} of game files, the code): not copied again.",
                    megabytes(size)
                );
                println!("extracted title {} to {} (kept from the last Prepare)", loaded.meta.title_id, e.out.display());
            } else {
                resume::extract_begins(&e.out);
                let meta = extract(loaded, &e.out, browse)?;
                resume::extract_finished(&e.out, inputs.as_deref(), browse);
                println!("extracted title {} to {}", meta.title_id, e.out.display());
            }
        }
        Command::CheckSpace(CheckSpace { extract: mut e, programs }) => {
            let mut all = vec![(load(&e.common)?, e.out.clone())];
            // The first step of a Prepare: a game or version Homeport can't
            // prepare is refused here, before a compiler is installed.
            check_supported(&mut all[0].0)?;
            for index in 1..programs {
                e.common.program = Some(index);
                all.push((load(&e.common)?, e.out.join("programs").join(index.to_string())));
            }
            // With what the compiler setup takes first, when this Prepare
            // will run one (the next step).
            space::check(&mut all, e.browse || swrc_runtime::envs::flag("SWRC_BROWSE"), space::compiler_room())?;
        }
        Command::RemoveRomfsFolder(r) => remove_romfs_folder(&r)?,
        Command::RemoveBuildFiles(r) => remove_build_files(&r),
        Command::OldCode(o) => old_code(&o)?,
        Command::Control(e) => {
            let mut loaded = load(&e.common)?;
            let n = loaded
                .update
                .as_ref()
                .and_then(|(_, n)| n.iter().find(|(_, n)| n.content_type == ContentType::Control).map(|(_, n)| n.clone()));
            let (file, nca) = match n {
                Some(n) => (&mut loaded.update.as_mut().unwrap().0, n),
                None => {
                    let n = loaded
                        .ncas
                        .iter()
                        .find(|(_, n)| n.content_type == ContentType::Control)
                        .map(|(_, n)| n.clone())
                        .context("the game has no control data")?;
                    (&mut loaded.file, n)
                }
            };
            let files = extract_control(file, &nca, &e.out.join("control"))?;
            println!("extracted {files} control files to {}", e.out.join("control").display());
            // For Homeport: a cartridge dump's file doesn't show its id.
            println!("title {}", loaded.meta.title_id);
        }
        Command::Recomp(r) => recomp(&r)?,
        Command::Build(b) => build(&b)?,
        Command::CheckSetup(c) => setup::run(&c.space, c.deep)?,
        Command::CheckFonts(f) => check_fonts(&f)?,
        Command::CheckCompiler(CheckCompiler { no_setup: true }) => {
            use swrc_recomp::compile::CompilerState as S;
            match swrc_recomp::compile::compiler_state() {
                S::Ready(p) => println!("compiler: ready ({})", p.display()),
                S::FastNext(p) => println!("compiler: fast next ({})", p.display()),
                S::SetUpByPrepare { box_: false } => println!("compiler: set up by prepare"),
                S::SetUpByPrepare { box_: true } => println!("compiler: box"),
                S::Missing(why) => println!("compiler: missing ({})", why.lines().next().unwrap_or("")),
            }
        }
        Command::CheckCompiler(_) => {
            let mut report = reporter();
            let path = swrc_recomp::compile::ensure_compiler(&mut report)?;
            println!("C compiler ready: {}", path.display());
        }
        Command::Run(r) => std::process::exit(run_module(&r)?),
        Command::Fonts(f) => fonts(&f)?,
        Command::Shaders(s) => shaders(&s)?,
        Command::Prebuild(p) => prebuild(&p)?,
        Command::Nros(n) => nros::run(&n)?,
        Command::CompileHelper(h) => swrc_recomp::remote::listen(h.port, &h.secret)?,
    }
    Ok(())
}

/// Automatic save copies kept per save folder (`backup_save`).
const AUTO_BACKUPS: usize = 5;

/// Whether folders `a` and `b` hold the same files with the same bytes.
fn same_tree(a: &Path, b: &Path) -> bool {
    fn list(base: &Path, dir: &Path, out: &mut Vec<(PathBuf, bool)>) -> std::io::Result<()> {
        for e in fs::read_dir(dir)? {
            let e = e?;
            let is_dir = e.file_type()?.is_dir();
            out.push((e.path().strip_prefix(base).map_err(std::io::Error::other)?.to_path_buf(), is_dir));
            if is_dir {
                list(base, &e.path(), out)?;
            }
        }
        Ok(())
    }
    let (mut x, mut y) = (Vec::new(), Vec::new());
    if list(a, a, &mut x).is_err() || list(b, b, &mut y).is_err() {
        return false;
    }
    x.sort();
    y.sort();
    x == y
        && x.iter().filter(|(_, d)| !*d).all(|(rel, _)| {
            let (p, q) = (a.join(rel), b.join(rel));
            fs::metadata(&p).ok().map(|m| m.len()) == fs::metadata(&q).ok().map(|m| m.len()) && fs::read(&p).ok().is_some_and(|d| fs::read(&q).ok() == Some(d))
        })
}

/// Copies save folder `root` (if it holds anything) to
/// `backups/auto_<folder>_<unix time>`, keeping the newest AUTO_BACKUPS.
/// Not when the newest copy already has the same files: a save the game
/// can't load any more (it crashes at the title, say), started again and
/// again, would otherwise push every good copy out.
fn backup_save(root: &Path, backups: &Path) {
    fn copy(from: &Path, to: &Path) -> std::io::Result<u64> {
        let mut n = 0;
        fs::create_dir_all(to)?;
        for e in fs::read_dir(from)? {
            let e = e?;
            let p = e.path();
            if e.file_type()?.is_dir() {
                n += copy(&p, &to.join(e.file_name()))?;
            } else {
                fs::copy(&p, to.join(e.file_name()))?;
                n += 1;
            }
        }
        Ok(n)
    }
    fn has_files(p: &Path) -> bool {
        fs::read_dir(p)
            .map(|d| d.flatten().any(|e| e.path().is_file() || has_files(&e.path())))
            .unwrap_or(false)
    }
    if !has_files(root) {
        return;
    }
    let name = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "save".into());
    let prefix = format!("auto_{name}_");
    let mut stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let autos = || {
        let mut a: Vec<_> = fs::read_dir(backups)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
            .map(|e| e.path())
            .collect();
        a.sort();
        a
    };
    if let Some(newest) = autos().last()
        && same_tree(root, newest)
    {
        eprintln!("swrc: the save is as in its last copy ({}): no new copy", newest.display());
        return;
    }
    // The copies are kept by the time in their names: after a clock that ran
    // ahead was put right, this one still counts as the newest (as the
    // oldest it was removed at once).
    let stamp_of = |p: &PathBuf| p.file_name()?.to_str()?.strip_prefix(&prefix)?.split('-').next()?.parse::<u64>().ok();
    if let Some(last) = autos().iter().filter_map(stamp_of).max() {
        stamp = stamp.max(last + 1);
    }
    // A folder of its own (two copies in one second get `-1`, `-2`, ...):
    // a failed copy then never removes an earlier, whole one.
    let made = fs::create_dir_all(backups).and_then(|_| {
        (0..1000)
            .map(|n| backups.join(if n == 0 { format!("{prefix}{stamp}") } else { format!("{prefix}{stamp}-{n}") }))
            .find_map(|to| match fs::create_dir(&to) {
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => None,
                r => Some(r.map(|_| to)),
            })
            .unwrap_or_else(|| Err(std::io::Error::other("too many copies this second")))
    });
    let to = match made {
        Ok(to) => to,
        Err(e) => {
            eprintln!("swrc: could not back up the save in {}: {e}", backups.display());
            return;
        }
    };
    match copy(root, &to) {
        Ok(n) => eprintln!("swrc: save backed up ({n} files) to {}", to.display()),
        Err(e) => {
            eprintln!("swrc: could not back up the save to {}: {e}", to.display());
            // Half a copy would count as one of the copies kept.
            let _ = fs::remove_dir_all(&to);
            return;
        }
    }
    let mut autos = autos();
    while autos.len() > AUTO_BACKUPS {
        let old = autos.remove(0);
        let _ = fs::remove_dir_all(&old);
    }
}

/// Writes what was played (--capture-audio) as 48 kHz stereo WAVs: the
/// output that played the most at `path`, any others beside it (`.2.wav`, ...).
fn write_capture(system: &swrc_runtime::services::System, path: &Path) {
    for (i, samples) in system.captured_outputs().iter().enumerate() {
        let p = if i == 0 {
            path.to_path_buf()
        } else {
            path.with_extension(format!("{}.wav", i + 1))
        };
        write_wav(samples, &p);
    }
}

fn write_wav(samples: &[i16], path: &Path) {
    let mut wav = Vec::with_capacity(44 + samples.len() * 2);
    let data = (samples.len() * 2) as u32;
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    // PCM, stereo, 48 kHz, 16-bit.
    wav.extend_from_slice(&16u32.to_le_bytes());
    for v in [1u16, 2] {
        wav.extend_from_slice(&v.to_le_bytes());
    }
    for v in [48000u32, 48000 * 4] {
        wav.extend_from_slice(&v.to_le_bytes());
    }
    for v in [4u16, 16] {
        wav.extend_from_slice(&v.to_le_bytes());
    }
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data.to_le_bytes());
    for v in samples {
        wav.extend_from_slice(&v.to_le_bytes());
    }
    match std::fs::write(path, wav) {
        Ok(()) => eprintln!("swrc: wrote {} audio samples to {}", samples.len(), path.display()),
        Err(e) => eprintln!("swrc: could not write {}: {e}", path.display()),
    }
}

/// Machine-readable progress for the GUI (`SWRC_PROGRESS=1`): lines of
/// `@progress <phase> <done> <total>` on stderr, at most a few per second
/// per phase (always when a phase completes).
fn reporter() -> impl FnMut(&str, u64, u64) {
    let enabled = std::env::var_os("SWRC_PROGRESS").is_some();
    let mut last: HashMap<String, std::time::Instant> = HashMap::new();
    move |phase: &str, done: u64, total: u64| {
        if !enabled {
            return;
        }
        let now = std::time::Instant::now();
        let due = last.get(phase).is_none_or(|t| now.duration_since(*t).as_millis() >= 250);
        if due || done == total {
            last.insert(phase.to_string(), now);
            eprintln!("@progress {phase} {done} {total}");
        }
    }
}

/// `swrc remove-romfs-folder`: a prepared game's romfs folder, the
/// browsable copy of romfs.bin earlier versions left, removed. Only when
/// romfs.bin is there and reads as a RomFS (it is what the game runs from).
fn remove_romfs_folder(r: &RemoveRomfsFolder) -> Result<()> {
    let tree = r.game.join("romfs");
    let image = r.game.join("romfs.bin");
    match fs::symlink_metadata(&tree) {
        Ok(m) if m.is_dir() => {}
        Ok(_) => bail!("{} is not a folder (a link?): left alone", tree.display()),
        Err(_) => {
            println!("{} has no romfs folder: nothing to remove.", r.game.display());
            return Ok(());
        }
    }
    let mut f = File::open(&image).with_context(|| format!("{} is missing: the romfs folder is kept", image.display()))?;
    let files = RomFs::parse(&mut f)
        .and_then(|rom| rom.files(&mut f))
        .with_context(|| format!("{} doesn't read as a RomFS: the romfs folder is kept", image.display()))?;
    if files.is_empty() {
        bail!("{} lists no files: the romfs folder is kept", image.display());
    }
    let size = space::size_of(&tree);
    if r.dry_run {
        println!("Removing {} would free {}.", tree.display(), megabytes(size));
        return Ok(());
    }
    fs::remove_dir_all(&tree).with_context(|| format!("removing {}", tree.display()))?;
    println!("Removed {}: {} freed.", tree.display(), megabytes(size));
    Ok(())
}

/// `swrc old-code`: files an older Homeport built with the scheduler off
/// (swrc_recomp::oldsched), listed; with --fix built again at -O0.
fn old_code(o: &OldCode) -> Result<()> {
    use swrc_recomp::oldsched;
    let found = oldsched::scan(&o.game);
    if found.is_empty() {
        println!("{}: no files built with the scheduler off (as far as its prepare.log says).", o.game.display());
        return Ok(());
    }
    for s in &found {
        println!("{}: {} file{} built with the scheduler off: {}", s.dir.display(), s.files.len(), if s.files.len() == 1 { "" } else { "s" }, s.files.join(", "));
        if !s.rebuildable {
            println!("  its build files are gone: prepare the game again to fix it");
        }
    }
    if !o.fix {
        return Ok(());
    }
    if found.iter().any(|s| !s.rebuildable) {
        bail!("can't rebuild only those files: prepare the game again");
    }
    for s in &found {
        build(&Build { recomp: s.dir.clone(), out: None, opt: 2, at_o0: s.files.clone() })?;
    }
    Ok(())
}

/// `swrc remove-build-files`: the build files of a prepared game's recomp
/// folders (swrc_recomp::tidy), removed. Never fails a Prepare: what can't
/// be removed is only named.
fn remove_build_files(r: &RemoveBuildFiles) {
    use swrc_recomp::tidy;
    if r.dry_run {
        let files = if r.all { tidy::build_files_all(&r.game) } else { tidy::build_files(&r.game) };
        let size: u64 = files.iter().map(|(_, n)| n).sum();
        println!("Removing {} build files of {} would free {}.", files.len(), r.game.display(), megabytes(size));
        return;
    }
    let done = if r.all { tidy::remove_build_files_all(&r.game) } else { tidy::remove_build_files(&r.game) };
    if done.files == 0 && done.failed.is_empty() {
        println!("{} has no build files left: nothing to remove.", r.game.display());
    } else {
        println!(
            "Removed {} build files: {} freed (playing doesn't need them; preparing again makes them anew).",
            done.files,
            megabytes(done.bytes)
        );
    }
    let kept = if r.all { 0 } else { tidy::kept_size(&r.game) };
    if kept > 0 {
        println!(
            "Kept the compiled code ({}), so preparing again after adding or removing a code patch compiles only what changed (remove-build-files --all removes it too).",
            megabytes(kept)
        );
    }
    for (p, e) in done.failed.iter().take(5) {
        eprintln!("warning: could not remove {}: {e}", p.display());
    }
    if done.failed.len() > 5 {
        eprintln!("warning: {} more could not be removed", done.failed.len() - 5);
    }
}

fn megabytes(bytes: u64) -> String {
    match bytes {
        b if b >= 1 << 30 => format!("{:.1} GB", b as f64 / (1u64 << 30) as f64),
        b if b >= 1 << 20 => format!("{:.0} MB", b as f64 / (1u64 << 20) as f64),
        b => format!("{} KB", b.div_ceil(1024)),
    }
}

/// 9302801 -> "9,302,801".
fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// System data archives holding the shared fonts (program IDs 0x810-0x814).
const FONT_ARCHIVES: std::ops::RangeInclusive<u64> = 0x0100_0000_0000_0810..=0x0100_0000_0000_0814;

/// System data archives games open by data ID (OpenDataStorageByDataId),
/// kept as RomFS images in `<fonts>/sysdata/<id>.romfs`: the bad-word lists
/// (NgWord, NgWord2: Animal Crossing 1.0.0 opens NgWord2 at start), the Mii
/// models and textures (Mario Golf: Super Rush opens them after its movie) and the
/// time zone database.
const SYSTEM_DATA: [u64; 4] = [0x0100_0000_0000_0802, 0x0100_0000_0000_0806, 0x0100_0000_0000_080E, 0x0100_0000_0000_0823];

/// Copies the .bfttf files out of the firmware's font archives, and the
/// system data archives in SYSTEM_DATA.
/// Its errors start with words Homeport tells apart (errors::classify, for
/// the player and for game stats): "no console firmware", "none of the
/// firmware's files open", "the firmware needs newer keys", "can't open the
/// firmware's files", "no font archives", "can't read the firmware's",
/// "couldn't write the fonts", "can't read the keys file".
///
/// Everything is written into `<out>/.fonts-partial-<process>` first and moved into
/// place at the end, `sysdata` last: a Prepare that was stopped half way
/// leaves no cut-off font behind, and `sysdata` (which Homeport takes as
/// "the fonts are complete") appears only once all of it is there.
fn fonts(f: &Fonts) -> Result<()> {
    let done = fonts_from_firmware(f);
    if done.is_err() {
        let _ = fs::remove_dir_all(fonts_partial(f));
    }
    done
}

/// This run's own partial folder (two runs at once don't share one).
fn fonts_partial(f: &Fonts) -> PathBuf {
    f.out.join(format!(".fonts-partial-{}", std::process::id()))
}

/// The keys for opening the firmware: the chosen prod.keys, with what it
/// lacks taken from the prod.keys an emulator keeps beside that firmware
/// (Ryujinx's system/prod.keys next to bis/, a yuzu-family emulator's
/// keys/prod.keys next to nand/). The emulator's own keys open its
/// firmware; the chosen file may be older (game stats, 0.4.14: Linux PCs
/// whose game opened with their keys, but the fonts step said "keys").
fn firmware_keys(keys: &Path, firmware: &Path) -> Result<KeySet> {
    let mut set = KeySet::from_prod_file(keys).with_context(|| format!("can't read the keys file {}", keys.display()))?;
    // And hactool's own place for them (~/.switch), where dumping tools put them too.
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(|h| PathBuf::from(h).join(".switch").join("prod.keys"));
    for other in keys_beside(firmware).into_iter().chain(home.filter(|p| p.is_file())) {
        if same_file(&other, keys) {
            continue;
        }
        if let Ok(more) = KeySet::from_prod_file(&other) {
            println!("Also using the keys beside the firmware: {}", other.display());
            set.fill_missing(&more);
        }
    }
    Ok(set)
}

/// prod.keys files in the folders an emulator keeps them in, beside
/// `firmware` or up to five folders above it.
fn keys_beside(firmware: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = Vec::new();
    for dir in firmware.ancestors().take(6) {
        for sub in ["keys", "system", ""] {
            let p = dir.join(sub).join("prod.keys");
            if p.is_file() && !found.iter().any(|f| same_file(f, &p)) {
                found.push(p);
            }
        }
    }
    found
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

fn fonts_from_firmware(f: &Fonts) -> Result<()> {
    let keys = firmware_keys(&f.keys, &f.firmware)?;
    let write = |what: &Path| format!("couldn't write the fonts: {}", what.display());
    let no_firmware = || format!("no console firmware: can't read the folder {}", f.firmware.display());
    fs::create_dir_all(&f.out).with_context(|| write(&f.out))?;
    let partial = fonts_partial(f);
    // Left by a Prepare that was stopped (or by an older Homeport); one
    // that may still be another run's (under an hour old) stays.
    for leftover in fs::read_dir(&f.out).into_iter().flatten().flatten() {
        let name = leftover.file_name().to_string_lossy().into_owned();
        let old = leftover.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_none_or(|age| age.as_secs() > 3600);
        if (name.starts_with(".fonts-partial") || name.starts_with(".archive-")) && (old || leftover.path() == partial) {
            let _ = fs::remove_dir_all(leftover.path());
        }
    }
    let files = firmware_files(&f.firmware).with_context(no_firmware)?;
    fs::create_dir_all(partial.join("sysdata")).with_context(|| write(&partial))?;
    let mut found = Vec::new();
    let (mut opened, mut newer_keys, mut closed) = (0, 0, Vec::new());
    for file_path in &files {
        let mut file = match File::open(file_path) {
            Ok(file) => file,
            Err(e) => {
                closed.push(format!("{}: {e}", file_path.display()));
                continue;
            }
        };
        let len = match file.metadata() {
            Ok(m) => m.len(),
            Err(e) => {
                closed.push(format!("{}: {e}", file_path.display()));
                continue;
            }
        };
        let nca = match Nca::parse(&mut file, 0, len, &keys, None) {
            Ok(nca) => nca,
            // header_key works for every firmware: a missing key here is a
            // key area key of a newer key generation than prod.keys has.
            Err(swrc_formats::Error::MissingKey(name)) if name != "header_key" => {
                newer_keys += 1;
                continue;
            }
            Err(_) => continue,
        };
        opened += 1;
        let wanted = SYSTEM_DATA.contains(&nca.program_id);
        if !FONT_ARCHIVES.contains(&nca.program_id) && !wanted {
            continue;
        }
        let Some(ri) = nca.sections.iter().position(|s| s.fs_type == 0 && s.hash_type == 3) else {
            continue;
        };
        let unreadable = || format!("can't read the firmware's archive {:016x} ({})", nca.program_id, file_path.display());
        let (off, size) = nca.romfs_region(ri).with_context(unreadable)?;
        let sr = nca.section_reader(&mut file, ri).with_context(unreadable)?;
        let mut sub = SubReader::new(sr, off, size).with_context(unreadable)?;
        if wanted {
            let out = partial.join("sysdata").join(format!("{:016x}.romfs", nca.program_id));
            let mut to = File::create(&out).with_context(|| write(&out))?;
            copy_from_firmware(&mut sub, &mut to).map_err(|(e, reading)| anyhow::Error::new(e).context(if reading { unreadable() } else { write(&out) }))?;
            to.sync_all().with_context(|| write(&out))?;
            println!("System data {:016x} -> {}", nca.program_id, f.out.join("sysdata").join(out.file_name().unwrap()).display());
            continue;
        }
        let rom = RomFs::parse(&mut sub).with_context(unreadable)?;
        // The archive's files, read into memory (a few MB): its .bfttf
        // files go straight to the partial folder.
        for (path, data) in rom.read_with_ext(&mut sub, "bfttf").with_context(unreadable)? {
            let Some(name) = path.file_name().map(|n| n.to_owned()) else { continue };
            let out = partial.join(&name);
            fs::write(&out, &data).with_context(|| write(&out))?;
            found.push(name.to_string_lossy().into_owned());
        }
    }
    if files.is_empty() {
        let _ = fs::remove_dir_all(&partial);
        let zipped = zipped_firmware(&f.firmware);
        bail!(
            "no console firmware in {}: it has no firmware files (.nca){}",
            f.firmware.display(),
            if zipped { "; it has a .zip: unzip the firmware first, or install it in your emulator" } else { "" }
        );
    }
    let finish_empty = |message: String| -> Result<()> {
        let _ = fs::remove_dir_all(&partial);
        bail!(message)
    };
    if found.is_empty() {
        let n = files.len();
        let at = f.firmware.display();
        if opened == 0 && closed.len() == n {
            return finish_empty(format!("can't open the firmware's files ({n} in {at}): {}", closed[0]));
        }
        if newer_keys > 0 {
            return finish_empty(format!(
                "the firmware needs newer keys: {newer_keys} of its {n} files in {at} need keys that prod.keys doesn't have (the firmware is newer than the keys)"
            ));
        }
        if opened == 0 {
            return finish_empty(format!("none of the firmware's files open with these keys ({n} in {at}): the firmware is perhaps newer than prod.keys"));
        }
        if !closed.is_empty() {
            return finish_empty(format!("can't open the firmware's files ({} of {n} in {at}): {}", closed.len(), closed[0]));
        }
        return finish_empty(format!("no font archives found in {at} (is it a firmware folder, and are these the matching keys?)"));
    }
    // All there: into place, sysdata last.
    found.sort();
    found.dedup();
    for name in &found {
        let to = f.out.join(name);
        replace_file(&partial.join(name), &to).with_context(|| write(&to))?;
    }
    let sysdata = f.out.join("sysdata");
    if sysdata.exists() {
        make_writable(&sysdata);
        fs::remove_dir_all(&sysdata).with_context(|| write(&sysdata))?;
    }
    fs::rename(partial.join("sysdata"), &sysdata).with_context(|| write(&sysdata))?;
    let _ = fs::remove_dir_all(&partial);
    println!("Extracted {} shared fonts to {}:", found.len(), f.out.display());
    for name in &found {
        println!("  {name}");
    }
    Ok(())
}

/// `swrc check-fonts`: the firmware's font archive opens with the keys
/// (headers only). Its error says what `fonts` would, in the same words.
fn check_fonts(f: &CheckFonts) -> Result<()> {
    let keys = firmware_keys(&f.keys, &f.firmware)?;
    let files = firmware_files(&f.firmware).with_context(|| format!("no console firmware: can't read the folder {}", f.firmware.display()))?;
    if files.is_empty() {
        bail!("no console firmware in {}: it has no firmware files (.nca)", f.firmware.display());
    }
    let (mut opened, mut newer_keys, mut fonts) = (0, 0, 0);
    for p in &files {
        let Ok(mut file) = File::open(p) else { continue };
        let Ok(len) = file.metadata().map(|m| m.len()) else { continue };
        match Nca::parse(&mut file, 0, len, &keys, None) {
            Ok(n) => {
                opened += 1;
                if FONT_ARCHIVES.contains(&n.program_id) {
                    fonts += 1;
                }
            }
            Err(swrc_formats::Error::MissingKey(name)) if name != "header_key" => newer_keys += 1,
            Err(_) => {}
        }
    }
    let n = files.len();
    if fonts > 0 {
        println!("fonts: ready ({fonts} font archive(s) of {n} firmware files open)");
        return Ok(());
    }
    if newer_keys > 0 {
        bail!("the firmware needs newer keys: {newer_keys} of its {n} files need keys that prod.keys doesn't have (the firmware is newer than the keys)");
    }
    if opened == 0 {
        bail!("none of the firmware's files open with these keys ({n} files): the firmware is perhaps newer than prod.keys");
    }
    bail!("no font archives found ({n} files: is it a firmware folder, and are these the matching keys?)")
}

/// The firmware's content files under `dir`: "<id>.nca" files, or folders
/// "<id>.nca" holding "00" (how emulators keep them). Looked for a few
/// levels down too: a console's NAND keeps them in "registered/000000XX/",
/// and a player may choose the emulator's "nand" or "system" folder.
fn firmware_files(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    fn walk(dir: &Path, depth: u32, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
        let mut entries: Vec<_> = fs::read_dir(dir)?.collect::<std::io::Result<Vec<_>>>()?;
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let path = e.path();
            let is_dir = path.is_dir();
            if path.to_string_lossy().to_ascii_lowercase().ends_with(".nca") {
                out.push(if is_dir { path.join("00") } else { path });
            } else if is_dir && depth > 0 {
                // A folder further down that can't be read isn't the
                // firmware's (the top one must be readable).
                let _ = walk(&path, depth - 1, out);
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(dir, 4, &mut out)?;
    Ok(out)
}

/// Whether `dir` holds a .zip (firmware downloaded but not unzipped).
fn zipped_firmware(dir: &Path) -> bool {
    fs::read_dir(dir).into_iter().flatten().flatten().any(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("zip")))
}

/// Moves `from` over `to`, also when `to` is read-only (fonts copied from a
/// read-only folder by an earlier Homeport keep that).
fn replace_file(from: &Path, to: &Path) -> std::io::Result<()> {
    if to.exists() {
        make_writable(to);
        if fs::rename(from, to).is_ok() {
            return Ok(());
        }
        fs::remove_file(to)?;
    }
    fs::rename(from, to)
}

/// Clears read-only on `path` and everything in it (best effort).
fn make_writable(path: &Path) {
    if let Ok(m) = fs::symlink_metadata(path) {
        if m.is_dir() {
            for e in fs::read_dir(path).into_iter().flatten().flatten() {
                make_writable(&e.path());
            }
        }
        let mut p = m.permissions();
        if p.readonly() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                p.set_mode(p.mode() | 0o200);
            }
            #[cfg(not(unix))]
            #[allow(clippy::permissions_set_readonly_false)]
            p.set_readonly(false);
            let _ = fs::set_permissions(path, p);
        }
    }
}

/// Copies `from` to `to`; an error says whether it was reading (true) or
/// writing.
fn copy_from_firmware(from: &mut impl Read, to: &mut impl Write) -> std::result::Result<(), (std::io::Error, bool)> {
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = match from.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err((e, true)),
        };
        to.write_all(&buf[..n]).map_err(|e| (e, false))?;
    }
}

fn build(b: &Build) -> Result<()> {
    if b.at_o0.is_empty() {
        return build_modules(b);
    }
    // Only those files: each must be one of the game's, with its C code.
    let files: Vec<String> = b.at_o0.iter().map(|f| f.trim().to_string()).filter(|f| !f.is_empty()).collect();
    for f in &files {
        if !(f.starts_with("swrc_funcs_") && f.ends_with(".c")) || f.contains(['/', '\\']) {
            bail!("--at-o0 takes the game's swrc_funcs_<n>.c files, not {f}");
        }
        if !b.recomp.join(f).is_file() {
            bail!("{f} is not in {}: its C code is gone (prepare the game again instead)", b.recomp.display());
        }
    }
    // The old objects are kept aside until the new module is linked, and
    // come back if anything fails: the folder then still matches the module
    // that was there (which a failed link leaves in place).
    let ext = if cfg!(windows) { "obj" } else { "o" };
    let kept: Vec<(PathBuf, PathBuf)> = files
        .iter()
        .map(|f| {
            let obj = b.recomp.join(f).with_extension(ext);
            let aside = b.recomp.join(f).with_extension(format!("before-o0.{ext}"));
            (obj, aside)
        })
        .filter(|(obj, _)| obj.is_file())
        .collect();
    for (obj, aside) in &kept {
        fs::rename(obj, aside).with_context(|| format!("keeping {} aside", obj.display()))?;
    }
    let light_before = fs::read(b.recomp.join(swrc_recomp::compile::LIGHT_LIST)).ok();
    swrc_recomp::compile::set_at_o0(&files);
    println!("Compiling {} file{} again without optimisation, then linking: {}", files.len(), if files.len() == 1 { "" } else { "s" }, files.join(", "));
    let result = build_modules(b);
    swrc_recomp::compile::set_at_o0(&[]);
    match &result {
        Ok(()) => {
            for (_, aside) in &kept {
                let _ = fs::remove_file(aside);
            }
            // Named O0 in the list of lighter files, also when an -O0 object
            // of an earlier run came back from the cache (nothing compiled).
            let list = b.recomp.join(swrc_recomp::compile::LIGHT_LIST);
            let text = fs::read_to_string(&list).unwrap_or_default();
            let mut lines: Vec<String> = text.lines().filter(|l| !files.iter().any(|f| l.split('\t').next() == Some(f.as_str()))).map(String::from).collect();
            lines.extend(files.iter().map(|f| format!("{f}\tO0")));
            lines.sort();
            let _ = fs::write(&list, lines.iter().map(|l| format!("{l}\n")).collect::<String>());
            println!("Done: {} file{} rebuilt at -O0.", files.len(), if files.len() == 1 { "" } else { "s" });
        }
        Err(_) => {
            for (obj, aside) in &kept {
                let _ = fs::remove_file(obj);
                let _ = fs::rename(aside, obj);
            }
            // And the list of lighter files: it named them O0 as soon as they
            // compiled, but the objects in use are the old ones again.
            let list = b.recomp.join(swrc_recomp::compile::LIGHT_LIST);
            match &light_before {
                Some(text) => {
                    let _ = fs::write(&list, text);
                }
                None => {
                    let _ = fs::remove_file(&list);
                }
            }
            println!("Not rebuilt: the game stays as it was.");
        }
    }
    result
}

fn build_modules(b: &Build) -> Result<()> {
    use swrc_recomp::compile;
    let out = b.out.clone().unwrap_or_else(|| b.recomp.join(compile::module_file_name("game")));
    let sources = compile::module_sources(&b.recomp)?;
    let bytes: u64 = sources.iter().filter_map(|s| fs::metadata(b.recomp.join(s)).ok()).map(|m| m.len()).sum();
    println!(
        "Compiling {} C files ({}) with the host C compiler, all CPU cores at once...",
        thousands(sources.len() as u64),
        megabytes(bytes)
    );
    let started = std::time::Instant::now();
    let mut report = reporter();
    let reuse = compile::build_with(&b.recomp, &sources, &out, compile::Kind::SharedLibrary, b.opt, &mut report)?;
    say_reuse(&reuse);
    let size = fs::metadata(&out).map(|m| m.len()).unwrap_or(0);
    println!("Built {} ({}) in {:.0}s.", out.display(), megabytes(size), started.elapsed().as_secs_f64());
    // The code of the modules the program loads itself, in a module of its
    // own beside it (game_late), which the runtime loads too.
    if let Some(late) = compile::late_sources(&b.recomp) {
        let out = out.with_file_name(compile::module_file_name("game_late"));
        let started = std::time::Instant::now();
        println!("Compiling {} C files of the modules the game loads itself...", thousands(late.len() as u64));
        // Built for size past 4 GB of C: a Windows module can't pass 2 GB
        // (Smash's fighter scripts and their landing pads: 2.2 GB at /O2).
        let late_bytes: u64 = late.iter().filter_map(|s| fs::metadata(b.recomp.join(s)).ok()).map(|m| m.len()).sum();
        let opt = match std::env::var("SWRC_LATE_OPT").ok().and_then(|v| v.parse().ok()) {
            Some(o) => o,
            None if late_bytes > 4 << 30 => b.opt.min(1),
            None => b.opt,
        };
        // No unwind tables on Linux: a module's code and data must fit in
        // 2 GB there too, and the tables were 15% of it (Smash's came to
        // just over; nothing unwinds through the generated code).
        let reuse = compile::build_with_flags(&b.recomp, &late, &out, compile::Kind::SharedLibrary, opt, &["-fno-asynchronous-unwind-tables"], &mut report)?;
        say_reuse(&reuse);
        let size = fs::metadata(&out).map(|m| m.len()).unwrap_or(0);
        println!("Built {} ({}) in {:.0}s.", out.display(), megabytes(size), started.elapsed().as_secs_f64());
    }
    // Files a busy PC (or their size) left with less optimisation, from
    // this build or an earlier one whose objects are still used.
    let light = compile::read_light_list(&b.recomp);
    if !light.is_empty() {
        println!("{}", compile::light_summary(&light));
    }
    Ok(())
}

/// How much of a build was done before (incremental builds): said only
/// when something was.
fn say_reuse(r: &swrc_recomp::compile::Reuse) {
    if r.reused + r.restored == 0 {
        return;
    }
    let mut words = format!(
        "Compiled {} of {} C files; the other {} were unchanged since the last Prepare",
        thousands(r.compiled as u64),
        thousands(r.total() as u64),
        thousands((r.reused + r.restored) as u64)
    );
    if r.restored > 0 {
        words += &format!(" ({} of them from before a code patch changed them)", thousands(r.restored as u64));
    }
    println!("{words}.");
}

/// Choose a save for `who`, in the game window: the game folder's
/// saves.json (as Homeport writes it) with each save's picture. Shown are
/// the saves this profile plays, and those nobody (still shown) is
/// recorded on (from before profiles, or whose players were deleted). In
/// games several people play on one console (`multi`: Animal Crossing's
/// island) "Move in to another island" lists the others', so a profile can
/// move in. Y renames a save, X deletes one (its files move to
/// save_backups/), B goes back to Who's playing? (None). Records the choice
/// (the profile as one of the save's players, and a new save) there;
/// returns the save folder and where the exit picture goes.
fn choose_save(game: &Path, title: &str, who: &swrc_profiles::Uid, multi: bool, profiles: &swrc_profiles::Store) -> Result<Option<(PathBuf, PathBuf)>> {
    let path = game.join("saves.json");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let text = |s: &serde_json::Value, k: &str| s.get(k).and_then(|x| x.as_str()).unwrap_or_default().to_owned();
    let num = |s: &serde_json::Value, k: &str| s.get(k).and_then(|x| x.as_u64()).unwrap_or(0);
    let load = || -> Result<serde_json::Value> {
        // There but unreadable: not taken for a game without saves, whose new
        // list would replace this one.
        let text = swrc_profiles::read_text(&path).with_context(|| format!("the game's list of saves can't be read just now: {}", path.display()))?;
        let list = text.as_deref().and_then(|t| serde_json::from_str::<serde_json::Value>(t).ok()).filter(serde_json::Value::is_object);
        if list.is_none() && text.as_deref().is_some_and(|t| !t.trim().is_empty()) {
            let _ = fs::copy(&path, game.join(format!("saves.json.damaged-{now}")));
        }
        Ok(list.unwrap_or_else(|| {
            serde_json::json!({ "current": "1", "slots": [{ "id": "1", "name": "Main save", "dir": "save", "created": 0, "last_played": 0, "play_secs": 0, "uid": "", "device": "" }] })
        }))
    };
    let who_name = profiles.get(who).map(|p| p.name.clone()).unwrap_or_default();
    let kind = if multi { "Island" } else { "Save" };
    // The list being shown: this profile's, or (moving in) the others'.
    let mut moving_in = false;
    let mut note = String::new();
    let (mut v, chosen) = loop {
        let v = load()?;
        let current = text(&v, "current");
        let slots: Vec<serde_json::Value> = v.get("slots").and_then(|s| s.as_array()).cloned().unwrap_or_default();
        let (mine, others) = slots_for(&slots, who, profiles);
        let order = if moving_in { &others } else { &mine };
        let mut cards = Vec::new();
        for s in order {
            let id = text(s, "id");
            let played = num(s, "last_played").max(num(s, "opened"));
            let saved = num(s, "saved_at");
            let mut lines = Vec::new();
            let players: Vec<String> = swrc_profiles::slot_players(s)
                .iter()
                .filter_map(|p| profiles.get(p).filter(|p| !p.hidden).map(|p| p.name.clone()))
                .collect();
            if !players.is_empty() {
                lines.push(if moving_in {
                    format!("Lives here: {}", players.join(", "))
                } else {
                    format!("Players: {}", players.join(", "))
                });
            }
            if saved > 0 {
                lines.push(format!("Saved in game: {}", swrc_runtime::saveinfo::date_text(saved)));
            }
            if played == 0 {
                lines.push("Not played yet".to_owned());
            } else {
                let on = text(s, "device");
                let when = swrc_runtime::saveinfo::date_text(played);
                lines.push(if on.is_empty() {
                    format!("Last played: {when}")
                } else {
                    format!("Last played: {when}, on {on}")
                });
                let secs = num(s, "play_secs");
                if secs >= 60 {
                    lines.push(format!("Play time: {} h {} min", secs / 3600, secs % 3600 / 60));
                }
            }
            // Its picture: where the game last saved, else where it was left.
            let thumbs = game.join("save_thumbs");
            let thumb = read_bmp_rgb(&thumbs.join(format!("{id}_saved.bmp"))).or_else(|| read_png_rgb(&thumbs.join(format!("{id}.png"))));
            cards.push(swrc_runtime::savepicker::Card {
                id: id.clone(),
                name: text(s, "name"),
                lines,
                thumb,
                last: id == current,
            });
        }
        // Selected first: the save played last here if it's in the list,
        // else this profile's latest.
        if !cards.iter().any(|c| c.last)
            && let Some(c) = cards.first_mut()
        {
            c.last = true;
        }
        let what = if multi { "an island" } else { "a save" };
        let opts = if moving_in {
            swrc_runtime::savepicker::Options {
                heading: format!("{who_name}: move in to an island"),
                new_label: "New island".into(),
                new_line: "Start an island of your own instead".into(),
                back: true,
                ..Default::default()
            }
        } else {
            swrc_runtime::savepicker::Options {
                heading: if note.is_empty() {
                    format!("{who_name}: choose {what}")
                } else {
                    note.clone()
                },
                new_label: format!("New {}", kind.to_lowercase()),
                new_line: "Start the game from the beginning (your other saves stay)".into(),
                extra: (multi && !others.is_empty())
                    .then(|| ("Move in to another island".to_string(), "Live on an island another profile started".to_string())),
                back: true,
                rename: true,
                delete: true,
                delete_note: "Its files are kept in the game's save_backups folder.".into(),
            }
        };
        note.clear();
        use swrc_runtime::savepicker::Choice;
        match swrc_runtime::savepicker::ask_opts(opts, title, cards) {
            Choice::Save(id) => break (v, id),
            Choice::Extra => moving_in = true,
            Choice::Back if moving_in => moving_in = false,
            Choice::Back => return Ok(None),
            Choice::Rename(id) => {
                let old = slots.iter().find(|s| text(s, "id") == id).map(|s| text(s, "name")).unwrap_or_default();
                if let Some(name) = ask_name(&format!("Rename {old}"), &old, 32) {
                    let name = swrc_profiles::clean_name(&name);
                    // Changed as the list is now (Homeport's sync helper may
                    // have written it while the name was typed).
                    let _lock = swrc_profiles::FileLock::acquire(&path, swrc_profiles::LOCK_WAIT);
                    let mut v = load()?;
                    if !name.is_empty()
                        && let Some(s) = v
                            .get_mut("slots")
                            .and_then(|s| s.as_array_mut())
                            .and_then(|a| a.iter_mut().find(|s| s.get("id").and_then(|x| x.as_str()) == Some(id.as_str())))
                    {
                        if s.get("name").and_then(|x| x.as_str()) != Some(name.as_str()) {
                            // When: sync takes the latest rename to the other computers.
                            let before = s.get("renamed").and_then(|x| x.as_u64()).unwrap_or(0);
                            s["renamed"] = swrc_profiles::rename_stamp(before).into();
                        }
                        s["name"] = name.into();
                        swrc_profiles::write_atomic(&path, v.to_string().as_bytes())?;
                    }
                }
            }
            Choice::Delete(id) => match {
                let _lock = swrc_profiles::FileLock::acquire(&path, swrc_profiles::LOCK_WAIT);
                remove_slot(game, &path, load()?, &id)
            } {
                Ok(name) => note = format!("Deleted {name}. {who_name}: choose {what}"),
                Err(e) => note = e,
            },
            Choice::New => {
                let mut v = v;
                // Always a slot of its own: nothing else is overwritten.
                let id = (1..)
                    .map(|n: u32| n.to_string())
                    .find(|id| !slots.iter().any(|s| text(s, "id") == *id) && !game.join("saves").join(id).exists())
                    .unwrap();
                let uid: String = {
                    use std::hash::{BuildHasher, Hasher};
                    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
                    h.write_u64(now);
                    format!("{:016x}", h.finish())
                };
                let n = (slots.len() + 1..)
                    .find(|n| !slots.iter().any(|s| text(s, "name") == format!("{kind} {n}")))
                    .unwrap();
                let dir = format!("saves/{id}");
                fs::create_dir_all(game.join(&dir))?;
                let mut all = slots.clone();
                all.push(serde_json::json!({ "id": id, "name": format!("{kind} {n}"), "dir": dir, "created": now, "last_played": 0, "play_secs": 0, "uid": uid, "device": "", "players": [] }));
                v["slots"] = all.into();
                break (v, id);
            }
        }
    };
    // Written over the list as it is now: a new save made here is added to
    // it, nothing else of this (older) copy is kept.
    let lock = swrc_profiles::FileLock::acquire(&path, swrc_profiles::LOCK_WAIT);
    {
        let mut fresh = load()?;
        let have: Vec<String> = fresh.get("slots").and_then(|s| s.as_array()).into_iter().flatten().map(|s| text(s, "id")).collect();
        let new: Vec<serde_json::Value> = v
            .get("slots")
            .and_then(|s| s.as_array())
            .into_iter()
            .flatten()
            .filter(|s| !have.contains(&text(s, "id")))
            .cloned()
            .collect();
        if let Some(list) = fresh.get_mut("slots").and_then(|s| s.as_array_mut()) {
            list.extend(new);
            v = fresh;
        }
    }
    v["current"] = chosen.clone().into();
    // The profile plays this save from now on.
    if let Some(s) = v
        .get_mut("slots")
        .and_then(|s| s.as_array_mut())
        .and_then(|a| a.iter_mut().find(|s| s.get("id").and_then(|x| x.as_str()) == Some(chosen.as_str())))
    {
        swrc_profiles::add_player(s, who);
    }
    swrc_profiles::write_atomic(&path, v.to_string().as_bytes())?;
    drop(lock);
    // In-game saves are recorded on this save (time and picture).
    swrc_runtime::saveinfo::set_slot(path.clone(), chosen.clone(), game.join("save_thumbs"));
    // A save with progress: on past the opening to it (A at the title), in
    // the games whose opening that is measured for.
    let progress = |s: &serde_json::Value| num(s, "last_played") > 0 || num(s, "saved_at") > 0;
    let title = fs::read_to_string(game.join("meta.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|m| m.get("title_id").and_then(|t| t.as_str()).and_then(|t| u64::from_str_radix(t, 16).ok()))
        .unwrap_or(0);
    if swrc_runtime::quirks::auto_continue(title)
        && v.get("slots")
            .and_then(|s| s.as_array())
            .is_some_and(|all| all.iter().any(|s| text(s, "id") == chosen && progress(s)))
    {
        swrc_runtime::input::arm_auto_continue();
    }
    let all: Vec<serde_json::Value> = v.get("slots").and_then(|s| s.as_array()).cloned().unwrap_or_default();
    let dir = all
        .iter()
        .find(|s| text(s, "id") == chosen)
        .map(|s| text(s, "dir"))
        .filter(|d| !d.is_empty() && !d.contains(".."))
        .unwrap_or_else(|| "save".into());
    let _ = fs::create_dir_all(game.join("save_thumbs"));
    Ok(Some((game.join(dir), game.join("save_thumbs").join(format!("{chosen}_exit.bmp")))))
}

/// Deletes save `id` as Homeport's Choose a save does: its files move to
/// save_backups/ (nothing is lost), it leaves saves.json, and its shared
/// id is recorded as removed so sync doesn't bring it back here. A game
/// keeps at least one save. Returns its name.
fn remove_slot(game: &Path, path: &Path, mut v: serde_json::Value, id: &str) -> std::result::Result<String, String> {
    let text = |s: &serde_json::Value, k: &str| s.get(k).and_then(|x| x.as_str()).unwrap_or_default().to_owned();
    let slots: Vec<serde_json::Value> = v.get("slots").and_then(|s| s.as_array()).cloned().unwrap_or_default();
    if slots.len() <= 1 {
        return Err("A game keeps at least one save.".into());
    }
    let slot = slots.iter().find(|s| text(s, "id") == id).ok_or("No such save.")?;
    let name = text(slot, "name");
    let dir = text(slot, "dir");
    let src = game.join(&dir);
    if !dir.is_empty() && !dir.contains("..") && src.exists() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let safe: String = name.chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).collect();
        let to = game.join("save_backups").join(format!("removed_{safe}_{now}"));
        fs::create_dir_all(game.join("save_backups")).map_err(|e| e.to_string())?;
        fs::rename(&src, &to).map_err(|e| format!("Could not set the save aside: {e}"))?;
    }
    let _ = fs::remove_file(game.join("save_thumbs").join(format!("{id}.png")));
    let uid = text(slot, "uid");
    let mut removed: Vec<serde_json::Value> = v.get("removed").and_then(|r| r.as_array()).cloned().unwrap_or_default();
    if !uid.is_empty() && !removed.iter().any(|r| r.as_str() == Some(uid.as_str())) {
        removed.push(uid.into());
    }
    let left: Vec<serde_json::Value> = slots.into_iter().filter(|s| text(s, "id") != id).collect();
    if text(&v, "current") == id {
        v["current"] = text(&left[0], "id").into();
    }
    v["slots"] = left.into();
    v["removed"] = removed.into();
    swrc_profiles::write_atomic(path, v.to_string().as_bytes()).map_err(|e| e.to_string())?;
    Ok(name)
}

/// Asks for a name with the game window's keyboard (typed, or picked with
/// a controller); None if cancelled or there is no window.
fn ask_name(header: &str, initial: &str, max_len: usize) -> Option<String> {
    let (tx, rx) = std::sync::mpsc::channel();
    let prompt = swrc_runtime::swkbd::Prompt {
        header: header.to_owned(),
        guide: "Name".to_owned(),
        initial: initial.to_owned(),
        min_len: 1,
        max_len,
        ..Default::default()
    };
    match swrc_runtime::swkbd::ask(
        prompt,
        Box::new(move |t| {
            let _ = tx.send(t);
        }),
    ) {
        Ok(()) => rx.recv().ok().flatten().filter(|t| !t.trim().is_empty()),
        Err(reply) => {
            reply(None);
            None
        }
    }
}

/// The saves shown to profile `who`: its own and those no shown profile is
/// recorded on (from before profiles, or whose players were deleted); then
/// the others' (moving in, in `multi` games). Most recently played first.
fn slots_for<'a>(
    slots: &'a [serde_json::Value],
    who: &swrc_profiles::Uid,
    profiles: &swrc_profiles::Store,
) -> (Vec<&'a serde_json::Value>, Vec<&'a serde_json::Value>) {
    let played = |s: &serde_json::Value| ["last_played", "opened"].iter().filter_map(|k| s.get(k).and_then(|x| x.as_u64())).max().unwrap_or(0);
    let shown = |s: &serde_json::Value| {
        let players: Vec<swrc_profiles::Uid> = swrc_profiles::slot_players(s)
            .into_iter()
            .filter(|p| p == who || profiles.get(p).is_some_and(|p| !p.hidden))
            .collect();
        swrc_profiles::shown_to(&players, who)
    };
    let (mut mine, mut others): (Vec<&serde_json::Value>, Vec<&serde_json::Value>) = slots.iter().partition(|s| shown(s));
    mine.sort_by_key(|s| std::cmp::Reverse(played(s)));
    others.sort_by_key(|s| std::cmp::Reverse(played(s)));
    (mine, others)
}

/// Who plays: one of Homeport's profiles (see swrc_profiles), asked in the
/// window ("Who's playing?") when there are several, the game is played by
/// several people on one console (`multi`), or the player came back from
/// Choose a save (`ask` forced). Add a profile asks for the new one's
/// name; Y renames a profile, X deletes one (hidden, so sync doesn't bring
/// it back; its saves stay). SWRC_USERS=n makes sure there are n profiles
/// (tests; the missing ones get the ids players had before profiles);
/// SWRC_USER=k plays as the k-th.
fn choose_profile(store: &mut swrc_profiles::Store, title: &str, ask: bool, multi: bool) -> swrc_profiles::Uid {
    let want: usize = std::env::var("SWRC_USERS").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
    store.ensure_count(want);
    store.ensure_one();
    let ids = |store: &swrc_profiles::Store| store.visible().iter().map(|p| p.id).collect::<Vec<_>>();
    let mut current = store.last.filter(|id| ids(store).contains(id)).unwrap_or(ids(store)[0]);
    if let Some(k) = std::env::var("SWRC_USER").ok().and_then(|v| v.parse::<usize>().ok()) {
        current = ids(store).get(k.saturating_sub(1)).copied().unwrap_or(current);
    } else if ask && (ids(store).len() > 1 || multi || ask_always()) {
        let mut heading = "Who's playing?".to_string();
        let save = |store: &swrc_profiles::Store| {
            if let Some(p) = swrc_profiles::store_path() {
                let _ = store.save(&p);
            }
        };
        loop {
            let cards = store
                .visible()
                .iter()
                .map(|p| swrc_runtime::savepicker::Card {
                    id: swrc_profiles::hex(&p.id),
                    name: p.name.clone(),
                    lines: vec![if p.last_played == 0 || p.last_game.is_empty() {
                        "Not played yet".to_string()
                    } else {
                        format!("Last played {}: {}", p.last_game, swrc_runtime::saveinfo::date_text(p.last_played))
                    }],
                    thumb: Some((
                        160,
                        90,
                        swrc_profiles::avatar::render_look(
                            p.avatar,
                            p.colour,
                            p.look.unwrap_or(swrc_profiles::avatar::DEFAULT_LOOK),
                            160,
                            90,
                        ),
                    )),
                    last: p.id == current,
                })
                .collect();
            let opts = swrc_runtime::savepicker::Options {
                heading: std::mem::replace(&mut heading, "Who's playing?".to_string()),
                new_label: "Add a profile".into(),
                new_line: "Someone new: their own name and saves".into(),
                rename: true,
                delete: true,
                delete_note: "Their saves stay (shown to everyone once nobody else plays them).".into(),
                ..Default::default()
            };
            use swrc_runtime::savepicker::Choice;
            match swrc_runtime::savepicker::ask_opts(opts, title, cards) {
                Choice::Save(id) => {
                    current = swrc_profiles::parse(&id).unwrap_or(current);
                    break;
                }
                // Add a profile shows the list again with the new one
                // chosen, so the player sees it was added and starts with
                // it (or another).
                Choice::New if ids(store).len() < swrc_profiles::MAX => {
                    let default = store.next_name();
                    if let Some(name) = ask_name("Name the new profile", &default, PROFILE_NAME_MAX) {
                        current = store.add_named(&name);
                        save(store);
                        let name = store.get(&current).map(|p| p.name.clone()).unwrap_or_default();
                        heading = format!("Added {name}. Who's playing?");
                    }
                }
                Choice::New => heading = format!("Who's playing? ({} profiles at most)", swrc_profiles::MAX),
                Choice::Rename(id) => {
                    if let Some(id) = swrc_profiles::parse(&id) {
                        let old = store.get(&id).map(|p| p.name.clone()).unwrap_or_default();
                        if let Some(name) = ask_name(&format!("Rename {old}"), &old, PROFILE_NAME_MAX) {
                            store.rename(&id, &name);
                            save(store);
                        }
                        current = id;
                    }
                }
                Choice::Delete(id) => {
                    if let Some(id) = swrc_profiles::parse(&id) {
                        let name = store.get(&id).map(|p| p.name.clone()).unwrap_or_default();
                        if ids(store).len() <= 1 {
                            heading = "There must be one profile: add another before deleting this one.".into();
                        } else {
                            store.hide(&id);
                            save(store);
                            heading = format!("Deleted {name}. Who's playing?");
                            if current == id {
                                current = ids(store)[0];
                            }
                        }
                    }
                }
                Choice::Back | Choice::Extra => {}
            }
        }
    }
    current
}

/// Profile names are as long as a console's (ten characters).
const PROFILE_NAME_MAX: usize = 10;

/// Who's playing? shows even with one profile once the player went back
/// to it from Choose a save (to add a profile, or rename one).
static ASK_ALWAYS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn ask_always() -> bool {
    ASK_ALWAYS.load(std::sync::atomic::Ordering::Relaxed)
}

/// The console's users for the game: every profile (at most eight, the one
/// playing among them), the one playing current.
fn set_console_users(store: &swrc_profiles::Store, who: &swrc_profiles::Uid) {
    use swrc_runtime::services::sdk::{User, set_users};
    let mut list: Vec<&swrc_profiles::Profile> = store.visible();
    if let Some(p) = store.get(who)
        && !list.iter().any(|q| q.id == *who)
    {
        list.insert(0, p);
    }
    if list.len() > swrc_profiles::MAX {
        let at = list.iter().position(|p| p.id == *who).unwrap_or(0);
        if at >= swrc_profiles::MAX {
            list.swap(at, swrc_profiles::MAX - 1);
        }
        list.truncate(swrc_profiles::MAX);
    }
    let index = list.iter().position(|p| p.id == *who).unwrap_or(0);
    // (Not its name: logs go into problem reports.)
    println!("Playing as profile {} of {}", index + 1, list.len());
    set_users(
        list.iter()
            .map(|p| User {
                uid: p.id,
                name: p.name.clone(),
                picture: std::sync::Arc::new(swrc_profiles::avatar::jpeg_look(
                    p.avatar,
                    p.colour,
                    p.look.unwrap_or(swrc_profiles::avatar::DEFAULT_LOOK),
                )),
                colour: p.colour,
                look: p.look.unwrap_or(swrc_profiles::avatar::DEFAULT_LOOK),
            })
            .collect(),
        index,
    );
}

/// A picture the runtime saved (32-bit BMP, top row first) as (width,
/// height, 0RGB pixels), made small.
fn read_bmp_rgb(path: &Path) -> Option<(usize, usize, Vec<u32>)> {
    let b = fs::read(path).ok()?;
    if b.len() < 54 || &b[..2] != b"BM" || u16::from_le_bytes([b[28], b[29]]) != 32 {
        return None;
    }
    let w = i32::from_le_bytes(b[18..22].try_into().ok()?).unsigned_abs() as usize;
    let h = i32::from_le_bytes(b[22..26].try_into().ok()?).unsigned_abs() as usize;
    let off = u32::from_le_bytes(b[10..14].try_into().ok()?) as usize;
    if w == 0 || h == 0 || b.len() < off + w * h * 4 {
        return None;
    }
    // Every 4th pixel each way is plenty for a card.
    let (sw, sh) = (w.div_ceil(4), h.div_ceil(4));
    let mut px = Vec::with_capacity(sw * sh);
    for y in (0..h).step_by(4) {
        for x in (0..w).step_by(4) {
            let i = off + (y * w + x) * 4;
            px.push((b[i + 2] as u32) << 16 | (b[i + 1] as u32) << 8 | b[i] as u32);
        }
    }
    Some((sw, sh, px))
}

/// A PNG as (width, height, 0RGB pixels).
fn read_png_rgb(path: &Path) -> Option<(usize, usize, Vec<u32>)> {
    let decoder = png::Decoder::new(std::io::BufReader::new(File::open(path).ok()?));
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let (w, h) = (info.width as usize, info.height as usize);
    let channels = match info.color_type {
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        _ => return None,
    };
    if info.bit_depth != png::BitDepth::Eight {
        return None;
    }
    let px = buf[..w * h * channels]
        .chunks_exact(channels)
        .map(|p| (p[0] as u32) << 16 | (p[1] as u32) << 8 | p[2] as u32)
        .collect();
    Some((w, h, px))
}

/// "swrc 0.1.0 (a6e0bbf) on windows x86_64": the build, for logs and reports.
pub fn build_id() -> String {
    format!(
        "swrc {} ({}) on {} {}",
        env!("CARGO_PKG_VERSION"),
        env!("SWRC_GIT"),
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

/// The logs' system block (swrc_profiles::sysinfo) for the game of
/// `module`: its drive, the cards Vulkan lists, and the C compiler its last
/// Prepare said it built with.
fn system_block(module: &Path) -> String {
    let module = std::path::absolute(module).unwrap_or_else(|_| module.to_path_buf());
    let logs = |d: &Path| std::iter::once(d.join("prepare.log")).chain(swrc_profiles::older_logs(&d.join("prepare.log"))).collect::<Vec<_>>();
    // The game's folder: the one with its prepare.log (module in recomp/).
    let game = module.ancestors().skip(1).take(3).find(|d| logs(d).iter().any(|l| l.is_file())).or(module.parent()).map(Path::to_path_buf);
    let mut f = swrc_profiles::sysinfo::here(&build_id(), game.as_deref());
    f.gpus = swrc_runtime::vk::gpu_facts();
    let built_with = game.iter().flat_map(|g| logs(g)).find_map(|l| {
        let t = std::fs::read_to_string(l).ok()?;
        t.lines().rev().find_map(|l| l.trim().strip_prefix("Compiler: ").map(str::to_string))
    });
    f.compiler = match built_with {
        Some(c) => format!("{c} (the game's last build)"),
        None => "not known (no build log)".into(),
    };
    swrc_profiles::sysinfo::block(&f)
}

fn run_module(r: &Run) -> Result<i32> {
    let started = std::time::Instant::now();
    if let Some(log) = &r.log {
        swrc_runtime::logfile::log_to_file(log).with_context(|| format!("opening the log file {}", log.display()))?;
    }
    say::playing();
    // From here a panic on any thread ends the game with an "error: " line
    // (and the panic, thread and backtrace in the log) instead of a window
    // that closes without a word or a game that freezes.
    swrc_runtime::panics::install(true);
    swrc_runtime::logfile::keep_short(r.log.as_deref());
    swrc_runtime::playlock::hold();
    swrc_runtime::session::start();
    eprintln!("{}", build_id());
    // What the computer is, as players were asked for it (sysinfo.rs).
    if !swrc_runtime::env_flag!("SWRC_NO_SYSTEM_BLOCK") {
        eprint!("{}", system_block(&r.module));
    }
    // Started from Steam: how long Homeport took first (the saves).
    if let Ok(ms) = std::env::var("SWRC_LAUNCH_WAIT_MS") {
        eprintln!("[start] Homeport brought the saves in first: {ms} ms");
    }
    // Shaders and pipelines are kept in the game's folder (the one holding
    // recomp/), not wherever the game was started from, so every way of
    // starting it (Homeport, a shortcut, Steam) shares one warm cache.
    if std::env::var_os("SWRC_SHADER_CACHE").is_none() {
        // (A collection's games started directly too: game_folder.)
        let module = std::path::absolute(&r.module).unwrap_or_else(|_| r.module.clone());
        let dir = module.parent().unwrap_or(Path::new("."));
        let recomp = dir.file_name().is_some_and(|n| n == "recomp");
        let game = if recomp { game_folder(&module) } else { None }.unwrap_or_else(|| dir.to_path_buf());
        // Set before any thread starts.
        unsafe { std::env::set_var("SWRC_SHADER_CACHE", game.join("shader_cache")) };
    }
    // Local play settings travel as the runtime reads them (set before any
    // thread starts).
    swrc_runtime::quirks::set_sixty(r.fps60);
    // The system language (Homeport's setting, per game or for all).
    if let Some(code) = r.language.clone().or_else(|| std::env::var("SWRC_LANGUAGE").ok()).filter(|c| !c.trim().is_empty()) {
        use swrc_runtime::services::set;
        match set::set_system_language(&code) {
            Ok(l) => {
                let region = set::region_for(l);
                eprintln!("[start] system language {l} ({}), region {} ({region})", set::friendly(l), set::region_name(region));
            }
            Err(e) => eprintln!("[start] {e}: the system language stays en-US"),
        }
    }
    // Played (not a headless test): measured at 30 for the 60 fps offer.
    swrc_runtime::headroom::allow(!r.headless);
    if r.local_play {
        unsafe { std::env::set_var("SWRC_LDN", "1") };
    }
    if let Some(ip) = &r.ldn_ip {
        unsafe { std::env::set_var("SWRC_LDN_IP", ip) };
    }
    if !r.ldn_peer.is_empty() {
        unsafe { std::env::set_var("SWRC_LDN_PEERS", r.ldn_peer.join(",")) };
    }
    let image = r
        .image
        .clone()
        .unwrap_or_else(|| r.module.parent().unwrap_or(Path::new(".")).join("swrc_image.bin"));
    let name = r.module.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "app".into());
    let rt = swrc_runtime::Runtime::load(&r.module, &image)?;
    eprintln!("[start] game code loaded: {} ms", started.elapsed().as_millis());
    let system = rt.kernel().registry.system.clone();
    // The window opens first when a save is to be chosen in it.
    // The window for a System (the current one: setting up replaces it).
    let open_window = |system: &std::sync::Arc<swrc_runtime::services::System>| {
        eprintln!("[start] window opens: {} ms", started.elapsed().as_millis());
        eprintln!("{}", swrc_runtime::input::KEYBOARD_HELP);
        // Without --icon: the game folder's own (GAME/control/icon.ico, made
        // by Homeport), so a window started any way shows the game's icon.
        let found = game_folder(&r.module).map(|g| g.join("control").join("icon.ico")).filter(|p| p.is_file());
        if let Some(icon) = r.icon.clone().or(found) {
            swrc_runtime::display::set_icon(std::path::absolute(&icon).unwrap_or(icon));
        }
        swrc_runtime::display::Window::open(system.clone(), &r.title.clone().unwrap_or_else(|| format!("swrc - {name}")))
    };
    let mut early_window = None;
    let mut save_root = r.saves.clone();
    let mut screenshot = r.screenshot.clone();
    // The game's folder (the module is in its recomp/) and title. A later
    // program of a multi-program title (programs/N/recomp/) belongs to
    // program 0's folder: its saves.json, backups and icon are there.
    let game_dir = game_folder(&r.module);
    let own_dir = std::path::absolute(&r.module).ok().and_then(|m| m.parent()?.parent().map(Path::to_path_buf));
    if game_dir.is_some() && game_dir != own_dir && std::env::var_os("SWRC_PROGRAMS_BASE").is_none() {
        eprintln!("[start] a later program of its title, started directly: saves, save pictures and backups are the collection's");
    }
    let program = game_dir
        .as_deref()
        .and_then(|g| fs::read_to_string(g.join("meta.json")).ok())
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|m| m.get("title_id").and_then(|t| t.as_str()).and_then(|t| u64::from_str_radix(t, 16).ok()))
        .unwrap_or(0);
    let multi = swrc_runtime::quirks::multi_user(program);
    // Started again by Switch profile in the game menu: Who's playing? is
    // shown even with one profile (Add a profile is there too).
    if std::env::var_os("SWRC_ASK_PROFILE").is_some() {
        eprintln!("swrc: started again by Switch profile");
        ASK_ALWAYS.store(true, std::sync::atomic::Ordering::Relaxed);
    } else if std::env::var_os("SWRC_SWITCH_TEST").is_some() {
        // Testing: the run's exit becomes a Switch profile restart.
        swrc_runtime::host::request_restart();
    }
    let game_name = r.title.clone().unwrap_or_else(|| "Game".into());
    // Discord: "Playing <game>" while it plays (when Homeport asks for it).
    presence::start(program, &r.title.clone().or_else(|| swrc_profiles::support::SUPPORTED.iter().find(|(t, _)| u64::from_str_radix(t, 16) == Ok(program)).map(|(_, n)| n.to_string())).unwrap_or_else(|| game_name.clone()), r.headless);
    // Homeport's profiles (the players of earlier versions, kept in each
    // save's users.json, become profiles with the same ids).
    let mut profiles = swrc_profiles::Store::load_default();
    if let Some(g) = &game_dir {
        profiles.migrate_game(g);
    }
    if let Some(root) = &r.saves {
        profiles.import(&swrc_profiles::read_users_json(root));
    }
    // Who plays, then (choosing in the window) which of their saves.
    let who = if r.choose_save && !r.headless {
        early_window = Some(open_window(&system));
        let game = game_dir.clone().context("the game's folder")?;
        // B in Choose a save comes back here.
        loop {
            let who = choose_profile(&mut profiles, &game_name, true, multi);
            if let Some((root, shot)) = choose_save(&game, &game_name, &who, multi, &profiles)? {
                save_root = Some(root);
                screenshot = Some(shot);
                break who;
            }
            ASK_ALWAYS.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    } else {
        let ask = !r.headless && (multi || ask_always());
        if ask {
            early_window = Some(open_window(&system));
        }
        choose_profile(&mut profiles, &game_name, ask, multi)
    };
    profiles.played(&who, &game_name);
    if !r.headless
        && let Some(p) = swrc_profiles::store_path()
    {
        let _ = profiles.save(&p);
    }
    set_console_users(&profiles, &who);
    // The next program of a multi-program title plays this same save.
    let _ = CHOSEN_SAVE.set((save_root.clone(), screenshot.clone()));
    // A copy of the save before play: a crash while the game writes it (it
    // commits over live files) cannot cost the island or the journey. Once
    // per play: not again when a multi-program title switches programs.
    if !r.headless && std::env::var_os("SWRC_PROGRAMS_BASE").is_none() {
        let root = save_root.clone().unwrap_or_else(|| r.module.parent().unwrap_or(Path::new(".")).join("save"));
        if let Some(game) = &game_dir {
            backup_save(&root, &game.join("save_backups"));
        }
    }
    {
        let mut k = rt.kernel();
        k.echo = !r.quiet;
        k.lenient = r.lenient;
        if let Some(t) = r.keyboard_text.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
            swrc_runtime::services::applet::set_keyboard_text(t);
        }
        k.trace_ipc = r.trace;
        k.trace_svc = r.trace_svc;
        k.trace_gpu = r.trace_gpu;
        let dir = r.module.parent().unwrap_or(Path::new("."));
        let sdmc_root = r.sdmc.clone().unwrap_or_else(|| dir.join("sdmc"));
        // The program's own NRO, at its argv[0] path, for its embedded RomFS.
        let program = dir.join("program.nro");
        let sd_overlays = if program.is_file() {
            vec![(format!("/switch/{name}.nro"), program)]
        } else {
            Vec::new()
        };
        let romfs = r.romfs.clone().or_else(|| Some(dir.join("romfs.bin")).filter(|p| p.is_file()));
        k.configure(&swrc_runtime::HostConfig {
            sdmc_root,
            sd_overlays,
            save_root: save_root.clone().unwrap_or_else(|| dir.join("save")),
            romfs,
            mods: r.mods.clone(),
            shared_fonts: r.shared_fonts.clone(),
        });
    }
    // Setting up replaced the System: everything uses the new one.
    let system = rt.kernel().registry.system.clone();
    if let Some(w) = &early_window {
        w.rebind(system.clone());
    }
    if let Some(shot) = &screenshot {
        swrc_runtime::display::set_exit_shot(shot.clone());
    }
    let mut args = vec![format!("sdmc:/switch/{name}.nro")];
    args.extend(r.args.iter().cloned());
    let opts = swrc_runtime::LaunchOptions {
        args,
        heap_size: r.heap_mb.max(2).next_multiple_of(2) * 0x10_0000,
        applet_type: if r.no_applet {
            swrc_runtime::loader::APPLET_TYPE_NONE
        } else {
            swrc_runtime::loader::APPLET_TYPE_APPLICATION
        },
    };
    if r.capture_audio.is_some() {
        system.set_audio_sink(swrc_runtime::audio::Sink::Capture);
    } else if r.mute {
        system.set_audio_sink(swrc_runtime::audio::Sink::Null);
    }
    let window = if r.headless {
        None
    } else {
        Some(early_window.take().unwrap_or_else(|| open_window(&system)))
    };
    // Asked to stop from outside (SIGTERM from Steam's Exit game, Ctrl+C):
    // the game is closed as closing its window does (asked to exit, so it
    // writes its save; stopped after the same time limits). A process that
    // handed over to the next program of its title passes it on and waits.
    // (Before this, a stop request ends the process at once: no game to
    // close yet.)
    {
        swrc_runtime::stop_signal::install();
        let sys = system.clone();
        std::thread::spawn(move || {
            let mut seen = 0;
            // When it was first asked to.
            let mut asked = None;
            loop {
                std::thread::sleep(std::time::Duration::from_millis(50));
                // Still here long after quit's own limits (5 s, and 10 for a
                // save being written): a thread stuck in a service call
                // holds the kernel lock, which quit waits for.
                if asked.is_some_and(|t: std::time::Instant| t.elapsed().as_secs() >= 20) && !HANDED_OVER.load(std::sync::atomic::Ordering::SeqCst) {
                    eprintln!("swrc: the game is stuck; ending it now");
                    swrc_runtime::host::exit_now(0);
                }
                let n = swrc_runtime::stop_signal::count();
                if n == seen {
                    continue;
                }
                if HANDED_OVER.load(std::sync::atomic::Ordering::SeqCst) {
                    // (Between two programs: once the next one runs.)
                    let child = CHILD_PID.load(std::sync::atomic::Ordering::SeqCst);
                    if child != 0 {
                        seen = n;
                        eprintln!("swrc: asked to stop: passing it on to the running program");
                        swrc_runtime::stop_signal::forward(child);
                    }
                    continue;
                }
                seen = n;
                asked.get_or_insert_with(std::time::Instant::now);
                if !sys.exit_requested.load(std::sync::atomic::Ordering::SeqCst) {
                    eprintln!("swrc: asked to stop: closing the game");
                    swrc_runtime::display::quit(&sys);
                }
            }
        });
    }
    // A stall: no new frame for SWRC_STALL_SECS (default 90 s for headless
    // test runs, off otherwise; 0 turns it off). Prints every guest thread's
    // stack and stops with exit code 3, instead of a test sitting out its
    // whole time limit on a hang.
    let stall = std::env::var("SWRC_STALL_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(if r.headless { 90 } else { 0 });
    if stall > 0 {
        let sys = system.clone();
        std::thread::spawn(move || {
            let mut last = (0u64, std::time::Instant::now());
            let mut read_before = start_watch::read_bytes().unwrap_or(0);
            loop {
                std::thread::sleep(std::time::Duration::from_secs(1));
                let f = sys.display.frames.load(std::sync::atomic::Ordering::Relaxed);
                if HANDED_OVER.load(std::sync::atomic::Ordering::SeqCst) {
                    return;
                }
                // A live STEP script holding the game is a pause, not a
                // stall: the time counts from when it goes on.
                let held = swrc_runtime::input::step_held(swrc_runtime::input::presented());
                // Before the first picture, a start still reading the game's
                // files (slowly, from an SD card with nothing in memory yet)
                // isn't a stall either.
                let reading = f == 0 && start_watch::read_bytes().is_some_and(|b| b != read_before);
                if let Some(b) = start_watch::read_bytes() {
                    read_before = b;
                }
                if f != last.0 || held || reading {
                    last = (f, std::time::Instant::now());
                } else if last.1.elapsed().as_secs() >= stall {
                    eprintln!("[stall] no new frame for {stall} s (frames so far: {f}); each guest thread's stack:");
                    eprint!("{}", swrc_runtime::crash::all_backtraces_text());
                    // Without global teardown under the game's threads.
                    swrc_runtime::host::exit_now(3);
                }
            }
        });
    }
    // Players (no stall check): a game that stops showing pictures for 30 s
    // writes each guest thread's stack in its log once, and plays on.
    let note_after = std::env::var("SWRC_HANG_NOTE_SECS").ok().and_then(|v| v.parse::<u64>().ok()).unwrap_or(hang::DEFAULT_SECS);
    if stall == 0 && note_after > 0 {
        let sys = system.clone();
        std::thread::spawn(move || {
            let mut watch = hang::HangWatch::new(note_after, std::time::Instant::now());
            loop {
                std::thread::sleep(std::time::Duration::from_secs(1));
                if HANDED_OVER.load(std::sync::atomic::Ordering::SeqCst) {
                    return;
                }
                let f = sys.display.frames.load(std::sync::atomic::Ordering::Relaxed);
                let held = swrc_runtime::input::step_held(swrc_runtime::input::presented());
                match watch.look(f, held, std::time::Instant::now()) {
                    hang::Note::None => {}
                    hang::Note::Hung(d) => {
                        eprintln!("[hang] no new picture for {} s (frames so far: {f}): the game may have stopped responding. Each guest thread's stack (written once):", d.as_secs());
                        eprint!("{}", swrc_runtime::crash::all_backtraces_text());
                    }
                    hang::Note::Moving(d) => eprintln!("[hang] the picture moved again after {} s", d.as_secs()),
                }
            }
        });
    }
    // No picture yet after 20 s: a line in the log every 30 s saying how
    // long, how much was read from disk and what the threads are doing, so
    // a slow first start (or a hang) can be told apart from a player's log.
    {
        let sys = system.clone();
        std::thread::spawn(move || {
            let started = std::time::Instant::now();
            let mut next = 20u64;
            let mut read_at_last = start_watch::read_bytes();
            loop {
                std::thread::sleep(std::time::Duration::from_millis(500));
                if sys.display.frames.load(std::sync::atomic::Ordering::Relaxed) > 0 || HANDED_OVER.load(std::sync::atomic::Ordering::SeqCst) {
                    return;
                }
                let secs = started.elapsed().as_secs();
                // SWRC_START_LOG=1: the stage and counts every 5 s too.
                if swrc_runtime::env_flag!("SWRC_START_LOG") && started.elapsed().as_millis() % 5000 < 500 {
                    eprintln!("[start] {:.1} s: {}", started.elapsed().as_secs_f32(), swrc_runtime::startup::log_line());
                }
                // Ten minutes is plenty to show the cause; no more lines.
                if secs > 600 {
                    return;
                }
                if secs < next {
                    continue;
                }
                next = secs + 30;
                let read = start_watch::read_bytes();
                let reading = match (read, read_at_last) {
                    (Some(now), Some(before)) => format!(
                        "; read from disk: {} MB, {} MB in the last {} s",
                        now >> 20,
                        now.saturating_sub(before) >> 20,
                        if secs < 50 { secs } else { 30 }
                    ),
                    _ => String::new(),
                };
                read_at_last = read;
                eprintln!("[start] no picture yet after {secs} s{reading}{}; {}", start_watch::threads(), swrc_runtime::startup::log_line());
            }
        });
    }
    // SWRC_STACKS_AT=N: every guest thread's stack once frame N is shown
    // (where a title's threads are parked while the picture still updates).
    if let Some(at) = std::env::var("SWRC_STACKS_AT").ok().and_then(|v| v.parse::<u64>().ok()) {
        let sys = system.clone();
        std::thread::spawn(move || {
            while sys.display.frames.load(std::sync::atomic::Ordering::Relaxed) < at {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            eprintln!("[stacks] frame {at}; each guest thread's stack:");
            eprint!("{}", swrc_runtime::crash::all_backtraces_text());
        });
    }
    // SWRC_NOTICE=<text>: something Homeport wants the player to know (which
    // version a game plays with), once the game shows pictures.
    if let Some(text) = std::env::var("SWRC_NOTICE").ok().filter(|t| !t.trim().is_empty()) {
        eprintln!("swrc: notice: {text}");
        let sys = system.clone();
        std::thread::spawn(move || {
            while sys.display.frames.load(std::sync::atomic::Ordering::Relaxed) < 60 {
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            swrc_runtime::menu_ui::notify(&text);
        });
    }
    let exit = rt.exit_handle();
    if let Some(n) = r.exit_after_frames {
        let sys = system.clone();
        let capture = r.capture_audio.clone();
        let exit = rt.exit_handle();
        std::thread::spawn(move || {
            while sys.display.frames.load(std::sync::atomic::Ordering::Relaxed) < n {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            sys.request_exit();
            // Games that ignore the exit request (Animal Crossing) stop 5 s
            // later, as closing the window does; the capture is kept.
            std::thread::sleep(std::time::Duration::from_secs(5));
            swrc_runtime::saveinfo::finish(std::time::Duration::from_secs(10));
            eprintln!("swrc: {n} frames: the game did not exit when asked; stopping it");
            if let Some(path) = &capture {
                write_capture(&sys, path);
            }
            exit.exit(0);
        });
    }
    let out = rt.run(&opts);
    if let Some(w) = window {
        w.close();
    }
    let out = out?;
    let frames = system.display.frames.load(std::sync::atomic::Ordering::Relaxed);
    if frames > 0 {
        eprintln!("swrc: {frames} frames displayed");
    }
    let gpu = system.nv.lock().unwrap_or_else(|e| e.into_inner()).gpu.stats.clone();
    if gpu.submissions > 0 {
        let classes: Vec<String> = gpu.methods_by_class.iter().map(|(c, n)| format!("0x{c:04X}: {n}")).collect();
        eprintln!(
            "swrc: GPU: {} submissions, {} command words, {} methods ({}); {} macro calls, {} clears, {} draws ({} triangles, {} pixels, software), {} semaphores, {} uploads, {} copies",
            gpu.submissions,
            gpu.command_words,
            gpu.methods,
            classes.join(", "),
            gpu.macro_calls,
            gpu.clears,
            gpu.draws,
            gpu.triangles,
            gpu.pixels,
            gpu.semaphores,
            gpu.uploads,
            gpu.copies
        );
    }
    if let Some(path) = &r.capture_audio {
        write_capture(&system, path);
    }
    if let Some(path) = &screenshot {
        match system.display.last_frame() {
            Some(f) => {
                f.write_bmp(path).with_context(|| format!("writing {}", path.display()))?;
                eprintln!("swrc: saved the last frame to {}", path.display());
            }
            None => eprintln!("swrc: no frame was displayed, so no screenshot was saved"),
        }
    }
    // ExecuteProgram: a multi-program title's next program runs in place of
    // this one (Kingdom Hearts HD 1.5+2.5 ReMIX: the launcher starts a game,
    // a game goes back to the launcher).
    if let Some((index, channel)) = swrc_runtime::services::applet::next_program() {
        let code = run_next_program(r, index, &channel)?;
        exit.exit(code)
    }
    if let Some(f) = &out.fatal {
        // Asked to exit, some games trip over their own checks on the way
        // out (Metroid Dread: a file still open). That is no crash: Homeport
        // would offer an older version after every game.
        if swrc_runtime::panics::kind_of(f).is_some() {
            // Our own failure (a panic in a host function the game called,
            // recorded for game stats already): not the game's.
            eprintln!("error: {f}");
            exit.exit(101);
        }
        if !(system.exit_requested.load(std::sync::atomic::Ordering::SeqCst) && f.starts_with("svcBreak")) {
            eprintln!("swrc: program stopped: {f}");
            {
                // Our own words only pick the kind.
                use swrc_profiles::gamestats::{CrashKind, Place};
                let kind = if f.contains("no recompiled function") { CrashKind::NotPrepared } else { CrashKind::GameStopped };
                swrc_runtime::session::crash(kind, Place::Game, None);
            }
            exit.exit(101);
        }
        eprintln!("swrc: the game stopped itself while closing: {f}");
    }
    // Asked to exit (window closed, --exit-after-frames): a clean stop,
    // whatever the main thread left in its result register (Shield leaves
    // a pointer).
    let code = if system.exit_requested.load(std::sync::atomic::Ordering::SeqCst) {
        0
    } else {
        out.exit_code.unwrap_or(0)
    };
    eprintln!("swrc: program exited with code {code}");
    // The game's other threads and the GPU worker may still be running: end
    // the process without tearing down under them (see ExitHandle).
    exit.exit(code as i32)
}

/// The save folder and exit picture this run plays (as chosen in Choose a
/// save, or given), for the next program of a multi-program title.
static CHOSEN_SAVE: std::sync::OnceLock<(Option<PathBuf>, Option<PathBuf>)> = std::sync::OnceLock::new();

/// Set once this process has handed over to the next program of its title
/// (its own stall check stops: it only waits now).
/// What a game that shows no picture yet is doing: bytes it has read from
/// storage and its threads' states, from /proc (Linux only; elsewhere
/// nothing is said).
mod start_watch {
    #[cfg(target_os = "linux")]
    pub fn read_bytes() -> Option<u64> {
        let io = std::fs::read_to_string("/proc/self/io").ok()?;
        io.lines().find_map(|l| l.strip_prefix("read_bytes:")).and_then(|v| v.trim().parse().ok())
    }

    #[cfg(not(target_os = "linux"))]
    pub fn read_bytes() -> Option<u64> {
        None
    }

    /// "; threads: 4 waiting on the disk (swrc:disk$0, ...), 1 running, 50 asleep".
    #[cfg(target_os = "linux")]
    pub fn threads() -> String {
        let (mut disk, mut running, mut asleep) = (Vec::new(), 0, 0);
        for e in std::fs::read_dir("/proc/self/task").into_iter().flatten().flatten() {
            let Ok(stat) = std::fs::read_to_string(e.path().join("stat")) else { continue };
            // pid (comm) state ...: comm may hold spaces and brackets.
            let (Some(open), Some(close)) = (stat.find('('), stat.rfind(')')) else { continue };
            let name = &stat[open + 1..close];
            match stat[close + 1..].split_whitespace().next() {
                Some("D") => disk.push(name.to_string()),
                Some("R") => running += 1,
                Some(_) => asleep += 1,
                None => {}
            }
        }
        let waiting = disk.len();
        let names = if disk.is_empty() {
            String::new()
        } else {
            disk.truncate(6);
            format!(" ({})", disk.join(", "))
        };
        format!("; threads: {waiting} waiting on the disk{names}, {running} running, {asleep} asleep")
    }

    #[cfg(not(target_os = "linux"))]
    pub fn threads() -> String {
        String::new()
    }
}

static HANDED_OVER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The next program's process while this one waits for it (0: none).
static CHILD_PID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Starts program `index` of a multi-program title, as `swrc run` with this
/// run's arguments, and returns its exit code. Program 0's folder holds
/// romfs.bin and recomp/; program N's are in programs/N/ there
/// (SWRC_PROGRAMS_BASE names program 0's folder once a later program runs).
fn run_next_program(r: &Run, index: u32, channel: &[u8]) -> Result<i32> {
    HANDED_OVER.store(true, std::sync::atomic::Ordering::SeqCst);
    swrc_runtime::session::stop();
    // The next program has the same save data: none of it still open here.
    swrc_runtime::saveinfo::on_drive(std::time::Duration::from_secs(10));
    // A program started by the first one hands its request back to it and
    // ends (a game going back to the launcher): only the first process
    // starts programs, so they never nest (each would hold its memory).
    if let Some(req) = std::env::var_os("SWRC_NEXT_REQUEST") {
        let mut data = index.to_le_bytes().to_vec();
        data.extend_from_slice(channel);
        fs::write(&req, data).context("handing the next program back")?;
        eprintln!("swrc: program {index} of this title runs next (handed back to the first program)");
        return Ok(0);
    }
    let romfs = r.romfs.clone().unwrap_or_else(|| r.module.parent().unwrap_or(Path::new(".")).join("romfs.bin"));
    let base = swrc_runtime::services::fs::programs_base(&romfs).unwrap_or_else(|| PathBuf::from("."));
    let dir = if index == 0 { base.clone() } else { base.join("programs").join(index.to_string()) };
    let (module, image) = (dir.join("recomp").join(r.module.file_name().unwrap_or_default()), dir.join("romfs.bin"));
    if !module.is_file() || !image.is_file() {
        bail!("program {index} of this title is not prepared ({} or {} is missing)", module.display(), image.display());
    }
    let channel_file = std::env::temp_dir().join(format!("swrc-user-channel-{}.bin", std::process::id()));
    fs::write(&channel_file, channel).context("writing the user channel")?;
    // This program: as the first process started it, else (started
    // directly, programs/<N>/romfs.bin) N, else 0.
    let previous = std::env::var("SWRC_CURRENT_PROGRAM")
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or_else(|| program_of(&romfs, &base));
    // The same arguments, with the other program's module and RomFS.
    let mut args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    if !args.iter().any(|a| a == "--romfs" || a.to_string_lossy().starts_with("--romfs=")) {
        args.push("--romfs".into());
        args.push(image.clone().into_os_string());
    }
    // The save chosen at the start (Choose a save) goes on: the next
    // programs don't ask again, and play the same save folder.
    let (saves, shot) = CHOSEN_SAVE.get().cloned().unwrap_or((None, None));
    args.retain(|a| a != "--choose-save");
    if let Some(saves) = saves {
        let saves = std::path::absolute(&saves).unwrap_or(saves);
        if !args.iter().any(|a| a == "--saves" || a.to_string_lossy().starts_with("--saves=")) {
            args.extend(["--saves".into(), std::ffi::OsString::new()]);
        }
        set_arg(&mut args, "--saves", &saves);
    }
    if let Some(shot) = shot {
        if !args.iter().any(|a| a == "--screenshot" || a.to_string_lossy().starts_with("--screenshot=")) {
            args.extend(["--screenshot".into(), std::ffi::OsString::new()]);
        }
        set_arg(&mut args, "--screenshot", &shot);
    }
    // The next programs write into this run's log (they inherit its
    // output) rather than starting it again: their lines follow this one's.
    if let Some(i) = args.iter().position(|a| a == "--log") {
        args.drain(i..(i + 2).min(args.len()));
    }
    args.retain(|a| !a.to_string_lossy().starts_with("--log="));
    let request = std::env::temp_dir().join(format!("swrc-next-program-{}.bin", std::process::id()));
    let (mut index, mut previous, mut module, mut image) = (index, previous, module, image);
    loop {
        set_arg(&mut args, "--module", &module);
        set_arg(&mut args, "--romfs", &image);
        let _ = fs::remove_file(&request);
        eprintln!("swrc: starting program {index} of this title ({})", module.display());
        let mut child = std::process::Command::new(std::env::current_exe()?)
            .args(&args)
            .env("SWRC_PROGRAMS_BASE", &base)
            .env("SWRC_CURRENT_PROGRAM", index.to_string())
            .env("SWRC_PREVIOUS_PROGRAM", previous.to_string())
            .env("SWRC_USER_CHANNEL", &channel_file)
            .env("SWRC_NEXT_REQUEST", &request)
            .spawn()
            .context("starting the next program")?;
        // A stop request now goes to it (see the stop watcher).
        CHILD_PID.store(child.id(), std::sync::atomic::Ordering::SeqCst);
        let status = child.wait().context("waiting for the next program");
        CHILD_PID.store(0, std::sync::atomic::Ordering::SeqCst);
        let status = status?;
        // The program asked for another (ExecuteProgram): start it here.
        let Some(data) = fs::read(&request).ok().filter(|d| d.len() >= 4 && status.success()) else {
            let _ = fs::remove_file(&channel_file);
            return Ok(status.code().unwrap_or(1));
        };
        let _ = fs::remove_file(&request);
        previous = index;
        index = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
        fs::write(&channel_file, &data[4..]).context("writing the user channel")?;
        let dir = if index == 0 { base.clone() } else { base.join("programs").join(index.to_string()) };
        (module, image) = (dir.join("recomp").join(r.module.file_name().unwrap_or_default()), dir.join("romfs.bin"));
        if !module.is_file() || !image.is_file() {
            bail!("program {index} of this title is not prepared ({} or {} is missing)", module.display(), image.display());
        }
    }
}

/// Which program of its title `romfs` belongs to: N for
/// `<base>/programs/<N>/romfs.bin`, else 0.
/// The game's folder for the module in its recomp/: program 0's folder for
/// every program of a multi-program title, so its saves.json, save pictures,
/// backups and icon are the collection's whichever program starts
/// (SWRC_PROGRAMS_BASE once one program starts another; a later program
/// started directly, programs/<N>/recomp/, from Homeport's Start with).
fn game_folder(module: &Path) -> Option<PathBuf> {
    if let Some(b) = std::env::var_os("SWRC_PROGRAMS_BASE") {
        return Some(PathBuf::from(b));
    }
    let own = std::path::absolute(module).ok()?.parent()?.parent()?.to_path_buf();
    Some(collection_of(&own).unwrap_or(own))
}

/// The folder holding programs/ for program folder `dir` (programs/<N>).
fn collection_of(dir: &Path) -> Option<PathBuf> {
    dir.file_name()?.to_str()?.parse::<u32>().ok()?;
    let up = dir.parent()?;
    up.file_name().is_some_and(|n| n.eq_ignore_ascii_case("programs")).then(|| up.parent().map(Path::to_path_buf))?
}

fn program_of(romfs: &Path, base: &Path) -> u32 {
    let Some(dir) = romfs.parent() else { return 0 };
    let under = dir.parent().is_some_and(|p| p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("programs")) && p.parent() == Some(base));
    dir.file_name().and_then(|n| n.to_str()).and_then(|n| n.parse().ok()).filter(|_| under).unwrap_or(0)
}

/// Sets `--flag value` (or `--flag=value`) in a run's arguments.
fn set_arg(args: &mut [std::ffi::OsString], flag: &str, value: &Path) {
    let eq = format!("{flag}=");
    for i in 0..args.len() {
        let a = args[i].to_string_lossy().into_owned();
        if a == flag && i + 1 < args.len() {
            args[i + 1] = value.as_os_str().to_os_string();
        } else if a.starts_with(&eq) {
            args[i] = format!("{eq}{}", value.display()).into();
        }
    }
}

/// Recompile settings a game needs (games/<title id>.recomp.toml), used
/// when none are given: switches the analysis misses, library functions
/// the runtime takes over.
const BUILTIN_CONFIGS: &[(&str, &str)] = &[
    ("01001f5010dfa000", include_str!("../../../games/01001f5010dfa000.recomp.toml")),
    ("01006b601380e000", include_str!("../../../games/01006b601380e000.recomp.toml")),
    ("010069401adb8000", include_str!("../../../games/010069401adb8000.recomp.toml")),
    ("01006a800016e000", include_str!("../../../games/01006a800016e000.recomp.toml")),
    ("01008f6008c5e000", include_str!("../../../games/01008f6008c5e000.recomp.toml")),
    ("010093801237c000", include_str!("../../../games/010093801237c000.recomp.toml")),
    ("010012101468c000", include_str!("../../../games/010012101468c000.recomp.toml")),
    ("0100c9c00e25c000", include_str!("../../../games/0100c9c00e25c000.recomp.toml")),
    ("0100c3601518c000", include_str!("../../../games/0100c3601518c000.recomp.toml")),
    ("0100bde00862a000", include_str!("../../../games/0100bde00862a000.recomp.toml")),
    ("0100152000022000", include_str!("../../../games/0100152000022000.recomp.toml")),
    ("010025b0100d0000", include_str!("../../../games/010025b0100d0000.recomp.toml")),
    ("010068f00aa78000", include_str!("../../../games/010068f00aa78000.recomp.toml")),
    ("0100bc0018138000", include_str!("../../../games/0100bc0018138000.recomp.toml")),
    ("010074f013262000", include_str!("../../../games/010074f013262000.recomp.toml")),
    ("0100e95004038000", include_str!("../../../games/0100e95004038000.recomp.toml")),
    // Pokémon: Let's Go, Pikachu! (addresses of update 1.0.2's code).
    ("010003f003a34000", include_str!("../../../games/010003f003a34000.recomp.toml")),
    // Let's Go, Eevee! (the same code, its own build's addresses).
    ("0100187003a36000", include_str!("../../../games/0100187003a36000.recomp.toml")),
    // Brilliant Diamond and Shining Pearl share their code.
    ("0100000011d90000", include_str!("../../../games/010018e011d92000.recomp.toml")),
    ("010018e011d92000", include_str!("../../../games/010018e011d92000.recomp.toml")),
    ("01003d200baa2000", include_str!("../../../games/01003d200baa2000.recomp.toml")),
    // Groove Coaster Future Performers: addresses of update 1.0.15's code.
    ("01003f80212d8000", include_str!("../../../games/01003f80212d8000.recomp.toml")),
    ("010015100b514000", include_str!("../../../games/010015100b514000.recomp.toml")),
    ("01007960049a0000", include_str!("../../../games/01007960049a0000.recomp.toml")),
    ("010076f0049a2000", include_str!("../../../games/010076f0049a2000.recomp.toml")),
    ("010019401051c000", include_str!("../../../games/010019401051c000.recomp.toml")),
    // Tomodachi Life: Living the Dream: addresses of update 1.0.4's code.
    ("010051f0207b2000", include_str!("../../../games/010051f0207b2000.recomp.toml")),
    ("01004a4010fea000", include_str!("../../../games/01004a4010fea000.recomp.toml")),
    ("0100f2c0115b6000", include_str!("../../../games/0100f2c0115b6000.recomp.toml")),
    // Kingdom Hearts HD 1.5+2.5 ReMIX: its launcher and its five games (one
    // program each) share the libraries the settings are about.
    ("010090c022978000", include_str!("../../../games/010090c022978000.recomp.toml")),
    ("010090c022978001", include_str!("../../../games/010090c022978000.recomp.toml")),
    ("010090c022978002", include_str!("../../../games/010090c022978000.recomp.toml")),
    ("010090c022978003", include_str!("../../../games/010090c022978000.recomp.toml")),
    ("010090c022978004", include_str!("../../../games/010090c022978000.recomp.toml")),
    ("010090c022978005", include_str!("../../../games/010090c022978000.recomp.toml")),
    // Super Mario 3D All-Stars: Super Mario 64 (program 1).
    ("010049900f546001", include_str!("../../../games/010049900f546001.recomp.toml")),
    // Super Mario Sunshine (program 2).
    ("010049900f546002", include_str!("../../../games/010049900f546002.recomp.toml")),
    // Super Mario Galaxy (program 3, 32-bit).
    ("010049900f546003", include_str!("../../../games/010049900f546003.recomp.toml")),
    // Scarlet 4.0.0's code is Violet 4.0.0's at the same addresses (one
    // version flag and the build ID differ): Violet's settings.
    ("0100a3d008c5c000", include_str!("../../../games/01008f6008c5e000.recomp.toml")),
    // Super Mario Galaxy (draws through Vulkan; its three driver modules
    // aren't translated).
    ("010099c022b96000", include_str!("../../../games/010099c022b96000.recomp.toml")),
    // Super Mario Galaxy 2 (the same emulator and module layout): Galaxy's
    // settings.
    ("0100fd8022daa000", include_str!("../../../games/010099c022b96000.recomp.toml")),
    // Golf Story (Unity, as Sports Story).
    ("010015e00a1f8000", include_str!("../../../games/010015e00a1f8000.recomp.toml")),
    // Ultra Street Fighter II: The Final Challengers (update v131072's code).
    ("01007330027ee000", include_str!("../../../games/01007330027ee000.recomp.toml")),
    // Splatoon 3: addresses of update 12.0.1's code.
    ("0100c2500fc20000", include_str!("../../../games/0100c2500fc20000.recomp.toml")),
    ("0100b7c00933a000", include_str!("../../../games/0100b7c00933a000.recomp.toml")),
    // Theatrhythm Final Bar Line (Unity, as Sports Story).
    ("010081b01777c000", include_str!("../../../games/010081b01777c000.recomp.toml")),
    // Fire Emblem Engage (Unity IL2CPP, as Theatrhythm).
    ("0100a6301214e000", include_str!("../../../games/0100a6301214e000.recomp.toml")),
    // Fast & Furious: Arcade Edition (Unity 2022.3 IL2CPP, as Fire Emblem Engage).
    ("0100c9c022fc2000", include_str!("../../../games/0100c9c022fc2000.recomp.toml")),
    // Dragon Quest Monsters: The Withered World (Unreal Engine, as Pikmin 4).
    ("01000f1021fb0000", include_str!("../../../games/01000f1021fb0000.recomp.toml")),
    // Dragon Ball FighterZ (Unreal Engine 4, as Pikmin 4).
    ("0100a250097f0000", include_str!("../../../games/0100a250097f0000.recomp.toml")),
    // Donkey Kong Country: Tropical Freeze (a switch the analysis cut short).
    ("0100c1f0051b6000", include_str!("../../../games/0100c1f0051b6000.recomp.toml")),
    // Picross S series (Jupiter, Unity IL2CPP): one file of settings.
    ("0100ba0003eea000", include_str!("../../../games/010021a0197ba000.recomp.toml")), // Picross S
    ("0100c9600a88e000", include_str!("../../../games/010021a0197ba000.recomp.toml")), // S2
    ("010079200d330000", include_str!("../../../games/010021a0197ba000.recomp.toml")), // S3
    ("0100c250115dc000", include_str!("../../../games/010021a0197ba000.recomp.toml")), // S4
    ("0100ac30133ec000", include_str!("../../../games/010021a0197ba000.recomp.toml")), // S5
    ("010025901432a000", include_str!("../../../games/010021a0197ba000.recomp.toml")), // S6
    ("01009b2016104000", include_str!("../../../games/010021a0197ba000.recomp.toml")), // S7
    ("01002ce017d26000", include_str!("../../../games/010021a0197ba000.recomp.toml")), // S8
    ("010021a0197ba000", include_str!("../../../games/010021a0197ba000.recomp.toml")), // S9
    ("010015101def8000", include_str!("../../../games/010021a0197ba000.recomp.toml")), // NAMCO legendary edition
    ("0100d730260e4000", include_str!("../../../games/010021a0197ba000.recomp.toml")), // KONAMI ANTIQUES edition
    ("01002b901fa74000", include_str!("../../../games/010021a0197ba000.recomp.toml")), // Doraemon & F Characters Edition
    ("01006e8027dae000", include_str!("../../../games/010021a0197ba000.recomp.toml")), // CLIMAX
    ("01009ad023f90000", include_str!("../../../games/010021a0197ba000.recomp.toml")), // CAPCOM CLASSICS edition
    ("0100122023706000", include_str!("../../../games/010021a0197ba000.recomp.toml")), // SNK CLASSICS & NEOGEO edition
    ("01004b100bda2000", include_str!("../../../games/010021a0197ba000.recomp.toml")), // Kemono Friends Picross
    ("010012100e8dc000", include_str!("../../../games/010021a0197ba000.recomp.toml")), // Picross Lord of the Nazarick
    // (the GENESIS & Master System edition has its own: a state machine to keep in one function)
    ("010089701567a000", include_str!("../../../games/010089701567a000.recomp.toml")),
    ("0100f08018840000", include_str!("../../../games/010021a0197ba000.recomp.toml")), // Picross X: Picbits vs Uzboross
    ("01003d2020aba000", include_str!("../../../games/010021a0197ba000.recomp.toml")), // Juufuutei Raden's Guide for Pixel Museum
    ("01004c602018a000", include_str!("../../../games/010021a0197ba000.recomp.toml")), // Records of The Shield Hero
    ("010061501e5c4000", include_str!("../../../games/010021a0197ba000.recomp.toml")), // Logiart Grimoire
];

/// The built-in settings for the game whose ExeFS is `input` (its title id
/// from meta.json beside it, as `extract` writes it).
fn builtin_config(input: &Path) -> Option<(&'static str, &'static str)> {
    let meta = fs::read_to_string(input.parent()?.join("meta.json")).ok()?;
    let v: serde_json::Value = serde_json::from_str(&meta).ok()?;
    let tid = v.get("title_id")?.as_str()?.to_ascii_lowercase();
    if let Some(t) = swrc_profiles::support::FIRERED_LEAFGREEN.iter().find(|t| **t == tid) {
        // Twelve titles, one program: one file of settings.
        return Some((*t, include_str!("../../../games/0100554023408000.recomp.toml")));
    }
    BUILTIN_CONFIGS.iter().find(|(t, _)| *t == tid).copied()
}

fn recomp(r: &Recomp) -> Result<()> {
    // Everything that decides the C goes into `same` (resume.rs): when it
    // is what the last recompile had, and its C files are all still there,
    // they are kept.
    let mut same = resume::RecompInputs::new();
    let cfg = match &r.config {
        Some(p) => {
            let text = fs::read_to_string(p).with_context(|| format!("reading {}", p.display()))?;
            same.add("settings", text.as_bytes());
            swrc_recomp::Config::parse(&text).with_context(|| format!("parsing {}", p.display()))?
        }
        None => match builtin_config(&r.input) {
            Some((tid, text)) => {
                println!("Using the recompile settings for {tid}.");
                same.add("settings", text.as_bytes());
                swrc_recomp::Config::parse(text).with_context(|| format!("parsing the settings for {tid}"))?
            }
            None => swrc_recomp::Config::default(),
        },
    };
    // Addresses the game jumped to with no function there (recorded by the
    // runtime in an earlier run): function entries from now on.
    let mut cfg = cfg;
    if let Ok(text) = fs::read_to_string(r.out.join("learned_functions.txt")) {
        let learned: Vec<u64> = text
            .lines()
            .filter_map(|l| u64::from_str_radix(l.trim().trim_start_matches("0x"), 16).ok())
            .collect();
        if !learned.is_empty() {
            println!("Adding {} function entries learned from earlier runs.", learned.len());
            same.add("learned", text.as_bytes());
            cfg.functions.extend(learned);
        }
    }
    let inputs = if r.input.is_dir() {
        swrc_recomp::read_exefs(&r.input).with_context(|| format!("reading {}", r.input.display()))?
    } else {
        vec![(
            "main".to_string(),
            fs::read(&r.input).with_context(|| format!("reading {}", r.input.display()))?,
        )]
    };
    let mut inputs = inputs;
    // NROs loaded at run time (Super Smash Bros. Ultimate's fighters): after
    // the NSOs, in name order, so their addresses stay the same run to run.
    let nro_dir = r
        .nros
        .clone()
        .or_else(|| r.input.is_dir().then(|| r.input.parent().map(|p| p.join("nro"))).flatten());
    let mut late = 0;
    if let Some(dir) = nro_dir.filter(|d| d.is_dir()) {
        let mut files: Vec<PathBuf> = fs::read_dir(&dir)?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("nro")))
            .collect();
        files.sort();
        for f in files {
            let name = format!("nro:{}", f.file_stem().unwrap_or_default().to_string_lossy());
            inputs.push((name, fs::read(&f).with_context(|| format!("reading {}", f.display()))?));
            late += 1;
        }
    }
    let refs: Vec<(String, &[u8])> = inputs.iter().map(|(n, b)| (n.clone(), b.as_slice())).collect();
    // A broken patch file is left out (and named), not a failed Prepare.
    let (patches, skipped) = swrc_recomp::patch::read_dirs_lenient(&r.patches);
    for why in &skipped {
        eprintln!("Code patch left out: {why}");
    }
    let names: Vec<&str> = inputs.iter().filter(|(n, _)| !n.starts_with("nro:")).map(|(n, _)| n.as_str()).collect();
    if late > 0 {
        println!("With {late} NROs the program loads itself (nn::ro).");
    }
    if !patches.is_empty() {
        println!("Found {} IPS/pchtxt code patches.", patches.len());
    }
    let code: u64 = inputs.iter().map(|(_, b)| b.len() as u64).sum();
    for (name, bytes) in &inputs {
        same.add(name, bytes);
    }
    for p in &patches {
        same.add("patch", p.sha256.as_bytes());
    }
    for why in &skipped {
        same.add("patch left out", why.as_bytes());
    }
    let npdm_bytes = if r.input.is_dir() { fs::read(r.input.join("main.npdm")).unwrap_or_default() } else { Vec::new() };
    same.add("npdm", &npdm_bytes);
    let same = same.finish();
    if resume::recomp_done(&r.out, &same) {
        println!(
            "The code, its settings and its patches are the same as at the last Prepare, and the C made from them is all there: not converted again ({} of compressed code).",
            megabytes(code)
        );
        return Ok(());
    }
    resume::recomp_begins(&r.out);
    println!("Recompiling {} ({} of compressed code)...", names.join(", "), megabytes(code));
    let started = std::time::Instant::now();
    let mut report = reporter();
    // The C is written as it is generated (Smash's is 7 GB).
    let mut cfg = cfg;
    cfg.stream_dir = Some(r.out.clone());
    // A 32-bit program (main.npdm says so) goes through the AArch32 path;
    // everything else is recompiled exactly as before.
    let is_32bit = r.input.is_dir() && fs::read(r.input.join("main.npdm")).is_ok_and(|b| swrc_recomp::a32::image::npdm_is_32bit(&b));
    let out = if is_32bit {
        println!("This is a 32-bit (AArch32) program: recompiling it as A32.");
        if !patches.is_empty() {
            println!("Code patches are not supported for 32-bit programs yet; ignoring them.");
        }
        swrc_recomp::a32::recomp::recompile_set_with(&refs, &cfg, &mut report)
    } else {
        swrc_recomp::recompile_set_with_patches(&refs, &cfg, &patches, &mut report)
    }
    .with_context(|| format!("recompiling {}", r.input.display()))?;
    println!(
        "Found {} functions and translated {} {} instructions to C in {:.0}s.",
        thousands(out.report.functions as u64),
        thousands(out.report.instructions as u64),
        if is_32bit { "ARM (A32)" } else { "ARM64" },
        started.elapsed().as_secs_f64()
    );
    let c_files = out.files.iter().filter(|f| f.path.ends_with(".c")).count() + out.streamed.len();
    let c_bytes: u64 = out
        .files
        .iter()
        .filter(|f| f.path.ends_with(".c"))
        .map(|f| f.contents.len() as u64)
        .sum::<u64>()
        + out.streamed.iter().map(|(_, n)| n).sum::<u64>();
    println!("Writing {} C files ({})...", thousands(c_files as u64), megabytes(c_bytes));
    swrc_recomp::write_output_with(&out, &r.out, &mut report)?;
    // The process description (main thread stack and priority, title ID).
    let npdm = r.input.join("main.npdm");
    if r.input.is_dir() && npdm.is_file() {
        fs::copy(&npdm, r.out.join("main.npdm")).context("copying main.npdm")?;
    }
    resume::recomp_finished(&r.out, &same);
    let rep = &out.report;
    if rep.modules.len() > 1 {
        let names: Vec<&str> = rep.modules.iter().map(|m| m.name.as_str()).collect();
        println!("modules: {}", names.join(", "));
    }
    println!(
        "recompiled {} functions, {} instructions ({}% supported) to {}",
        rep.functions,
        rep.instructions,
        rep.supported_percent,
        r.out.display()
    );
    for (class, n) in &rep.unimplemented_by_class {
        println!("  unimplemented {class}: {n}");
    }
    if !rep.unresolved_indirect_jumps.is_empty() {
        println!(
            "  {} indirect jumps have no jump table (see recomp_report.json)",
            rep.unresolved_indirect_jumps.len()
        );
    }
    if !rep.suspect_jump_tables.is_empty() {
        println!(
            "  {} of them look like switches the analysis missed (suspect_jump_tables in recomp_report.json): the game stops if it takes one",
            rep.suspect_jump_tables.len()
        );
    }
    if !rep.imports.is_empty() {
        println!("  {} imported symbols need another module", rep.imports.len());
    }
    Ok(())
}
/// Counts the Rust heap for SWRC_MEMLOG (memlog.rs).
#[global_allocator]
static ALLOC: swrc_runtime::memlog::Counting = swrc_runtime::memlog::Counting;

fn main() {
    // Before any thread: Linux game windows on X11 (see prefer_x11).
    swrc_runtime::display::prefer_x11();
    // Before any thread: 8 MB stacks for threads drivers compile shaders on.
    swrc_runtime::display::big_thread_stacks();
    // A panic on any thread is logged with its thread, place and backtrace
    // (a game run also stops with a message: run_module).
    swrc_runtime::panics::install(false);
    if let Err(e) = run() {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    /// Files chosen in the wrong place go where their contents belong;
    /// what can't be placed stays, for the step that opens it to name.
    #[test]
    fn chosen_files_are_sorted_by_what_they_hold() {
        const G: u64 = 0x0100_6A80_0016_E000;
        const OTHER: u64 = 0x0100_0000_0001_0000;
        let base = Holds { game: Some(G), ..Default::default() };
        let update = Holds { update_for: Some(G), ..Default::default() };
        let dlc = Holds { dlc_for: Some(G), ..Default::default() };
        let kinds = |p: &Path| -> Option<Holds> {
            match p.to_str().unwrap() {
                "base.nsp" | "base copy.nsp" => Some(base),
                "update.nsp" => Some(update),
                "dlc1.nsp" | "dlc2.nsp" => Some(dlc),
                "card.xci" => Some(Holds { game: Some(G), update_for: Some(G), ..Default::default() }),
                "other update.nsp" => Some(Holds { update_for: Some(OTHER), ..Default::default() }),
                "other game.nsp" => Some(Holds { game: Some(OTHER), ..Default::default() }),
                _ => None,
            }
        };
        let common = |nsp: &str, update: &[&str], dlc: &[&str]| Common {
            keys: PathBuf::from("prod.keys"),
            title_keys: None,
            nsp: PathBuf::from(nsp),
            update: update.iter().map(PathBuf::from).collect(),
            dlc: dlc.iter().map(PathBuf::from).collect(),
            program: None,
        };
        let sort = |c: Common| {
            let (c, notes) = sorted_roles(&c, &kinds);
            let s = |v: &[PathBuf]| v.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(",");
            (c.nsp.display().to_string(), s(&c.update), s(&c.dlc), notes)
        };
        // Right already: unchanged, nothing said.
        assert_eq!(sort(common("base.nsp", &["update.nsp"], &["dlc1.nsp", "dlc2.nsp"])), ("base.nsp".into(), "update.nsp".into(), "dlc1.nsp,dlc2.nsp".into(), vec![]));
        // Everything given as an update (a window that couldn't tell).
        let (nsp, up, dl, notes) = sort(common("base.nsp", &["dlc1.nsp", "update.nsp", "dlc2.nsp"], &[]));
        assert_eq!((nsp.as_str(), up.as_str(), dl.as_str()), ("base.nsp", "update.nsp", "dlc1.nsp,dlc2.nsp"));
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert!(notes[0].contains("dlc1.nsp is the game's DLC, not an update"), "{notes:?}");
        // The update given as DLC.
        let (_, up, dl, notes) = sort(common("base.nsp", &[], &["update.nsp", "dlc1.nsp"]));
        assert_eq!((up.as_str(), dl.as_str()), ("update.nsp", "dlc1.nsp"));
        assert!(notes[0].contains("update.nsp is the game's update, not DLC"), "{notes:?}");
        // The update chosen as the game, the game among the extras.
        let (nsp, up, dl, notes) = sort(common("update.nsp", &["base.nsp"], &["dlc1.nsp"]));
        assert_eq!((nsp.as_str(), up.as_str(), dl.as_str()), ("base.nsp", "update.nsp", "dlc1.nsp"));
        assert!(notes[0].contains("base.nsp is the base game and update.nsp is its update"), "{notes:?}");
        // The base game twice.
        let (nsp, up, _, notes) = sort(common("base.nsp", &["base copy.nsp", "update.nsp"], &[]));
        assert_eq!((nsp.as_str(), up.as_str()), ("base.nsp", "update.nsp"));
        assert!(notes[0].contains("base copy.nsp is the base game again"), "{notes:?}");
        // A game card with its update on it, and a newer update beside it.
        assert_eq!(sort(common("card.xci", &["update.nsp"], &[])), ("card.xci".into(), "update.nsp".into(), String::new(), vec![]));
        // Not this game's, or unreadable: where it was put (the step that
        // opens it says what it is), and an update alone stays the "game".
        assert_eq!(sort(common("base.nsp", &["other update.nsp", "broken.nsp"], &["other game.nsp"])), ("base.nsp".into(), "other update.nsp,broken.nsp".into(), "other game.nsp".into(), vec![]));
        assert_eq!(sort(common("update.nsp", &[], &[])), ("update.nsp".into(), String::new(), String::new(), vec![]));
        assert_eq!(sort(common("update.nsp", &["other game.nsp"], &[])).0, "update.nsp");
    }

    #[test]
    fn a_modules_input_locations_are_found() {
        // Header, then: id 3 at location 7, id 4 at location 3; 3 is an
        // input variable, 4 an output.
        let w = [0x0723_0203, 0x0001_0000, 0, 8, 0, 4 << 16 | 71, 3, 30, 7, 4 << 16 | 71, 4, 30, 3, 4 << 16 | 59, 1, 3, 1, 4 << 16 | 59, 1, 4, 3];
        assert_eq!(spirv_input_locations(&w), vec![7]);
        assert!(spirv_input_locations(&w[..7]).is_empty());
    }

    /// last_run.log's system block: the cards Vulkan lists, and the compiler
    /// from the game's last build log (also one kept from before).
    #[test]
    fn a_games_log_starts_with_the_system() {
        let g = std::env::temp_dir().join(format!("swrc_cli_block_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&g);
        std::fs::create_dir_all(g.join("recomp")).unwrap();
        std::fs::write(g.join("prepare.1.log"), "── Build ──\nCompiler: clang-cl 22.1\n").unwrap();
        std::fs::write(g.join("prepare.log"), "── Extract ──\nerror: no room\n").unwrap();
        let b = system_block(&g.join("recomp").join("game.dll"));
        println!("{b}");
        assert!(b.starts_with(swrc_profiles::sysinfo::HEADING) && b.contains("Graphics: ") && b.contains("Homeport: swrc "), "{b}");
        assert!(b.contains("C compiler: clang-cl 22.1 (the game's last build)"), "{b}");
        assert!(b.contains("Games drive: "), "{b}");
        let _ = std::fs::remove_dir_all(&g);
    }

    #[test]
    fn exefs_names_are_plain() {
        for ok in ["main", "main.npdm", "rtld", "sdk", "subsdk0"] {
            assert!(safe_name(ok).is_ok(), "{ok}");
        }
        for bad in ["", "..", "a/b", "a\\b", "Q:main", "main:x", "nul", "main."] {
            assert!(safe_name(bad).is_err(), "{bad}");
        }
    }

    /// A Game Freak pack's files come out stored, LZ4 and zlib packed; only
    /// those holding a BNSH are kept.
    #[test]
    fn gfpak_members_are_unpacked() {
        use std::io::Write;
        let shader = [b"BNSH\0\0\0\0".as_slice(), &[7u8; 40]].concat();
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(&shader).unwrap();
        let stored: Vec<(u16, Vec<u8>, usize)> = vec![
            (0, shader.clone(), shader.len()),
            (2, lz4_flex::block::compress(&shader), shader.len()),
            (1, z.finish().unwrap(), shader.len()),
            (0, vec![1, 2, 3], 3),
            (3, vec![9; 8], 40),
        ];
        let table = 0x60;
        let mut b = vec![0u8; table + 0x18 * stored.len()];
        b[0..8].copy_from_slice(b"GFLXPACK");
        b[0x10..0x14].copy_from_slice(&(stored.len() as u32).to_le_bytes());
        b[0x18..0x20].copy_from_slice(&(table as u64).to_le_bytes());
        for (i, (kind, data, size)) in stored.iter().enumerate() {
            let e = table + 0x18 * i;
            let off = b.len();
            b[e + 2..e + 4].copy_from_slice(&kind.to_le_bytes());
            b[e + 4..e + 8].copy_from_slice(&(*size as u32).to_le_bytes());
            b[e + 8..e + 12].copy_from_slice(&(data.len() as u32).to_le_bytes());
            b[e + 0x10..e + 0x18].copy_from_slice(&(off as u64).to_le_bytes());
            b.extend_from_slice(data);
        }
        assert_eq!(gfpak_members(&b), vec![shader.clone(), shader.clone(), shader]);
        assert!(gfpak_members(b"not a pack").is_empty());
    }

    /// The variants of our own play's pipelines are worked out from their
    /// state (nvn::list_variants): each one found has the key the list names.
    #[test]
    fn list_variants_are_found_from_the_pipelines() {
        use std::io::Read;
        let (mut all, mut found) = (0, 0);
        for (title, gz) in KNOWN_PIPELINES {
            // (Keys as the game's own settings make them: Mario Tennis Aces'
            // unsigned float variants, quirks::set_shader_keys.)
            swrc_runtime::vk::shader::set_uflt_max_keys(*title == "0100bde00862a000");
            let mut text = String::new();
            flate2::read::GzDecoder::new(*gz).read_to_string(&mut text).unwrap();
            let (mut n, mut f) = (std::collections::HashSet::new(), std::collections::HashSet::new());
            for l in text.lines().filter(|l| !l.is_empty()) {
                let k = swrc_runtime::vk::pipeline::Key::from_json(&serde_json::from_str(l).unwrap()).unwrap();
                n.extend(k.stages.iter().filter(|s| s.contains("_v")).cloned());
                for (base, extra) in swrc_runtime::nvn::list_variants(&k) {
                    let key = swrc_runtime::vk::shader::Translator::variant_key_of(&base, &extra);
                    assert!(k.stages.contains(&key), "{key} is not one of {:?}", k.stages);
                    f.insert(key);
                }
            }
            println!("{title}: {} of {} variants worked out", f.len(), n.len());
            (all, found) = (all + n.len(), found + f.len());
        }
        println!("all: {found} of {all}");
        assert!(found * 10 >= all * 9, "only {found} of {all} variants worked out");
    }

    #[test]
    fn a_program_started_directly_knows_its_index() {
        // (Absolute where the test runs.)
        let base = Path::new(if cfg!(windows) { "G:/Games/Kingdom Hearts" } else { "/games/Kingdom Hearts" });
        assert_eq!(program_of(&base.join("programs").join("3").join("romfs.bin"), base), 3);
        assert_eq!(program_of(&base.join("romfs.bin"), base), 0);
        assert_eq!(program_of(Path::new("G:/elsewhere/programs/3/romfs.bin"), base), 0);
        assert_eq!(program_of(&base.join("programs").join("x").join("romfs.bin"), base), 0);
    }

    /// Start with (a later program started directly) plays the collection's
    /// saves: saves.json, save pictures and backups are in program 0's
    /// folder, not programs/<N>/.
    #[test]
    fn every_program_of_a_collection_uses_its_folder() {
        // (Absolute where the test runs.)
        let base = Path::new(if cfg!(windows) { "G:/Games/Kingdom Hearts" } else { "/games/Kingdom Hearts" });
        let module = |dir: &Path| dir.join("recomp").join("game.dll");
        assert_eq!(game_folder(&module(base)).as_deref(), Some(base));
        assert_eq!(game_folder(&module(&base.join("programs").join("3"))).as_deref(), Some(base));
        assert_eq!(game_folder(&module(&base.join("programs").join("1"))).as_deref(), Some(base));
        // Not a program folder: the module's own game folder.
        let other = base.join("programs").join("extra");
        assert_eq!(game_folder(&module(&other)).as_deref(), Some(other.as_path()));
        let plain = Path::new(if cfg!(windows) { "G:/Games/3" } else { "/games/3" });
        assert_eq!(game_folder(&module(plain)).as_deref(), Some(plain));
    }

    /// A SARC holding `files`, without names.
    fn sarc(files: &[&[u8]]) -> Vec<u8> {
        let data = 0x14 + 12 + 16 * files.len();
        let mut b = [b"SARC\x14\0\xff\xfe\0\0\0\0".as_slice(), &(data as u32).to_le_bytes(), &[0; 4]].concat();
        b.extend([b"SFAT\x0c\0".as_slice(), &(files.len() as u16).to_le_bytes(), &[0; 4]].concat());
        let mut at = 0u32;
        for f in files {
            b.extend([0, 0, at, at + f.len() as u32].map(u32::to_le_bytes).concat());
            at += f.len() as u32;
        }
        b.extend(files.concat());
        b
    }

    /// A Yaz0 stream of literals only.
    fn yaz(b: &[u8]) -> Vec<u8> {
        let mut o = [b"Yaz0".as_slice(), &(b.len() as u32).to_be_bytes(), &[0; 8]].concat();
        for c in b.chunks(8) {
            o.push(0xff);
            o.extend(c);
        }
        o
    }

    /// A program with a long control section, as `long_control_programs`
    /// reads them: (control section, code).
    fn long_control_program(stage: u32, own: usize, length: usize, fill: u8) -> (Vec<u8>, Vec<u8>) {
        let mut ctl = vec![0u8; own];
        ctl[0..4].copy_from_slice(&[0x34, 0x12, 0x76, 0x98]);
        ctl[0x20..0x24].copy_from_slice(&(own as u32).to_le_bytes());
        ctl[0x700..0x704].copy_from_slice(&(length as u32 - 0x10).to_le_bytes());
        ctl[0x704..0x708].copy_from_slice(&(length as u32).to_le_bytes());
        ctl[0x714..0x718].copy_from_slice(&stage.to_le_bytes());
        ctl[0x900..].fill(b'n');
        let mut code = vec![fill; length];
        code[..0x30].fill(0);
        code[0..4].copy_from_slice(&[if stage == 5 { 0x79 } else { 0x78 }, 0x56, 0x34, 0x12]);
        if stage != 5 {
            // The Maxwell header: a vertex (1, 1) or a pixel (2) program.
            let sph: u32 = if stage == 0 { 1 | 1 << 10 } else { 2 };
            code[0x30..0x34].copy_from_slice(&sph.to_le_bytes());
        }
        (ctl, code)
    }

    #[test]
    fn long_control_programs_are_found_with_their_code_after_or_before() {
        use swrc_runtime::vk::shader::Stage;
        let (v, vc) = long_control_program(0, 0x9a8, 0x100, 0x11);
        let (p, pc) = long_control_program(1, 0xb90, 0x300, 0x22);
        let (c, cc) = long_control_program(5, 0xa30, 0x200, 0x33);
        // Code after (Dread, Unicorn Overlord): at the section's end, or
        // after a record of options; a section with no code isn't one.
        let mut after = vec![0u8; 0x18];
        after.extend(&v);
        after.extend(&vc);
        after.extend([0u8; 0x28]);
        after.extend(&p);
        after.extend(b"\x28\0\0\0\x01\0\0\0fastmath\0\0\0\0true\0\0\0\0");
        after.extend(&pc);
        after.extend(&p);
        let found = long_control_programs(&after);
        assert_eq!(found.iter().map(|x| x.stage).collect::<Vec<_>>(), [Stage::Vertex, Stage::Fragment]);
        assert_eq!(found[0].code.len(), 0x100 - 0x30);
        assert_eq!(found[0].control.len(), 0x880);
        assert_eq!(found[1].code[4], 0x22);
        // Code before, at any offset (Civilization VII), compute programs too.
        let mut first = vec![0u8; 0x1d];
        for (ctl, code) in [(&v, &vc), (&v, &vc), (&p, &pc), (&c, &cc)] {
            first.extend(code);
            first.extend(ctl);
            first.extend(b"\x40\x0c\0\0\0\0\0\0VS_ScreenTri\0");
        }
        let found = long_control_programs(&first);
        assert_eq!(found.iter().map(|x| x.stage).collect::<Vec<_>>(), [Stage::Vertex, Stage::Vertex, Stage::Fragment, Stage::Compute]);
        assert_eq!(found[2].code[4], 0x22);
        assert_eq!((found[3].code.len(), found[3].code[0], found[3].code[0x30]), (0x200, 0x79, 0x33));
        // The same bytes of a control section and its code give the same key
        // wherever they lie.
        assert_eq!(found[0].key(), long_control_programs(&after)[0].key());
        assert!(long_control_programs(&[0u8; 0x2000]).is_empty());
    }

    /// A shader compiler's output file (Skyward Sword HD's Shaders folder):
    /// a pixel and a vertex program, each a control section with its code
    /// behind it; found as they are and inside a gzip, never read as compute.
    #[test]
    fn compiler_output_programs_are_found() {
        use std::io::Write;
        use swrc_runtime::vk::shader::{CONTROL_SIZE, Stage};
        let mut file = vec![0u8; 0x2d0];
        for (sph, length) in [(2u32, 0x100usize), (1 | 1 << 10, 0x200)] {
            let mut control = vec![0u8; CONTROL_SIZE];
            control[..4].copy_from_slice(&[0x34, 0x12, 0x76, 0x98]);
            control[0x20..0x24].copy_from_slice(&(CONTROL_SIZE as u32).to_le_bytes());
            control[0x700..0x704].copy_from_slice(&(length as u32).to_le_bytes());
            control[0x704..0x708].copy_from_slice(&(length as u32).to_le_bytes());
            let mut code = vec![0x11u8; length];
            code[0x30..0x34].copy_from_slice(&sph.to_le_bytes());
            file.extend(control);
            file.extend(code);
        }
        file.extend([0u8; 0x40]);
        let found = compiler_output_programs(&file);
        assert_eq!(found.iter().map(|p| p.stage).collect::<Vec<_>>(), [Stage::Fragment, Stage::Vertex]);
        assert_eq!(found[1].code.len(), 0x200 - 0x30);
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&file).unwrap();
        let packed = gz.finish().unwrap();
        assert_eq!(compiler_output_programs(&packed).len(), 0);
        assert_eq!(compiler_output_programs(&gunzip(&packed).unwrap()).len(), 2);
    }

    /// Super Mario Bros. Wonder's shaders: the zstd streams of four folders.
    #[test]
    fn wonders_shader_streams_are_told_by_folder() {
        for yes in ["Shader/SecredUber.Product.100.product.Nin_NX_NVN.bfsha.zs", "Lib/agl/agl_resource.Nin_NX_NVN.release.sarc.zs", "Effect/static.Nin_NX_NVN.esetb.byml.zs", "Layout/AccountSelect.Nin_NX_NVN.blarc.zs"] {
            assert!(wonder_shader_stream(Path::new(yes)), "{yes}");
        }
        for no in ["Model/PlayerMario.bfres.zs", "Pack/Bootup.Nin_NX_NVN.pack.zs", "Shader/readme.txt", "Voice/Layout.bars.zs"] {
            assert!(!wonder_shader_stream(Path::new(no)), "{no}");
        }
    }

    #[test]
    fn shader_files_are_found_in_nested_archives() {
        let inner = yaz(&sarc(&[b"BAHS-one", b"FRES-not"]));
        let pack = sarc(&[&inner, &yaz(b"FSHA-two"), b"BNSH-three", &yaz(b"FRES-not"), b"abc"]);
        let mut got = Vec::new();
        shader_files(&pack, 0, &mut |b: &[u8]| got.push(b.to_vec()));
        assert_eq!(got, [b"BAHS-one".to_vec(), b"FSHA-two".to_vec(), b"BNSH-three".to_vec()]);
        shader_files(b"Yaz0", 0, &mut |_: &[u8]| panic!("cut short"));
        // A BYML (an effect set) is looked in whole; other files aren't.
        let mut got = 0;
        shader_files(b"YB\x05\0..VFXB", 0, &mut |_: &[u8]| got += 1);
        shader_files(b"BWAV....", 0, &mut |_: &[u8]| got += 1);
        assert_eq!(got, 1);
    }

    #[test]
    fn profile_ids_match_the_runtime_users() {
        for n in 1..20 {
            assert_eq!(swrc_profiles::local_user_id(n), swrc_runtime::services::sdk::user_id(n));
        }
    }

    #[test]
    fn saves_shown_per_profile() {
        let (a, b) = (swrc_profiles::local_user_id(1), swrc_profiles::local_user_id(2));
        let (ha, hb) = (swrc_profiles::hex(&a), swrc_profiles::hex(&b));
        let slots = vec![
            serde_json::json!({ "id": "1", "last_played": 5, "players": [ha] }),
            serde_json::json!({ "id": "2", "last_played": 9, "players": [hb] }),
            serde_json::json!({ "id": "3", "last_played": 7 }),
            serde_json::json!({ "id": "4", "last_played": 1, "players": [ha, hb] }),
        ];
        let ids = |v: Vec<&serde_json::Value>| v.iter().map(|s| s["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
        let mut store = swrc_profiles::Store::default();
        store.add_with_id(a, "A");
        store.add_with_id(b, "B");
        let (mine, others) = slots_for(&slots, &a, &store);
        assert_eq!(ids(mine), ["3", "1", "4"]);
        // Several people on one console: the others' islands after.
        assert_eq!(ids(others), ["2"]);
        assert_eq!(ids(slots_for(&slots, &b, &store).0), ["2", "3", "4"]);
    }

    #[test]
    fn save_backups_copy_skip_empty_and_keep_five() {
        let dir = std::env::temp_dir().join(format!("swrc_backup_test_{}", std::process::id()));
        let (save, backups) = (dir.join("save"), dir.join("save_backups"));
        let _ = fs::remove_dir_all(&dir);
        // Nothing saved yet: no copy.
        fs::create_dir_all(save.join("01006f8002326000").join("device")).unwrap();
        backup_save(&save, &backups);
        assert!(!backups.exists());
        fs::write(save.join("01006f8002326000").join("device").join("main.dat"), b"island").unwrap();
        // Copies under distinct times; the oldest go past five.
        for t in 0..7u64 {
            fs::create_dir_all(&backups).unwrap();
            fs::create_dir_all(backups.join(format!("auto_save_{}", 1_000_000_000 + t))).unwrap();
        }
        backup_save(&save, &backups);
        let mut autos: Vec<String> = fs::read_dir(&backups)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        autos.sort();
        assert_eq!(autos.len(), AUTO_BACKUPS);
        let newest = backups.join(autos.last().unwrap());
        assert_eq!(fs::read(newest.join("01006f8002326000").join("device").join("main.dat")).unwrap(), b"island");
        // Started again with the save unchanged (one the game can't load,
        // say): no new copy, so the good ones stay.
        for _ in 0..3 {
            backup_save(&save, &backups);
        }
        assert_eq!(fs::read_dir(&backups).unwrap().count(), AUTO_BACKUPS);
        assert!(backups.join(autos.first().unwrap()).is_dir());
        // Changed: copied again.
        fs::write(save.join("01006f8002326000").join("device").join("main.dat"), b"islanD").unwrap();
        assert!(!same_tree(&save, &newest));
        // Changed twice in one second: two copies, the first kept whole.
        backup_save(&save, &backups);
        fs::write(save.join("01006f8002326000").join("device").join("main.dat"), b"isLanD").unwrap();
        backup_save(&save, &backups);
        let mut autos: Vec<_> = fs::read_dir(&backups).unwrap().flatten().map(|e| e.path()).collect();
        autos.sort();
        let read = |p: &Path| fs::read(p.join("01006f8002326000").join("device").join("main.dat")).unwrap();
        assert_eq!(read(&autos[autos.len() - 1]), b"isLanD");
        assert_eq!(read(&autos[autos.len() - 2]), b"islanD");
        let _ = fs::remove_dir_all(&dir);
    }

    /// A font archive's header that needs a key area key of generation
    /// 0x13 (system kind), encrypted with `header_key`.
    fn font_nca_header(header_key: &[u8; 32]) -> Vec<u8> {
        use aes::Aes128;
        use cipher::{KeyInit, generic_array::GenericArray};
        let mut h = [0u8; 0xc00];
        h[0x200..0x204].copy_from_slice(b"NCA3");
        h[0x205] = 4; // data
        h[0x207] = 2; // system key area
        h[0x208..0x210].copy_from_slice(&0xc00u64.to_le_bytes());
        h[0x210..0x218].copy_from_slice(&0x0100_0000_0000_0810u64.to_le_bytes());
        h[0x220] = 0x14;
        let xts = xts_mode::Xts128::new(Aes128::new(GenericArray::from_slice(&header_key[..16])), Aes128::new(GenericArray::from_slice(&header_key[16..])));
        for (i, s) in h.as_chunks_mut::<0x200>().0.iter_mut().enumerate() {
            xts.encrypt_sector(s, (i as u128).to_be_bytes());
        }
        h.to_vec()
    }

    /// The chosen prod.keys is older than the emulator's firmware, but the
    /// emulator's own keys sit beside it (yuzu-family: <emu>/keys next to
    /// <emu>/nand): the fonts check takes the missing keys from there.
    /// Game stats, 0.4.14: Linux PCs failed the fonts step with "keys".
    #[test]
    fn fonts_take_missing_keys_from_beside_the_firmware() {
        let dir = std::env::temp_dir().join(format!("swrc-fwkeys-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let emu = dir.join("eden");
        let reg = emu.join("nand").join("system").join("Contents").join("registered");
        fs::create_dir_all(&reg).unwrap();
        let hk = [0x11u8; 32];
        fs::write(reg.join("aa.nca"), font_nca_header(&hk)).unwrap();
        let old = dir.join("old.keys");
        fs::write(&old, format!("header_key = {}\nkey_area_key_system_00 = {}\n", hex::encode(hk), hex::encode([1u8; 16]))).unwrap();
        let check = |keys: &Path| check_fonts(&CheckFonts { keys: keys.to_path_buf(), firmware: reg.clone() });
        let e = check(&old).unwrap_err().to_string();
        assert!(e.starts_with("the firmware needs newer keys"), "{e}");
        fs::create_dir_all(emu.join("keys")).unwrap();
        fs::write(emu.join("keys").join("prod.keys"), format!("header_key = {}\nkey_area_key_system_13 = {}\n", hex::encode(hk), hex::encode([2u8; 16]))).unwrap();
        check(&old).unwrap();
        // The emulator's keys chosen themselves: no difference.
        check(&emu.join("keys").join("prod.keys")).unwrap();
        assert_eq!(keys_beside(&reg), [emu.join("keys").join("prod.keys")]);
        let _ = fs::remove_dir_all(&dir);
    }

    /// The firmware's files as emulators keep them ("<id>.nca/00"), as
    /// plain files, and as a console's NAND does ("registered/000000XX/"),
    /// also when a folder above "registered" is chosen.
    #[test]
    fn firmware_files_found_in_every_layout() {
        let dir = std::env::temp_dir().join(format!("swrc-fw-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let reg = dir.join("nand").join("system").join("Contents").join("registered");
        fs::create_dir_all(reg.join("aa.nca")).unwrap();
        fs::write(reg.join("aa.nca").join("00"), b"x").unwrap();
        fs::write(reg.join("BB.NCA"), b"x").unwrap();
        fs::create_dir_all(reg.join("000000CC").join("cc.nca")).unwrap();
        fs::write(reg.join("000000CC").join("cc.nca").join("00"), b"x").unwrap();
        fs::write(reg.join("readme.txt"), b"x").unwrap();
        let names = |p: &Path| -> Vec<String> {
            firmware_files(p).unwrap().iter().map(|f| f.strip_prefix(&reg).unwrap().to_string_lossy().replace('\\', "/")).collect()
        };
        assert_eq!(names(&reg), ["000000CC/cc.nca/00", "BB.NCA", "aa.nca/00"]);
        assert_eq!(names(&dir.join("nand")), names(&reg));
        assert!(firmware_files(&dir.join("missing")).is_err());
        fs::write(dir.join("Firmware 21.0.0.zip"), b"x").unwrap();
        assert!(zipped_firmware(&dir));
        assert!(!zipped_firmware(&reg));
        // Over a read-only file (fonts copied from a read-only folder).
        let (from, to) = (dir.join("new.bfttf"), dir.join("old.bfttf"));
        fs::write(&from, b"new").unwrap();
        fs::write(&to, b"old").unwrap();
        let mut p = fs::metadata(&to).unwrap().permissions();
        p.set_readonly(true);
        fs::set_permissions(&to, p).unwrap();
        replace_file(&from, &to).unwrap();
        assert_eq!(fs::read(&to).unwrap(), b"new");
        let _ = fs::remove_dir_all(&dir);
    }
}
