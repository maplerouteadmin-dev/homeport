//! Plain-language child-process errors and the small clipboard report.

pub const DISCORD_ERROR_CHANNEL_URL: &str = "https://discord.com/channels/1583139524119109725/1584604422930178279";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Explanation {
    pub what: &'static str,
    pub reason: &'static str,
    pub suggestions: &'static [&'static str],
}

const DISK: Explanation = Explanation {
    what: "Homeport ran out of room while making the game.",
    reason: "The drive holding the game's working folder is probably full.",
    suggestions: &["Free some space on that drive.", "Then press Prepare game again."],
};
const MEMORY: Explanation = Explanation {
    what: "Homeport ran out of memory and had to stop.",
    reason: "Preparing or playing this game needed more memory than was available.",
    suggestions: &["Close other large apps and try again.", "Restart the computer if memory is still low."],
};
const GRAPHICS_MEMORY: Explanation = Explanation {
    what: "The game was closed because graphics memory was nearly full.",
    reason: "On this device a game that uses up its graphics memory can freeze the whole device until it is restarted, so Homeport closed the game just before that. A save that was being written was finished first; what was played since the last save is lost.",
    suggestions: &[
        "Close other games and programs, then start the game again.",
        "If you raised Resolution on the Graphics page of the in-game menu, set it lower again.",
        "Restart the device if it happens again right away.",
    ],
};
const KEYS: Explanation = Explanation {
    what: "Homeport could not open the game with the selected keys.",
    reason: "The keys file may be missing, old, or from a different console setup.",
    suggestions: &["Choose your prod.keys file again.", "If needed, dump fresh keys from your own console, then press Prepare game again."],
};
const DUMP: Explanation = Explanation {
    what: "This game dump does not match what Homeport expected.",
    reason: "It may be incomplete, an update instead of the base game, or a game version Homeport does not support yet.",
    suggestions: &["Check that the base game dump and its updates belong together.", "Use the supported game version, then press Prepare game again."],
};
const NOT_SUPPORTED: Explanation = Explanation {
    what: "Homeport doesn't prepare this game, or this version of it.",
    reason: "Each game, and each update of it, needs its own work before it plays. The details say which version it needs.",
    suggestions: &[
        "If the details name an update, add that update file and press Prepare game again.",
        "For a game Homeport doesn't support yet, ask for it in #game-requests on our Discord (or give it a thumbs-up there). #supported-games lists every game and the update it needs.",
    ],
};
const COMPILER_MISSING: Explanation = Explanation {
    what: "Homeport could not find the tools it needs to build the game.",
    reason: "The compiler setup may not have finished or may have been removed.",
    suggestions: &["Press Prepare game again and allow the compiler setup to finish.", "Update Homeport if setup keeps stopping."],
};
const COMPILER_FAILED: Explanation = Explanation {
    what: "Homeport could not finish building the game.",
    reason: "The compiler stopped before the game program was ready.",
    suggestions: &["Press Prepare game again.", "Check that the drive has plenty of free space.", "Update Homeport if it fails again."],
};
const PREPARE_AGAIN: Explanation = Explanation {
    what: "The game reached a part Homeport had not prepared yet.",
    reason: "Homeport learned about that part while the game was running.",
    suggestions: &["Press Prepare game again, then retry the same place."],
};
const GAME_CRASH: Explanation = Explanation {
    what: "The game stopped unexpectedly.",
    reason: "The game or Homeport hit a problem while it was running.",
    suggestions: &["Press Prepare game again.", "Update Homeport, then try once more."],
};
const NO_ROOM: Explanation = Explanation {
    what: "There isn't enough free space on the drive to prepare this game.",
    reason: "Homeport checks before it writes anything; the details say how much the game needs and how much is free.",
    suggestions: &["Free up the space the details name, or choose a games folder on a drive with more room.", "Then press Prepare game again."],
};
const DUMP_MISSING: Explanation = Explanation {
    what: "Homeport couldn't open the game's file.",
    reason: "It may have been moved or renamed, or it is on a drive or SD card that isn't there right now.",
    suggestions: &["Check that the drive or card with the game is in, or choose the game file again.", "Then press Prepare game again."],
};
// The console fonts step (swrc fonts says which of these it was).
const FONTS_NO_FIRMWARE: Explanation = Explanation {
    what: "Homeport couldn't find your console's firmware to take the fonts from.",
    reason: "Games need the Switch's own fonts, and Homeport takes them from console firmware installed in an emulator (Ryujinx or a yuzu-family one), or from a folder you chose.",
    suggestions: &[
        "Install your console's firmware in Ryujinx or a yuzu-family emulator.",
        "Or choose the firmware folder (or a folder of .bfttf fonts) in Troubleshooting tools, then press Prepare game again.",
    ],
};
const FONTS_KEYS: Explanation = Explanation {
    what: "Homeport couldn't open the console firmware with your keys.",
    reason: "The firmware is probably newer than your prod.keys file.",
    suggestions: &["Dump fresh keys from your own console (or install the firmware that matches your keys).", "Then press Prepare game again."],
};
const FONTS_NONE: Explanation = Explanation {
    what: "Homeport found console firmware, but no fonts in it.",
    reason: "The folder may hold only part of the firmware, or not the console's system files.",
    suggestions: &["Install the whole firmware again in your emulator.", "Or choose a folder of .bfttf fonts in Troubleshooting tools, then press Prepare game again."],
};
const FONTS_UNREADABLE: Explanation = Explanation {
    what: "Homeport couldn't read the fonts in your console firmware.",
    reason: "A firmware file may be damaged, or of a newer kind Homeport can't read yet.",
    suggestions: &["Install the firmware again in your emulator.", "Update Homeport if it happens again."],
};
const FONTS_COPY: Explanation = Explanation {
    what: "Homeport couldn't copy the fonts into the game's folder.",
    reason: "The folder may be read-only, or another program may hold it.",
    suggestions: &["Check that the game's folder can be written to.", "Then press Prepare game again."],
};
/// What Homeport says when it looked for firmware itself and found none
/// (before Prepare starts).
pub const NO_FIRMWARE_MESSAGE: &str = "Homeport needs your console's fonts, and couldn't find console firmware to take them from. \
                        Install your console's firmware in Ryujinx or a yuzu-family emulator, or choose the firmware \
                        folder (or a folder of .bfttf fonts) in Troubleshooting tools.";
