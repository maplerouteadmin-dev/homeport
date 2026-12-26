//! Takes what could say whose computer it is out of a log before the player
//! sends it (Homeport's "Send the log"; the server runs it again on what it
//! gets): the user's name and home folder, the computer's name, every path
//! (only a file name Homeport itself makes is kept), addresses on the
//! internet or a home network (IPv4, IPv6, host names, Tailscale names),
//! links and anything like an email address. Each becomes a placeholder:
//! `<user>`, `<home>`, `<computer>`, `<path>`, `<ip>`, `<host>`, `<url>`,
//! `<email>`.
//!
//! It errs on the side of taking out too much: a word after a path can go
//! with it.

/// The most of a log that is sent (its end).
pub const MAX_LOG: usize = 48 * 1024;

/// What is known on this computer to be the player's own: replaced
/// wherever it is, before the general rules.
#[derive(Clone, Debug, Default)]
pub struct Known {
    /// (value, placeholder), longest first.
    values: Vec<(String, &'static str)>,
}

/// Names too common to stand for anyone (a Steam Deck's user is "deck"):
/// left alone outside paths, which go anyway.
const COMMON: &[&str] = &["deck", "user", "users", "admin", "administrator", "root", "home", "steam", "game", "games", "default", "public", "guest", "owner", "pc", "desktop", "laptop", "homeport", "windows", "linux"];

impl Known {
    /// `user`: the account name; `home`: its home folder; `computer`: the
    /// computer's (host) names.
    pub fn new(user: Option<&str>, home: Option<&str>, computer: &[&str]) -> Known {
        let mut values = Vec::new();
        if let Some(h) = home.map(str::trim).filter(|h| h.len() >= 3) {
            let h = h.trim_end_matches(['/', '\\']);
            values.push((h.to_string(), "<home>"));
            values.push((h.replace('\\', "/"), "<home>"));
            values.push((h.replace('/', "\\"), "<home>"));
        }
        let mut word = |v: &str, p: &'static str| {
            let v = v.trim();
            if v.chars().count() >= 3 && !COMMON.contains(&v.to_ascii_lowercase().as_str()) {
                values.push((v.to_string(), p));
            }
        };
        if let Some(u) = user {
            word(u, "<user>");
        }
        for c in computer {
            word(c, "<computer>");
            // "steamdeck.local" and the like: the first part too.
            if let Some((first, _)) = c.split_once('.') {
                word(first, "<computer>");
            }
        }
        values.sort_by_key(|(v, _)| std::cmp::Reverse(v.len()));
        values.dedup();
        Known { values }
    }

    /// This computer's: the account, its home folder and the computer's name.
    pub fn here() -> Known {
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
        let user = env("USERNAME").or_else(|| env("USER")).or_else(|| env("LOGNAME"));
        let home = env("USERPROFILE").or_else(|| env("HOME"));
        let mut computer: Vec<String> = [env("COMPUTERNAME"), env("HOSTNAME"), env("USERDOMAIN")].into_iter().flatten().collect();
        for f in ["/etc/hostname", "/proc/sys/kernel/hostname"] {
            if let Ok(t) = std::fs::read_to_string(f) {
                computer.push(t.trim().to_string());
            }
        }
        let computer: Vec<&str> = computer.iter().map(String::as_str).filter(|c| !c.is_empty()).collect();
        Known::new(user.as_deref(), home.as_deref(), &computer)
    }
}

/// The end of `text`, at most `max` bytes, from a line's start.
pub fn tail(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut at = text.len() - max;
    while !text.is_char_boundary(at) {
        at += 1;
    }
    match text[at..].find('\n') {
        Some(n) if n + 1 < text.len() - at => &text[at + n + 1..],
        _ => &text[at..],
    }
}

/// `text` with everything personal replaced (see the top of this file).
pub fn scrub(text: &str, known: &Known) -> String {
    // Paths, addresses and names first (a user's name inside an email
    // address goes with it), then what is known to be the player's
    // anywhere else.
    let t = text.replace('\r', "");
    let mut t = t.lines().map(scrub_line).collect::<Vec<_>>().join("\n") + if t.ends_with('\n') { "\n" } else { "" };
    for (v, p) in &known.values {
        t = replace_word(&t, v, p);
    }
    t
}

