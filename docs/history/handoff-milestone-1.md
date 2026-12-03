# switch-recomp — Handoff for Codex

## Project goal

A toolchain for **statically recompiling Nintendo Switch (Switch 1) games** to native PC
code. Users supply their **own** keys (`prod.keys`, optional `title.keys`) dumped from
their own console and **their own** `.nsp` dumps. The project ships **no keys, no
firmware, no game data, and no download links**. It never extracts keys from a console
or firmware.

This handoff covers **Milestone 1** in full and outlines the later milestones.

---

## Hard rules

1. Do not hardcode, embed, generate or download any real Nintendo keys. Tests use
   randomly generated keys and synthetic files only.
2. Commit no `.keys`, `.nsp`, `.nca`, `.xci`, `.tik`, `.nso` or extracted game data.
   Add them to `.gitignore` (see below).
3. Don't use piracy-oriented wording in the code, README or CLI help.
4. Personalized tickets need the console's private RSA key. They are **out of scope**:
   detect them and stop with a clear error.

---

## Environment (user's machine)

- Windows 11, PowerShell / Git Bash
- **Rust 1.100, host `x86_64-pc-windows-msvc`**: the language for this project
- Python 3.14 with `cryptography` (fine for throwaway test-fixture scripts only)
- No C/C++ compiler and no CMake installed
- Project folder: `switch-recomp` in the user folder (contains only this file; nothing is
  scaffolded yet, and it is not a git repo yet)

---

## Milestone 1: `swrc` loader / extractor CLI

### What it must do

```
swrc extract --keys prod.keys [--title-keys title.keys] --nsp game.nsp --out out\
swrc info    --keys prod.keys [--title-keys title.keys] --nsp game.nsp
```

The `extract` command writes:

```
out/
  meta.json          # title id, version, key generation, content list, NSO list
  exefs/main.npdm
  exefs/main.nso     # raw (as stored)
  exefs/main.elf     # decompressed, loadable AArch64 ELF (one per NSO: rtld, main, subsdk*, sdk)
  exefs/<name>.elf
  romfs/...          # full RomFS directory tree
```

The `info` command prints the same information as `meta.json` without writing files.

### Suggested layout (Cargo workspace)

```
switch-recomp/
  Cargo.toml              # workspace
  crates/
    swrc-formats/         # library: keys, pfs0, nca, ticket, nso, romfs, elf writer
    swrc-cli/             # binary "swrc" (clap)
  tests/fixtures/         # generated at test time, never real data
  .gitignore
  README.md
```

Crates: `aes`, `xts-mode`, `ctr`, `cipher`, `lz4_flex` (block decompress), `sha2`,
`clap` (derive), `serde` + `serde_json`, `anyhow`/`thiserror`, `hex`.
Use streaming reads (`Read + Seek`) throughout, because NSPs can be many GB. Never load a
whole NSP or NCA into memory.

### Reference sources (check every offset against these)