const UNKNOWN: Explanation = Explanation {
    what: "Homeport could not finish this step.",
    reason: "Something unexpected stopped it.",
    suggestions: &["Try the step again.", "Update Homeport if it happens again."],
};

/// The explanation's kind, for game stats (none of its words).
pub fn kind(e: &Explanation) -> swrc_profiles::gamestats::PrepareError {
    use swrc_profiles::gamestats::PrepareError as P;
    match *e {
        DISK => P::Disk,
        MEMORY => P::Memory,
        KEYS => P::Keys,
        DUMP => P::Dump,
        NOT_SUPPORTED => P::NotSupported,
        COMPILER_MISSING => P::NoCompiler,
        COMPILER_FAILED => P::CompilerFailed,
        NO_ROOM => P::NotEnoughSpace,
        DUMP_MISSING => P::DumpNotFound,
        FONTS_NO_FIRMWARE => P::NoFirmware,
        FONTS_KEYS => P::Keys,
        FONTS_NONE => P::NoFonts,
        FONTS_UNREADABLE => P::FirmwareUnreadable,
        FONTS_COPY => P::CopyFailed,
        _ => P::Other,
    }
}

/// Turns exit information and familiar log messages into a short explanation.
pub fn classify(step: &str, exit_code: Option<i32>, log: &str) -> Explanation {
    let text = log.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| text.contains(word));
    let code = exit_code.map(|c| c as u32);

    // The disk space step's own check, before anything is written.
    if has(&["to prepare this game: it needs about"]) {
        NO_ROOM
    } else if has(&["no space left", "disk full", "not enough space", "not enough free space", "out of disk space"]) || code == Some(112) {
        DISK
    } else if has(&["graphics memory was nearly full"]) {
        GRAPHICS_MEMORY
    } else if has(&["out of memory", "cannot allocate memory", "memory allocation", "not enough memory", "bad_alloc"])
        || matches!(code, Some(137 | 0xC000_0017))
    {
        MEMORY
    } else if let Some(e) = fonts(step, &text) {
        e
    } else if dump_missing(step, &text) {
        DUMP_MISSING
    } else if has(&["only prepares the games"]) {
        NOT_SUPPORTED
    } else if has(&[
        "prod.keys",
        "missing key",
        "key not found",
        "failed to decrypt",
        "title key",
        "key area key",
    ]) {
        KEYS
    } else if has(&[
        "unsupported game version",
        "unsupported version",
        "select your own dumped game",
        "not a game dump",
        "dump does not match",
        "doesn't match the game",
        "invalid nca",
        "bad nca",
        "title id mismatch",
        // What swrc says of a damaged dump, and of a file of another kind or
        // another game.
        "do not match the dump's hashes",
        "the dump is damaged",
        "not this game",
        "not the base game",
        "is dlc for another game",
        "has no add-on content",
        "has no update program",
        "contains no program",
        "not an .nsp or .xci dump",
        "can't work out the game's size from the dump",
    ]) {
        DUMP
    } else if has(&[
        "compiler not found",
        "could not find a compiler",
        "no c compiler",
        "cl.exe was not found",
        "clang: command not found",
        "cmake: command not found",
    ]) || step.eq_ignore_ascii_case("C compiler")
    {
        COMPILER_MISSING
    } else if step.eq_ignore_ascii_case("Build") || has(&["compiler failed", "linker command failed", "link.exe", "lld-link"]) {
        COMPILER_FAILED
    } else if has(&["no recompiled function", "unrecompiled function"]) {
        PREPARE_AGAIN
    } else if step.eq_ignore_ascii_case("Play") || has(&["host crash", "segmentation fault", "panicked at"]) {
        GAME_CRASH
    } else {
        UNKNOWN
    }
}