/// Every `value` (in any case) that isn't part of a longer word.
fn replace_word(text: &str, value: &str, with: &str) -> String {
    let lower = text.to_lowercase();
    let v = value.to_lowercase();
    // (Lowercasing may change lengths: then only the exact spelling.)
    let (hay, needle) = if lower.len() == text.len() && v.len() == value.len() { (lower.as_str(), v.as_str()) } else { (text, value) };
    let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    let mut from = 0;
    while let Some(i) = hay[from..].find(needle).map(|i| i + from) {
        let end = i + needle.len();
        let before = text[..i].chars().next_back();
        let after = text[end..].chars().next();
        // A path's value (the home folder) may touch anything.
        let pathy = value.contains(['/', '\\']);
        if pathy || (!word(before) && !word(after)) {
            out.push_str(&text[last..i]);
            out.push_str(with);
            last = end;
        }
        from = end.max(i + 1);
        while !hay.is_char_boundary(from) {
            from += 1;
        }
    }
    out.push_str(&text[last..]);
    out
}

/// File endings Homeport's own files have: a path's last part is kept when
/// it is one of these, made only of plain letters.
const KEPT: &[&str] = &[
    "c", "h", "o", "obj", "lib", "dll", "so", "exe", "rs", "nso", "nro", "nca", "bnsh", "bin", "json", "log", "list", "gz", "sarc", "pack", "bfttf", "txt", "toml", "pdb",
];

/// Ends of host names on a home network or the internet.
const HOST_ENDS: &[&str] = &[".ts.net", ".local", ".lan", ".home", ".internal", ".home.arpa", ".localdomain", ".localhost"];
const TLDS: &[&str] = &[
    "com", "net", "org", "io", "dev", "app", "me", "xyz", "info", "co", "uk", "de", "fr", "ca", "us", "eu", "cloud", "online", "site", "nl", "au", "ru", "jp", "cn", "br", "se", "tv", "gg", "ch", "at", "be", "dk", "fi", "no", "nz",
];

fn scrub_line(line: &str) -> String {
    let c: Vec<char> = line.chars().collect();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    while i < c.len() {
        let prev = if i == 0 { None } else { Some(c[i - 1]) };
        let boundary = prev.is_none_or(|p| !(p.is_alphanumeric() || p == '_' || p == '.' || p == '-'));
        if let Some(n) = url_at(&c, i).filter(|_| boundary) {
            out.push_str("<url>");
            i = n;
        } else if let Some((n, keep)) = path_at(&c, i, prev) {
            out.push_str("<path>");
            if let Some(k) = keep {
                out.push(k.0);
                out.push_str(&k.1);
            }
            i = n;
        } else if let Some(n) = email_at(&c, i).filter(|_| boundary) {
            out.push_str("<email>");
            i = n;
        } else if let Some(n) = ipv4_at(&c, i).filter(|_| boundary) {
            out.push_str("<ip>");
            i = n;
        } else if let Some(n) = ipv6_at(&c, i).filter(|_| boundary || prev == Some('[')) {
            out.push_str("<ip>");
            i = n;
        } else if let Some(n) = host_at(&c, i).filter(|_| boundary) {
            out.push_str("<host>");
            i = n;
        } else {
            // A word that isn't one of the above: as it is, to its end.
            let start = i;
            if c[i].is_alphanumeric() || c[i] == '_' {
                while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_') {
                    i += 1;
                }
            } else {
                i += 1;
            }
            out.extend(&c[start..i]);
        }
    }
    out
}

fn url_at(c: &[char], i: usize) -> Option<usize> {
    let mut j = i;
    if !c.get(j)?.is_ascii_alphabetic() {
        return None;
    }
    while j < c.len() && (c[j].is_ascii_alphanumeric() || "+.-".contains(c[j])) {
        j += 1;
    }
    if c.get(j..j + 3)? != [':', '/', '/'] {
        return None;
    }
    j += 3;
    while j < c.len() && !c[j].is_whitespace() && !"\"'<>`".contains(c[j]) {
        j += 1;
    }
    Some(j)
}