- switchbrew.org wiki pages: *NCA*, *PFS0*, *NSO*, *Ticket*, *RomFS*, *IVFC*
- hactool (C) and LibHac (C#): open-source readers of the same formats

The offsets below are a starting point. **Check them against switchbrew before relying
on them**, and write a unit test for each parser.

### Format notes

**Keys file** (`prod.keys` / `title.keys`): lines of `name = hexvalue`. Ignore blank
lines and lines starting with `;` or `#`. Lowercase the names.
Keys needed:
- `header_key` (32 bytes = two AES-128 keys for XTS)
- `key_area_key_application_XX`, `key_area_key_ocean_XX`, `key_area_key_system_XX`
- `titlekek_XX`

`XX` is the 2-digit lowercase hex master-key revision. In `title.keys`, each line is
`rightsid(32 hex) = titlekey(32 hex)`. That key is still encrypted with `titlekek`.
Assume the user's `prod.keys` already contains the **derived** keys. Do not implement
key derivation from master keys or keyblobs.

**NSP = PFS0 container**
- `0x00` magic `PFS0`, `0x04` u32 file count, `0x08` u32 string table size, `0x0C` reserved
- Then N entries × 0x18: u64 data offset, u64 size, u32 name offset, u32 reserved
- Then the string table. File data starts right after it (offsets are relative to that point).
- Contents: `*.nca`, `*.cnmt.nca`, `*.tik`, `*.cert`, and sometimes `*.cnmt.xml`.

**NCA**
- The first `0xC00` bytes are AES-128-**XTS** encrypted with `header_key`, in sector size `0x200`,
  starting at sector 0. **Nintendo's XTS tweak is the sector number in big-endian**
  (standard XTS uses little-endian). Write a custom tweak function, or byte-swap.
- After decryption:
  - `0x200` magic `NCA3` (reject `NCA2`/`NCA0` with a clear "unsupported" error at first)
  - `0x204` distribution type, `0x205` content type (0 Program, 1 Meta, 2 Control, 3 Manual, 4 Data, 5 PublicData)
  - `0x206` old key generation, `0x207` key-area key index (0 application, 1 ocean, 2 system)
  - `0x208` u64 content size, `0x210` u64 program id
  - `0x220` key generation, `0x230` rights id (16 bytes, all zero means no ticket)
  - `0x240` 4 × section entries (0x10 each): u32 start, u32 end, in **0x200-byte media units**
  - `0x280` 4 × SHA-256 hashes of the section headers
  - `0x300` encrypted key area (4 × 16 bytes)
  - `0x400` 4 × section (FS) headers, 0x200 each
- Effective keygen = `max(hdr[0x206], hdr[0x220])`. Master-key revision = `keygen - 1`,
  or 0 when keygen is 0.
- **Content key**:
  - Rights id is zero: decrypt the key area with `key_area_key_<kind>_<rev>` (AES-128-ECB).
    Use key-area slot 2 for CTR sections.
  - Rights id is non-zero: find the title key. First look for the `.tik` in the NSP whose
    rights id matches, then in `title.keys`. Decrypt it with `titlekek_<rev>` (AES-128-ECB).
- **FS header** (per section): `0x02` fs type (0 RomFS, 1 PFS0), `0x03` hash type
  (2 HierarchicalSha256, 3 HierarchicalIntegrity/IVFC), `0x04` encryption type
  (1 none, 2 XTS, 3 CTR, 4 BKTR), `0x08` hash data (0xF8 bytes), `0x140` 8-byte
  section CTR / generation+secure value.
- **AES-CTR IV** for a byte offset `off` in the NCA: upper 8 bytes = section CTR bytes
  **reversed**; lower 8 bytes = `off >> 4` big-endian. Handle reads that don't start on
  a 16-byte boundary.
- BKTR (update/patch NCAs) is **out of scope for M1**: detect it and return an error.
  Base-game NSPs only.
- **ExeFS** = Program NCA section 0, a PFS0 inside a HierarchicalSha256 region. Find the
  PFS0 data offset from the hash data (look up the layout on switchbrew).
- **RomFS** = Program NCA section 1, using HierarchicalIntegrity (IVFC). The real RomFS is
  the last IVFC level. Parse the RomFS directory/file tables and extract the tree.

**Ticket (.tik)**
- `0x00` u32 signature type. For `0x10004` (RSA-2048 SHA-256) the signature data block is
  0x100 bytes plus 0x3C padding, so the ticket body starts at `0x140`. Handle the other
  signature types by their sizes (see switchbrew).
- Body: issuer (0x40), title-key block (0x100), …, title-key type (0 common, 1
  personalized), …, rights id. Get exact offsets from switchbrew.
- Common ticket: the title key is the first 16 bytes of the block.
- **Personalized ticket: return an error** (out of scope).

**NSO → ELF**
- `0x00` magic `NSO0`, `0x0C` u32 flags (bits 0–2: text/ro/data compressed; bits 3–5: hash check)
- Three segment headers (text `0x10`, ro `0x20`, data `0x30`): u32 file offset, u32 memory
  offset, u32 decompressed size
- `0x3C` bss size, `0x40` module id (0x20), `0x60/0x64/0x68` compressed sizes,
  `0xA0` 3 × SHA-256 of the decompressed segments
- Compression is **LZ4 block format** (not frame format).
- If the hash-check flag is set, check each segment's SHA-256.
- Write an ELF64 for AArch64 (`EM_AARCH64` = 183, `ET_DYN`), base address 0, with three
  `PT_LOAD` segments: text `R+X`, ro `R`, data `RW` (memsz includes bss).
  Also emit section headers named `.text`, `.rodata`, `.data`, `.bss`, so Ghidra and
  objdump open it cleanly.
- Optional (nice to have): parse `MOD0` at text+4 to find `.dynamic`, then emit the
  dynamic symbols into `meta.json`. M2 will need these.

### Errors and UX
- Missing key: name the exact key and say "dump it from your own console". Don't
  suggest where to get keys.
- Wrong or garbage keys show up as a bad `NCA3` magic after header decryption. Report it
  as "header_key is incorrect".
- Show progress for large RomFS extraction.

### Testing (required)
- **Unit tests** for each parser, using byte buffers built in the test.
- **Round-trip fixture builder** (Rust test helper, or Python with `cryptography`): generate
  random keys, build a tiny NSP with a Program NCA (PFS0 ExeFS holding a small hand-made
  NSO + `main.npdm` stub, plus a small RomFS), and encrypt it the way real files are
  encrypted (XTS header, CTR sections, an optional ticket). Then run `swrc extract` and
  assert the outputs match exactly.
- `cargo clippy -- -D warnings` and `cargo test` must pass.
- The user can then test it manually on their own dump. Do not ask for or handle real files.

### `.gitignore`
```
/target
/out
*.keys
*.nsp
*.nsz
*.xci
*.nca
*.tik
*.nso
*.nro
*.elf
!tests/fixtures/**/*.rs
```

### Definition of done (M1)
- `cargo build --release` produces `swrc.exe`
- `swrc info` / `swrc extract` work on a base-game NSP with either a common ticket or
  standard (no rights id) crypto
- `main.elf` opens in Ghidra/objdump as AArch64 with correct segments
- All tests pass, the README documents usage and the legal stance, and there is a git repo
  with sensible commits

---

## Later milestones (don't start until M1 is done)

**M2: ARM64 → C recompiler (`swrc-recomp`)**
- Input: an ELF from M1, plus a per-game TOML config (manual function starts, jump-table
  overrides, functions to skip or replace).
- Find functions from symbols, `bl` targets, and the `.init_array`/vtables in `.rodata`.
- Disassemble with a Rust AArch64 decoder (e.g. `yaxpeax-arm`, or `bad64`).
- Output one C function per guest function, working on a `CpuContext` (X0–X30, SP, NZCV,
  V0–V31 as 128-bit, FPCR/FPSR) and a guest memory base pointer.
- Indirect branches (`br`/`blr`) go through a runtime `lookup(addr) -> fnptr` table.
- **Develop it against homebrew `.nro` files first** (legal, no keys needed). Add an NRO loader.
- Will need a C compiler: install LLVM/clang, or MSVC Build Tools.

**M3: Minimal Horizon runtime (`swrc-runtime`)**
- Guest address space, SVC dispatch (memory, threads, sync, `svcOutputDebugString`,
  `svcBreak`), the IPC/HIPC message format, and a few services: `sm:`, `set:sys`,
  `fsp-srv` (backed by the extracted RomFS), `hid` (keyboard/gamepad), `vi:`
  plus a simple framebuffer, and `audout:u`.
- Goal: run simple libnx homebrew natively.

**M4: One target game**
- Pick a single game. Grow HLE service coverage and the GPU layer for it (NVN/Maxwell
  command buffers → Vulkan, Maxwell shaders → SPIR-V). Study Ryujinx's
  architecture (MIT-licensed) for reference.

---

## Open questions for the user
- Which game is the eventual M4 target? (This doesn't affect M1.)