/// The steps that open the dump (`swrc check-space` and `extract`) said a
/// file of it isn't there or can't be opened ("opening <file>: ...").
fn dump_missing(step: &str, text: &str) -> bool {
    let steps = ["Disk space", "Extract", "Prepare"];
    if !steps.iter().any(|s| step.eq_ignore_ascii_case(s)) {
        return false;
    }
    text.lines().any(|l| {
        let l = l.trim_start();
        let l = l.strip_prefix("error: ").unwrap_or(l);
        l.starts_with("opening ")
            && ["(os error 2)", "(os error 3)", "(os error 5)", "(os error 13)", "no such file", "cannot find the", "permission denied", "access is denied"].iter().any(|w| l.contains(w))
    })
}

/// Why the console fonts step failed, from what it said (the log from its
/// heading on; `text` in small letters).
fn fonts(step: &str, text: &str) -> Option<Explanation> {
    if !step.eq_ignore_ascii_case("Console fonts") {
        return None;
    }
    let said = text.rfind("── console fonts ──").map_or(text, |at| &text[at..]);
    let has = |w: &str| said.contains(w);
    Some(if has("couldn't find console firmware") || has("no console firmware") {
        FONTS_NO_FIRMWARE
    } else if has("none of the firmware's files open") {
        FONTS_KEYS
    } else if has("no font archives") {
        FONTS_NONE
    } else if has("can't read the firmware's") {
        FONTS_UNREADABLE
    } else if has("couldn't write the fonts") || has("copying the fonts") {
        FONTS_COPY
    } else {
        return None;
    })
}

pub fn game_log_failed(log: &str) -> bool {
    let log = log.to_ascii_lowercase();
    ["host crash", "host stack overflow", "panicked at", "program stopped:", "no recompiled function", "segmentation fault"]
        .iter()
        .any(|sign| log.contains(sign))
}

pub fn text(explanation: Explanation) -> String {
    let tries = explanation
        .suggestions
        .iter()
        .enumerate()
        .map(|(i, suggestion)| format!("{}. {suggestion}", i + 1))
        .collect::<Vec<_>>()
        .join("\n");
    format!("{}\n\nMost likely: {}\n\nTry this:\n{tries}", explanation.what, explanation.reason)
}