/// A path from `i`: Windows ("C:\..", "C:/.."), a network share
/// ("\\server\share"), Linux ("/home/..", "~/.."). The end and, when it
/// is one of Homeport's files, its last part (with the separator before).
fn path_at(c: &[char], i: usize, prev: Option<char>) -> Option<(usize, Option<(char, String)>)> {
    let sep = |x: char| x == '/' || x == '\\';
    let at = |k: usize| c.get(k).copied();
    let open = prev.is_none_or(|p| p.is_whitespace() || "\"'`=([{<,;:".contains(p));
    let home = c[i..].starts_with(&['<', 'h', 'o', 'm', 'e', '>']) && at(i + 6).is_some_and(sep);
    let start_len = if home {
        7
    } else if at(i)?.is_ascii_alphabetic() && at(i + 1) == Some(':') && at(i + 2).is_some_and(sep) && prev.is_none_or(|p| !p.is_alphanumeric()) {
        3
    } else if at(i) == Some('\\') && at(i + 1) == Some('\\') && at(i + 2).is_some_and(|x| x.is_alphanumeric() || x == '?' || x == '.') && open {
        2
    } else if at(i) == Some('~') && at(i + 1).is_some_and(sep) && open {
        2
    } else if at(i) == Some('/') && open && at(i + 1).is_some_and(|x| x.is_alphanumeric() || "._~$".contains(x)) {
        // At least two parts ("/home/x"): "/O2" or "/c" alone are flags.
        let mut k = i + 1;
        while k < c.len() && !c[k].is_whitespace() && !sep(c[k]) {
            k += 1;
        }
        if !at(k).is_some_and(sep) {
            return None;
        }
        1
    } else {
        return None;
    };
    let mut j = i + start_len;
    loop {
        let Some(x) = at(j) else { break };
        // "[v0]" in a dump's name is part of it; a "]" with no "[" ends it.
        let open_brackets = c[i..j].iter().filter(|&&y| y == '[').count() > c[i..j].iter().filter(|&&y| y == ']').count();
        let stop = "\"`<>|;)}*\n\t".contains(x)
            || (x == ']' && !open_brackets)
            || (x == '\'' && !at(j + 1).is_some_and(char::is_alphanumeric))
            || (x == ':' && at(j + 1).is_none_or(|n| n.is_whitespace() || n.is_ascii_digit()))
            || (x == ',' && at(j + 1).is_none_or(char::is_whitespace));
        if stop {
            break;
        }
        if x == ' ' {
            // Past a space only when the path seems to go on: a name with
            // a capital or a number ("Pokemon Shield", "Bob Smith"), or
            // more of it after.
            let next = at(j + 1);
            let word_end = (j + 1..c.len()).find(|&k| c[k].is_whitespace()).unwrap_or(c.len());
            let goes_on = c[j + 1..word_end].iter().any(|&y| sep(y));
            if next.is_some_and(|n| n.is_uppercase() || n.is_ascii_digit() || n == '[') || goes_on {
                if next == Some('(') {
                    break;
                }
                j += 1;
                continue;
            }
            break;
        }
        j += 1;
    }
    // Back off trailing dots (the end of a sentence).
    while j > i + start_len && at(j - 1) == Some('.') {
        j -= 1;
    }
    let text: String = c[i..j].iter().collect();
    let cut = text.rfind(['/', '\\']);
    let keep = cut.and_then(|k| {
        let name = &text[k + 1..];
        let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
        let plain = name.len() <= 48 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b));
        (plain && KEPT.contains(&ext.as_str())).then(|| (text[k..].chars().next().unwrap_or('/'), name.to_string()))
    });
    Some((j, keep))
}