pub struct Details<'a> {
    pub title_id: Option<&'a str>,
    pub game_version: Option<&'a str>,
    pub os: &'a str,
    pub gpu: Option<&'a str>,
    pub log: &'a str,
}

/// Makes the clipboard text. Details are present only after explicit opt-in.
pub fn report(version: &str, step: &str, explanation: Explanation, details: Option<Details<'_>>) -> String {
    let mut out = format!(
        "Homeport error\nHomeport version: {version}\nStep: {step}\n\nWhat happened: {}\nMost likely: {}\n",
        explanation.what, explanation.reason
    );
    if let Some(details) = details {
        out.push_str("\nDetails included by the user:\n");
        if let Some(id) = details.title_id {
            out.push_str(&format!("Game title id: {id}\n"));
        }
        if let Some(version) = details.game_version {
            out.push_str(&format!("Game version: {version}\n"));
        }
        out.push_str(&format!("OS: {}\n", details.os));
        if let Some(gpu) = details.gpu {
            out.push_str(&format!("GPU: {gpu}\n"));
        }
        out.push_str("\nLast log lines:\n");
        out.push_str(details.log);
        out.push('\n');
    }
    scrub(&out)
}

/// The program's own last word on why it stopped (its "error: …" line), to
/// show under the explanation.
pub fn cause(log: &str) -> Option<String> {
    log.lines().rev().find_map(|l| l.trim().strip_prefix("error: ")).map(|l| l.trim().to_owned()).filter(|l| !l.is_empty())
}

pub fn last_lines(text: &str, count: usize) -> String {
    let lines = text.lines().rev().take(count).collect::<Vec<_>>();
    lines.into_iter().rev().collect::<Vec<_>>().join("\n")
}

/// Returns a GPU name only when the app's log already named one.
pub fn gpu_name(log: &str) -> Option<String> {
    log.lines().find_map(|line| {
        let lower = line.to_ascii_lowercase();
        let at = lower.find("rendering with")?;
        Some(line[at + "rendering with".len()..].trim_matches([' ', ':', '-']).to_owned()).filter(|s| !s.is_empty())
    })
}

/// Removes common personal or secret-looking data from clipboard reports.
pub fn scrub(text: &str) -> String {
    let mut out = text.to_owned();
    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        let home = home.to_string_lossy();
        if home.len() >= 3 {
            for form in [home.to_string(), home.replace('\\', "/"), home.replace('\\', "\\\\")] {
                out = replace_ascii_case(&out, &form, "~");
            }
        }
    }
    if let Some(user) = std::env::var_os("USERNAME").or_else(|| std::env::var_os("USER")) {
        let user = user.to_string_lossy();
        if user.len() >= 2 {
            out = replace_ascii_case(&out, &user, "<user>");
        }
    }
    out = redact_tokens(&out);
    shorten_paths(&out)
}

fn replace_ascii_case(text: &str, needle: &str, replacement: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let needle = needle.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut from = 0;
    while let Some(relative) = lower[from..].find(&needle) {
        let at = from + relative;
        out.push_str(&text[from..at]);
        out.push_str(replacement);
        from = at + needle.len();
    }
    out.push_str(&text[from..]);
    out
}

fn redact_tokens(text: &str) -> String {
    let text = redact_emails(text);
    let text = redact_ipv4_runs(&text);
    let text = redact_hex_runs(&text);
    let mut out = String::with_capacity(text.len());
    for part in text.split_inclusive(char::is_whitespace) {
        let end = part.trim_end_matches(char::is_whitespace);
        let spacing = &part[end.len()..];
        let (lead, token, tail) = trim_token(end);
        out.push_str(lead);
        if is_long_hex(token) || is_email(token) || is_ip(token) {
            out.push_str("<redacted>");
        } else {
            out.push_str(token);
        }
        out.push_str(tail);
        out.push_str(spacing);
    }
    out
}

fn redact_hex_runs(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at].is_ascii_hexdigit() {
            let start = at;
            while at < bytes.len() && bytes[at].is_ascii_hexdigit() {
                at += 1;
            }
            if at - start >= 32 {
                out.push_str(&text[copied..start]);
                out.push_str("<redacted>");
                copied = at;
            }
        } else {
            at += 1;
        }
    }
    out.push_str(&text[copied..]);
    out
}

fn redact_ipv4_runs(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut at = 0;
    while at < bytes.len() {
        let boundary = at == 0 || (!bytes[at - 1].is_ascii_digit() && bytes[at - 1] != b'.');
        if boundary && bytes[at].is_ascii_digit() {
            let start = at;
            while at < bytes.len() && (bytes[at].is_ascii_digit() || bytes[at] == b'.') {
                at += 1;
            }
            let address = &text[start..at];
            if is_ipv4(address) {
                if at < bytes.len() && bytes[at] == b':' {
                    let port = at + 1;
                    let mut end = port;
                    while end < bytes.len() && bytes[end].is_ascii_digit() {
                        end += 1;
                    }
                    if end > port {
                        at = end;
                    }
                }
                out.push_str(&text[copied..start]);
                out.push_str("<redacted>");
                copied = at;
            }
        } else {
            at += 1;
        }
    }
    out.push_str(&text[copied..]);
    out
}

fn redact_emails(text: &str) -> String {
    let bytes = text.as_bytes();
    let allowed = |byte: u8| byte.is_ascii_alphanumeric() || b"._%+-".contains(&byte);
    let host = |byte: u8| byte.is_ascii_alphanumeric() || b".-".contains(&byte);
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] != b'@' {
            at += 1;
            continue;
        }
        let mut start = at;
        while start > copied && allowed(bytes[start - 1]) {
            start -= 1;
        }
        let mut end = at + 1;
        while end < bytes.len() && host(bytes[end]) {
            end += 1;
        }
        let candidate = &text[start..end];
        if is_email(candidate) {
            out.push_str(&text[copied..start]);
            out.push_str("<redacted>");
            copied = end;
            at = end;
        } else {
            at += 1;
        }
    }
    out.push_str(&text[copied..]);
    out
}

fn trim_token(token: &str) -> (&str, &str, &str) {
    let start = token.find(|c: char| c.is_ascii_alphanumeric() || "/~".contains(c)).unwrap_or(token.len());
    let end = token.rfind(|c: char| c.is_ascii_alphanumeric()).map_or(start, |i| i + 1);
    (&token[..start], &token[start..end], &token[end..])
}

fn is_long_hex(token: &str) -> bool {
    let token = token.strip_prefix("0x").unwrap_or(token);
    token.len() >= 32 && token.chars().all(|c| c.is_ascii_hexdigit())
}

fn is_email(token: &str) -> bool {
    let Some((name, host)) = token.split_once('@') else { return false };
    !name.is_empty() && host.contains('.') && !host.ends_with('.') && !host.contains('@')
}

fn is_ipv4(token: &str) -> bool {
    let address = token.split_once(':').map_or(token, |(address, port)| if port.parse::<u16>().is_ok() { address } else { token });
    let parts = address.split('.').collect::<Vec<_>>();
    parts.len() == 4 && parts.iter().all(|part| !part.is_empty() && part.len() <= 3 && part.parse::<u8>().is_ok())
}

fn is_ip(token: &str) -> bool {
    is_ipv4(token)
        || token.parse::<std::net::IpAddr>().is_ok()
        || token
            .strip_prefix('[')
            .and_then(|token| token.split_once(']'))
            .is_some_and(|(address, tail)| address.parse::<std::net::Ipv6Addr>().is_ok() && (tail.is_empty() || tail.starts_with(':')))
}