fn email_at(c: &[char], i: usize) -> Option<usize> {
    let local = |x: char| x.is_alphanumeric() || "._%+-".contains(x);
    let mut j = i;
    while j < c.len() && local(c[j]) {
        j += 1;
    }
    if j == i || c.get(j) != Some(&'@') {
        return None;
    }
    let host = j + 1;
    let mut k = host;
    while k < c.len() && (c[k].is_alphanumeric() || ".-".contains(c[k])) {
        k += 1;
    }
    (k > host).then_some(k)
}

fn ipv4_at(c: &[char], i: usize) -> Option<usize> {
    let mut j = i;
    for part in 0..4 {
        let s = j;
        while j < c.len() && c[j].is_ascii_digit() && j - s < 3 {
            j += 1;
        }
        if j == s || c[s..j].iter().collect::<String>().parse::<u32>().ok()? > 255 {
            return None;
        }
        if part < 3 {
            if c.get(j) != Some(&'.') {
                return None;
            }
            j += 1;
        }
    }
    if c.get(j).is_some_and(|x| x.is_ascii_digit() || x.is_alphabetic()) || (c.get(j) == Some(&'.') && c.get(j + 1).is_some_and(|x| x.is_ascii_digit())) {
        return None;
    }
    // A /24 or a :port goes with it.
    if c.get(j) == Some(&'/') && c.get(j + 1).is_some_and(|x| x.is_ascii_digit()) {
        j += 1;
        while j < c.len() && c[j].is_ascii_digit() {
            j += 1;
        }
    }
    Some(j)
}

fn ipv6_at(c: &[char], i: usize) -> Option<usize> {
    let mut j = i;
    while j < c.len() && (c[j].is_ascii_hexdigit() || c[j] == ':' || c[j] == '.') {
        j += 1;
    }
    while j > i && c[j - 1] == '.' {
        j -= 1;
    }
    let run: String = c[i..j].iter().collect();
    let colons = run.matches(':').count();
    let ok = (run.contains("::") || colons >= 3)
        && run.chars().any(|x| x.is_ascii_digit())
        && run.split(':').all(|g| g.len() <= 4 || g.contains('.'))
        && run.split(':').filter(|g| !g.is_empty()).count() >= 1
        && !run.contains(":::");
    if !ok || c.get(j).is_some_and(|x| x.is_alphanumeric() || *x == '_') {
        return None;
    }
    // A zone ("%eth0").
    if c.get(j) == Some(&'%') {
        j += 1;
        while j < c.len() && (c[j].is_alphanumeric() || c[j] == '_' || c[j] == '-') {
            j += 1;
        }
    }
    Some(j)
}

fn host_at(c: &[char], i: usize) -> Option<usize> {
    let mut j = i;
    while j < c.len() && (c[j].is_alphanumeric() || c[j] == '.' || c[j] == '-') {
        j += 1;
    }
    while j > i && c[j - 1] == '.' {
        j -= 1;
    }
    let name: String = c[i..j].iter().collect::<String>().to_ascii_lowercase();
    if !name.contains('.') || !name.chars().next()?.is_alphanumeric() {
        return None;
    }
    let tld = name.rsplit('.').next()?;
    let home = HOST_ENDS.iter().any(|e| name.ends_with(e));
    (home || (TLDS.contains(&tld) && name.len() > tld.len() + 1)).then_some(j)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(t: &str) -> String {
        scrub(t, &Known::new(Some("zebedee"), Some(r"C:\Users\zebedee"), &["ZEBS-PC", "zebs-deck.local"]))
    }

    #[test]
    fn windows_paths_and_the_user() {
        assert_eq!(s("in 'C:\\x\\y.log' and 'D:\\a b\\Bob's.nsp'"), "in '<path>\\y.log' and '<path>'");
        assert_eq!(s(r"error: opening C:\Users\zebedee\Games\Bayonetta 3.nsp: The system cannot find the file (os error 2)"), "error: opening <path>: The system cannot find the file (os error 2)");
        assert_eq!(s(r"C:\Users\zebedee\AppData\Local\Homeport\prepare.log"), r"<path>\prepare.log");
        assert_eq!(s("home is C:/Users/zebedee, user zebedee"), "home is <path>, user <user>");
        // The home folder first, then any other path.
        let t = s(r"opening D:\Switch\Zebedee Smith's dumps\Bayonetta 3 [v0].nsp: Access is denied. (os error 5)");
        assert_eq!(t, "opening <path>: Access is denied. (os error 5)", "{t}");
        let t = s(r#"wrote "A:/Homeport Games/Pokemon Shield/recomp/swrc_funcs_12.c" (3 MB)"#);
        assert_eq!(t, r#"wrote "<path>/swrc_funcs_12.c" (3 MB)"#, "{t}");
        let t = s(r"swrc_funcs_7.c(1201): error C2065: 'x': undeclared, in E:\work\recomp\swrc_funcs_7.c");
        assert_eq!(t, r"swrc_funcs_7.c(1201): error C2065: 'x': undeclared, in <path>\swrc_funcs_7.c", "{t}");
        // The user's name anywhere, in any case; not inside another word.
        assert_eq!(s("signed in as Zebedee; zebedeES stays"), "signed in as <user>; zebedeES stays");
        assert_eq!(s("ZEBS-PC compiled it"), "<computer> compiled it");
    }

    #[test]
    fn network_shares_and_linux_paths() {
        assert_eq!(s(r"reading \\NAS\games\Switch\Smash.xci failed"), r"reading <path> failed");
        assert_eq!(s(r"\\?\C:\very\long\path\x.bin"), r"<path>\x.bin");
        assert_eq!(s("opening /run/media/deck/My Card/Games/Smash Ultimate.nsp: No such file or directory (os error 2)"), "opening <path>: No such file or directory (os error 2)");
        assert_eq!(s("cd /home/zebedee/.local/share/homeport && ./swrc build"), "cd <path> && ./swrc build");
        assert_eq!(s("~/Games/x.log written"), "<path>/x.log written");
        assert_eq!(s("at /tmp/swrc-1234/game.so:12:3"), "at <path>/game.so:12:3");
        // Flags, fractions, Rust's own source places stay.
        assert_eq!(s("cl /O2 /MP 4/40 done and/or crates/swrc-recomp/src/lift.rs:120:5"), "cl /O2 /MP 4/40 done and/or crates/swrc-recomp/src/lift.rs:120:5");
    }

    #[test]
    fn addresses_hosts_and_emails() {
        assert_eq!(s("connecting to 192.168.1.20:8787 and 10.20.30.40"), "connecting to <ip>:8787 and <ip>");
        assert_eq!(s("Homeport 0.4.4, version 1.2.0, 10.0.26100 build"), "Homeport 0.4.4, version 1.2.0, 10.0.26100 build");
        assert_eq!(s("peer fe80::1c2b:3aff:fe4d:5e6f%eth0 and [2001:db8::8a2e:370:7334]:443 and ::1"), "peer <ip> and [<ip>]:443 and <ip>");
        assert_eq!(s("at 12:34:56 in std::io::Error, add::x"), "at 12:34:56 in std::io::Error, add::x");
        assert_eq!(s("server homeport-warm.tailc909b0.ts.net answered; zebs-deck.local too, steamdeck.lan"), "server <host> answered; <host> too, <host>");
        assert_eq!(s("see https://example.com/a?b=c and mail zebedee.smith+x@example.co.uk now"), "see <url> and mail <email> now");
        assert_eq!(s("deck@steamdeck:~$ ls"), "<email>:~$ ls");
        assert_eq!(s("main.rs game.dll prod.keys stay"), "main.rs game.dll prod.keys stay");
    }

    #[test]
    fn the_tail_starts_at_a_line_and_common_names_stay() {
        let t = "first line\nsecond line\nthird\n";
        assert_eq!(tail(t, 12), "third\n");
        assert_eq!(tail(t, 100), t);
        let k = Known::new(Some("deck"), Some("/home/deck"), &["steamdeck"]);
        assert_eq!(scrub("Steam Deck: deck ran /home/deck/x/y.log on steamdeck", &k), "Steam Deck: deck ran <path>/y.log on <computer>");
        assert!(scrub("é ü 中文 ok", &k).contains("中文"));
    }
}