fn shorten_paths(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut at = 0;
    while at < bytes.len() {
        let windows = bytes.get(at).is_some_and(u8::is_ascii_alphabetic)
            && bytes.get(at + 1) == Some(&b':')
            && bytes.get(at + 2).is_some_and(|c| *c == b'\\' || *c == b'/');
        let unix = bytes[at] == b'/' && bytes.get(at + 1).is_some_and(|c| *c != b'/');
        if !windows && !unix {
            at += 1;
            continue;
        }
        let quote = at.checked_sub(1).and_then(|i| matches!(bytes[i], b'\'' | b'"').then_some(bytes[i]));
        let mut end = at;
        while end < bytes.len()
            && match quote {
                Some(quote) => bytes[end] != quote && bytes[end] != b'\r' && bytes[end] != b'\n',
                None => !bytes[end].is_ascii_whitespace() && !b"\"'<>|)]]}".contains(&bytes[end]),
            }
        {
            end += 1;
        }
        let candidate = &text[at..end];
        if let Some(name) = candidate.rsplit(['/', '\\']).next().filter(|name| !name.is_empty()) {
            out.push_str(&text[copied..at]);
            out.push_str(name);
            copied = end;
        }
        at = end.max(at + 1);
    }
    out.push_str(&text[copied..]);
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn cause_is_the_last_error_line() {
        assert_eq!(super::cause("a\nerror: first\nb\n  error: missing game file x/swrc_image.bin\nc").as_deref(), Some("missing game file x/swrc_image.bin"));
        assert_eq!(super::cause("no errors here"), None);
    }

    use super::*;

    #[test]
    fn a_game_closed_for_graphics_memory_is_explained() {
        // (The start of vk::room::CLOSED in the runtime.)
        let log = "[vk] 7600 of 8192 MB\nerror: graphics memory was nearly full, so the game was closed\n";
        let e = classify("Play", Some(1), log);
        assert!(e.what.contains("graphics memory"));
        assert!(cause(log).unwrap().starts_with("graphics memory was nearly full"));
    }

    #[test]
    fn maps_known_failures_and_has_a_friendly_fallback() {
        assert_eq!(classify("Extract", Some(1), "write failed: No space left on device"), DISK);
        assert_eq!(classify("Extract", None, "failed to decrypt NCA: missing key"), KEYS);
        assert_eq!(classify("Build", Some(1), "linker stopped"), COMPILER_FAILED);
        assert_eq!(classify("Play", Some(1), ""), GAME_CRASH);
        assert_eq!(classify("Shaders", Some(7), "surprise"), UNKNOWN);
        // Linux's out-of-memory killer (SIGKILL, passed on as 137): a recompile
        // stopped this way said "other" in 0.4.4.
        assert_eq!(kind(&classify("Recompile", Some(137), "Recompiling rtld, main, subsdk0, sdk...")), swrc_profiles::gamestats::PrepareError::Memory);
        // The fonts step: each of swrc fonts' errors its own kind, and an
        // earlier step's words don't count.
        use swrc_profiles::gamestats::PrepareError as P;
        let fonts = |said: &str| kind(&classify("Console fonts", Some(1), &format!("── Extract ──\nno font archives here\n── Console fonts ──\nerror: {said}")));
        assert_eq!(fonts("no console firmware: can't read the folder X: not found"), P::NoFirmware);
        assert_eq!(fonts("no console firmware in X: it has no firmware files (.nca)"), P::NoFirmware);
        assert_eq!(fonts("none of the firmware's files open with these keys (40 in X): the firmware is perhaps newer than prod.keys"), P::Keys);
        assert_eq!(fonts("no font archives found in X (is it a firmware folder, and are these the matching keys?)"), P::NoFonts);
        assert_eq!(fonts("can't read the firmware's archive 0100000000000810 (X): bad section"), P::FirmwareUnreadable);
        assert_eq!(fonts("couldn't write the fonts: X: Access is denied. (os error 5)"), P::CopyFailed);
        assert_eq!(fonts("couldn't write the fonts: X: No space left on device (os error 28)"), P::Disk);
        assert_eq!(fonts("something else"), P::Other);
        assert_eq!(kind(&classify("Console fonts", None, NO_FIRMWARE_MESSAGE)), P::NoFirmware);
        // The disk space step: too little room, a dump not there, a dump
        // that can't be sized; a write that failed is still "disk full".
        let space = |said: &str| kind(&classify("Disk space", Some(1), &format!("── Disk space ──\nerror: {said}")));
        assert_eq!(space("Not enough free space on /run/media/x to prepare this game: it needs about 40.2 GB (game files 30.0 GB), and /run/media/x has 12.1 GB free. Free up 28.1 GB there"), P::NotEnoughSpace);
        assert_eq!(space("opening /run/media/x/Game.nsp: No such file or directory (os error 2)"), P::DumpNotFound);
        assert_eq!(space("opening D:\\Games\\Game.nsp: The system cannot find the file specified. (os error 2)"), P::DumpNotFound);
        assert_eq!(space("can't work out the game's size from the dump: section 1 is cut short"), P::Dump);
        assert_eq!(space("write failed: No space left on device"), P::Disk);
        assert_eq!(space("something else"), P::Other);
        assert_eq!(kind(&classify("Build", Some(1), "opening x.c: No such file or directory (os error 2)")), P::CompilerFailed);
        // What swrc prints (space.rs, main.rs).
        let space = "error: Not enough free space on D: to prepare this game: it needs about 40.2 GB (game files 14.8 GB, converted code about 9.0 GB, 2.0 GB to spare), and D: has 12.0 GB free. Free up 28.2 GB there, or choose a games folder on a drive with more room. Nothing was written.";
        assert_eq!(classify("Disk space", Some(1), space), NO_ROOM);
        for dump in [
            "error: the game's files do not match the dump's hashes (first difference at 0x4000): the dump is damaged, or the update is for another version of the game",
            "error: reading the update's ExeFS: hash level 2 does not match at 0x4000: the dump is damaged or the wrong keys were used",
            "error: the updated game's files do not match the dump's hashes (first difference at 0x10000, in data the update takes from the base game): the base game file is damaged (its own hashes fail there); dump the base game again (base program a.nca, update program b.nca)",
            "error: the updated game's files do not match the dump's hashes (first difference at 0x10000, in the update's own data): the update file is damaged; dump the update again (base program a.nca, update program b.nca)",
            "error: D:\\a.nsp has no update program for this game's program 0100abcd12345000",
            "error: D:\\a.nsp is an update for 0100abcd12340000, not this game (0100abcd12345000)",
            "error: D:\\a.nsp is an update, not the base game: choose the base game, and this as its update",
            "error: D:\\a.nsp is DLC for another game (0100abcd12345000)",
            "error: D:\\a.nsp contains no program",
            "error: reading D:\\a.nsp: not an .nsp or .xci dump: bad magic",
        ] {
            assert_eq!(classify("Extract", Some(1), dump), DUMP, "{dump}");
        }
        let refused = "error: Pokémon Sword needs update 1.3.2; your files are 1.0.0 (no update). Add the 1.3.2 update file and press Prepare game again.\n(Homeport only prepares the games and game versions it supports.)";
        assert_eq!(classify("Prepare", Some(1), refused), NOT_SUPPORTED);
    }

    #[test]
    fn scrubs_secrets_contacts_addresses_and_full_paths() {
        let input = "key aabbccddeeff00112233445566778899 at C:\\work\\private\\build.log /opt/homeport/cache/error.txt 192.168.1.42:7777 2001:db8::1 me@example.com";
        let got = scrub(input);
        assert!(!got.contains("aabbccdd"));
        assert!(!got.contains("192.168"));
        assert!(!got.contains("2001:db8"));
        assert!(!got.contains("example.com"));
        assert!(!got.contains("private"));
        assert!(!got.contains("/opt/homeport"));
        assert!(got.contains("build.log"));
        assert!(got.contains("error.txt"));
        assert_eq!(got.matches("<redacted>").count(), 4);
    }

    #[test]
    fn report_details_are_opt_in_and_log_is_limited_by_the_caller() {
        let plain = report("1.2.3", "Build", COMPILER_FAILED, None);
        assert!(!plain.contains("Game title"));
        assert!(!plain.contains("Last log"));
        let detailed = report(
            "1.2.3",
            "Build",
            COMPILER_FAILED,
            Some(Details { title_id: Some("0100123456789000"), game_version: Some("1.0"), os: "Linux", gpu: Some("Example GPU"), log: "last line" }),
        );
        assert!(detailed.contains("0100123456789000"));
        assert!(detailed.contains("last line"));
    }
}
