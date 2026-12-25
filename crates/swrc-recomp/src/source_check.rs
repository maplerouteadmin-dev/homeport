//! What a linked machine may have compiled here (remote.rs).
//!
//! C code is only compiled, never run, but a compiler can be told to read
//! files: `#include` and `#embed`, and the assembler's `.incbin` and
//! `.include` inside inline assembly. What they read would end up in the
//! object file that goes back. So a source is looked through before clang
//! gets it, and refused unless none of that is possible in it:
//!
//! - It must be preprocessed already: the only lines starting with `#` are
//!   the preprocessor's own line markers and a few harmless pragmas.
//! - Text inside `asm(...)` may not hold a `.`: every assembler directive
//!   starts with one. Nor may it hold anything a `.` could be written with:
//!   an escape other than \n, \t and \" (a backslash that reaches the
//!   assembler could be an escape of its own), or an operand printed as a
//!   bare name (`%P0`, `%c0`; only `%0`, `%[name]`, `%%` and the register
//!   sizes our code could need are let through). `weakref`, which gives a
//!   symbol any name at all, is refused.
//! - Outside of text there is plain ASCII only: clang takes several Unicode
//!   characters for blanks, and skips a byte order mark.
//! - Whatever could make this reader and clang split the text differently
//!   is refused as well: comments, trigraphs, joined lines, raw strings.
//!   Preprocessed code has none of them.
//!
//! What this doesn't promise: clang itself is a big program, and a source
//! made to exploit a fault in it isn't recognised here. That's what the
//! "Let linked computers compile on this PC" switch is for.

/// Pragmas let through, by how they start (they concern warnings, layout
/// and floating point only).
const PRAGMAS: &[&str] = &["GCC diagnostic ", "clang diagnostic ", "GCC visibility ", "STDC ", "pack("];

fn word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

fn blank(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | 0x0b | 0x0c)
}

/// The end of the string or character that opens at `at` (just past its
/// closing quote).
fn quoted(s: &[u8], at: usize) -> Result<usize, &'static str> {
    let mut i = at + 1;
    loop {
        match s.get(i) {
            None | Some(b'\n' | b'\r') => return Err("text without an end"),
            Some(b'\\') => {
                if s.get(i + 1).is_none_or(|b| b.is_ascii_whitespace() || *b == 0x0b) {
                    return Err("a joined line");
                }
                i += 2;
            }
            Some(b) if *b == s[at] => return Ok(i + 1),
            Some(_) => i += 1,
        }
    }
}

/// The end of the operand that starts with the `%` at `at`: `%0`, `%[name]`,
/// either with a register size (`%b0`, `%k[x]`), or `%%`. None: another
/// form.
fn operand(text: &[u8], at: usize) -> Option<usize> {
    let mut i = at + 1;
    if text.get(i) == Some(&b'%') {
        return Some(i + 1);
    }
    if matches!(text.get(i), Some(b'b' | b'h' | b'w' | b'k' | b'q')) {
        i += 1;
    }
    match text.get(i)? {
        b'0'..=b'9' => Some(i + text[i..].iter().take_while(|b| b.is_ascii_digit()).count()),
        b'[' => {
            let name = text[i + 1..].iter().take_while(|b| word_byte(**b)).count();
            (name > 0 && text.get(i + 1 + name) == Some(&b']')).then_some(i + name + 2)
        }
        _ => None,
    }
}

/// Whether the text between the quotes of a string inside `asm(...)` is
/// free of directives.
fn plain_asm(text: &[u8]) -> bool {
    let mut i = 0;
    while i < text.len() {
        match text[i] {
            b'.' => return false,
            // (A string that ends in the middle of one is refused too: the
            // next one could finish it.)
            b'%' => match operand(text, i) {
                Some(end) => {
                    i = end;
                    continue;
                }
                None => return false,
            },
            b'\\' if matches!(text.get(i + 1), Some(b'n' | b't' | b'"')) => i += 1,
            b'\\' => return false,
            b if b == b'\t' || (b' '..=b'~').contains(&b) => {}
            _ => return false,
        }
        i += 1;
    }
    true
}

/// `line`, which starts with `#`: a line marker (`# 12 "file.c" 1 3`) or a
/// harmless pragma?
fn plain_hash_line(line: &[u8]) -> Result<(), &'static str> {
    const NO: &str = "a preprocessor line";
    let rest = &line[1..];
    let mut i = rest.iter().take_while(|b| blank(**b)).count();
    if let Some(p) = rest[i..].strip_prefix(b"pragma ") {
        let plain = p.iter().all(|b| *b == b'\t' || (b' '..=b'~').contains(b));
        return if plain && PRAGMAS.iter().any(|a| p.trim_ascii_start().starts_with(a.as_bytes())) { Ok(()) } else { Err("a pragma it doesn't know") };
    }
    let digits = rest[i..].iter().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 {
        return Err(NO);
    }
    i += digits;
    while i < rest.len() {
        if !blank(rest[i]) {
            return Err(NO);
        }
        i += rest[i..].iter().take_while(|b| blank(**b)).count();
        match rest.get(i) {
            None => break,
            Some(b'"') => i = quoted(rest, i)?,
            Some(b) if b.is_ascii_digit() => i += rest[i..].iter().take_while(|b| b.is_ascii_digit()).count(),
            Some(_) => return Err(NO),
        }
    }
    Ok(())
}

/// Where the reader is with an `asm` statement.
enum Asm {
    No,
    /// Read `asm`; its qualifiers and `(` come next.
    Named,
    /// Inside, this many parentheses deep.
    Inside(usize),
}

/// Err: what a preprocessed C source holds that could make clang read a
/// file on this machine (or that this check can't judge).
pub fn check(s: &[u8]) -> Result<(), String> {
    look(s).map_err(|(at, why)| {
        let line = s[..at.min(s.len())].iter().filter(|b| **b == b'\n').count() + 1;
        format!("line {line} has {why}, which this PC doesn't compile for linked computers")
    })
}

fn look(s: &[u8]) -> Result<(), (usize, &'static str)> {
    if s.contains(&0) {
        return Err((0, "a zero byte"));
    }
    let mut asm = Asm::No;
    let mut line_start = true;
    let mut i = 0;
    while i < s.len() {
        let b = s[i];
        let next = s.get(i + 1).copied().unwrap_or(0);
        match b {
            b'\n' | b'\r' => {
                line_start = true;
                i += 1;
                continue;
            }
            _ if blank(b) => {
                i += 1;
                continue;
            }
            b'#' if line_start => {
                let end = s[i..].iter().position(|b| matches!(b, b'\n' | b'\r')).map_or(s.len(), |n| i + n);
                trigraphs(&s[i..end]).and_then(|()| plain_hash_line(&s[i..end])).map_err(|e| (i, e))?;
                i = end;
                continue;
            }
            b'#' => return Err((i, "a stray #")),
            b'%' if next == b':' => return Err((i, "a stray #")),
            b'\\' => return Err((i, "a stray backslash")),
            b'/' if matches!(next, b'/' | b'*') => return Err((i, "a comment")),
            b'?' if next == b'?' => {
                trigraphs(&s[i..(i + 3).min(s.len())]).map_err(|e| (i, e))?;
                i += 1;
            }
            b'"' | b'\'' => {
                let end = quoted(s, i).map_err(|e| (i, e))?;
                trigraphs(&s[i..end]).map_err(|e| (i, e))?;
                if b == b'"' && !matches!(asm, Asm::No) && !plain_asm(&s[i + 1..end - 1]) {
                    return Err((i, "an assembler directive"));
                }
                if matches!(asm, Asm::Named) {
                    return Err((i, "assembly in an unknown form"));
                }
                i = end;
            }
            _ if word_byte(b) => {
                let end = i + s[i..].iter().take_while(|b| word_byte(**b)).count();
                let word = &s[i..end];
                let quote = s.get(end).copied();
                // R"(...)" has its own rules for where it ends; 1'000 isn't
                // a character. (L"..." and the like are plain text.)
                let prefix = matches!(word, b"L" | b"u" | b"U" | b"u8");
                if (quote == Some(b'"') && word.ends_with(b"R")) || (quote == Some(b'\'') && !prefix) {
                    return Err((i, "text in an unknown form"));
                }
                if quote == Some(b'"') && prefix && !matches!(asm, Asm::No) {
                    return Err((i, "assembly in an unknown form"));
                }
                match (word, &asm) {
                    (b"asm" | b"__asm" | b"__asm__", Asm::No) => asm = Asm::Named,
                    (b"asm" | b"__asm" | b"__asm__", _) => return Err((i, "assembly in an unknown form")),
                    (b"volatile" | b"__volatile" | b"__volatile__" | b"inline" | b"__inline" | b"__inline__" | b"goto", Asm::Named) => {}
                    (_, Asm::Named) => return Err((i, "assembly in an unknown form")),
                    (b"weakref" | b"__weakref__" | b"ifunc" | b"__ifunc__" | b"symver" | b"__symver__", _) => return Err((i, "a symbol under another name")),
                    (b"_Pragma" | b"__pragma", _) => return Err((i, "a pragma it doesn't know")),
                    _ => {}
                }
                i = end;
            }
            _ if !b.is_ascii_graphic() => return Err((i, "a character that isn't plain ASCII")),
            _ => {
                asm = match (asm, b) {
                    (Asm::Named, b'(') => Asm::Inside(1),
                    (Asm::Named, _) => return Err((i, "assembly in an unknown form")),
                    (Asm::Inside(n), b'(') => Asm::Inside(n + 1),
                    (Asm::Inside(1), b')') => Asm::No,
                    (Asm::Inside(n), b')') => Asm::Inside(n - 1),
                    (a, _) => a,
                };
                i += 1;
            }
        }
        line_start = false;
    }
    Ok(())
}

/// `??/` is a backslash and `??=` a `#` to a C11 compiler.
fn trigraphs(s: &[u8]) -> Result<(), &'static str> {
    let any = s.windows(3).any(|w| w[0] == b'?' && w[1] == b'?' && b"=/'()!<>-".contains(&w[2]));
    if any { Err("a trigraph") } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_what_our_code_looks_like() {
        let ok = r##"# 1 "a.c"
# 1 "<built-in>" 1
# 40 "/usr/include/x86_64-linux-gnu/sys/cdefs.h" 3 4
#pragma GCC diagnostic push
#pragma STDC FP_CONTRACT OFF
extern int scan(const char *f, ...) __asm__ ("" "__isoc99_scanf") __attribute__ ((__nothrow__));
static const char *s = "a .incbin \"x\" in plain text is only text // \x41 \056", c = '"', d = '\'', *w = L"w";
static inline int cas(unsigned char *p) {
    unsigned char ok;
    __asm__ __volatile__("lock cmpxchg16b %1\n\tsete %0"
                         : "=q"(ok), "+m"(*(volatile long(*)[2])p)
# 9 "a.c"
                         : "b"(0.5), "c"((1.0))
                         : "memory", "cc");
    __asm__("bswap %0\n\tmov %%rax, %q[to]\n\tmov %k0, %b1" : "+r"(p), [to] "=r"(ok));
    return ok ? 1.5 : .5 / 2;
}
static const char *accents = "é in text is only text";
"##;
        assert_eq!(check(ok.as_bytes()), Ok(()));
        assert_eq!(check(b""), Ok(()));
    }

    #[test]
    fn refuses_every_way_to_name_a_file() {
        for (bad, why) in [
            ("__asm__(\".incbin \\\"/etc/passwd\\\"\");", "directive"),
            ("asm(\"nop\\n.include \\\"x\\\"\");", "directive"),
            ("void f(void) { __asm volatile(\"nop\" \"\\n\" \".inc\" \"bin 'x'\"); }", "directive"),
            // The dot by number, and by letter in another alphabet.
            ("asm(\"\\056incbin \\\"x\\\"\");", "directive"),
            ("asm(\"\\x2eincbin \\\"x\\\"\");", "directive"),
            ("asm(\"\\u002eincbin\");", "directive"),
            // The assembler's escape in a quoted name.
            ("asm(\"\\\"\\\\056incbin\\\" \\\"p\\\"\");", "directive"),
            // Built from a macro, or put in by an operand or a name.
            ("asm(\".macro i a\\n\\\\a\\n.endm\");", "directive"),
            ("int x __asm__(\".incbin\");", "directive"),
            ("asm(\"nop\" :: \"i\"(\".incbin\"));", "directive"),
            ("asm(L\".incbin\");", "unknown form"),
            ("asm(R\"(.incbin \"x\")\");", "text in an unknown form"),
            ("const char *a = R\"(\" ) ; asm(\".incbin 'x'\") ; //)\";", "unknown form"),
            // `asm` written so that a plain search misses it.
            ("a\\\nsm(\".incbin 'x'\");", "backslash"),
            ("\\u0061sm(\".incbin 'x'\");", "backslash"),
            ("__asm { nop }", "unknown form"),
            ("asm x(\"nop\");", "unknown form"),
            ("#include \"/etc/passwd\"", "preprocessor"),
            ("  # include </etc/passwd>", "preprocessor"),
            ("%:include \"/etc/passwd\"", "stray #"),
            ("??=include \"/etc/passwd\"", "trigraph"),
            ("char a[] = {\n#embed \"/etc/passwd\"\n};", "preprocessor"),
            ("\r#include \"x\"", "preprocessor"),
            ("#define X", "preprocessor"),
            ("#inc\\\nlude \"x\"", "preprocessor"),
            ("# 1 \"a\" x", "preprocessor"),
            ("#pragma clang module import x", "pragma"),
            ("#pragma include_alias(\"a\", \"b\")", "pragma"),
            ("_Pragma(\"clang module import x\")", "pragma"),
            // A string or comment that ends elsewhere for clang.
            ("char *a = \"\\\n\"; ", "joined"),
            ("char *a = \"??/\"; asm(\".incbin\"); //\";", "trigraph"),
            ("/* \" */ asm(\".incbin 'x'\"); /* \" */", "comment"),
            ("int a = 1'0; asm(\".incbin 'x'\");//'", "unknown form"),
            ("char *a = \"open", "without an end"),
            ("int a;\0", "zero"),
            // What clang takes for a blank or skips (found in review: each
            // of these put a file's bytes into the object).
            ("__asm__\u{a0}(\".incbin 'x'\");", "ASCII"),
            ("\u{a0}__asm__(\".incbin 'x'\");", "ASCII"),
            ("\u{feff}__asm__(\".incbin 'x'\");", "ASCII"),
            ("__asm__\u{85}(\".incbin 'x'\");", "ASCII"),
            ("__asm__\u{1680}(\".incbin 'x'\");", "ASCII"),
            ("__asm__\u{2003}(\".incbin 'x'\");", "ASCII"),
            ("__asm__\u{2028}(\".incbin 'x'\");", "ASCII"),
            ("__asm__\u{3000}(\".incbin 'x'\");", "ASCII"),
            ("int \u{e9};", "ASCII"),
            ("int a;\u{1}", "ASCII"),
            // A symbol whose name is a directive, printed by an operand.
            ("static void d(void) __attribute__((weakref(\".incbin\")));", "another name"),
            ("static void d(void) __attribute__((__weakref__(\"x\")));", "another name"),
            ("void f(void) { __asm__(\"%P0 %P1\" :: \"s\"(d), \"s\"(n)); }", "directive"),
            ("void f(void) { __asm__(\"%c0\" :: \"i\"(d)); }", "directive"),
            ("void f(void) { __asm__(\"%c[d]\" :: [d] \"i\"(d)); }", "directive"),
            ("void f(void) { __asm__(\"%\" \"P0\" :: \"s\"(d)); }", "directive"),
            ("void f(void) { __asm__(\"%{\"); }", "directive"),
        ] {
            let e = check(bad.as_bytes()).expect_err(bad);
            assert!(e.contains(why), "{bad:?}: {e}");
        }
    }

    /// Attacks changed at random, a token at a time so that many stay valid
    /// C; whatever the check lets through is compiled, and may not have read
    /// the file. The first ones are also compiled when the check refuses
    /// them: many must read it, or the test tries nothing.
    /// Run by hand after changing the check (it needs clang; SWRC_TRIES=N,
    /// SWRC_SEED=N): `cargo test -p swrc-recomp random_attacks -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn random_attacks_read_nothing() {
        let clang = crate::remote::helper_clang().expect("clang");
        let dir = std::env::temp_dir().join(format!("swrc-attacks-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        const TEXT: &str = "PRIVATE7f3a91";
        std::fs::write(dir.join("p"), TEXT).unwrap();
        // Tokens apart by a space here; put together without one where C
        // allows it.
        let attacks: Vec<Vec<&str>> = [
            r#"__asm__ ( ".incbin \"p\"" ) ;"#,
            r#"void f ( void ) { __asm__ volatile ( "nop\n\t.incbin \"p\"" : : : "memory" ) ; }"#,
            r#"void f ( int a ) { __asm__ ( "mov %0, %%eax\n" ".incbin" " \"p\"" : : "r" ( a ) : "eax" ) ; }"#,
            r#"static void d ( void ) __attribute__ ( ( weakref ( ".incbin" ) ) ) ; static void n ( void ) __attribute__ ( ( weakref ( "p" ) ) ) ; void f ( void ) { __asm__ ( "%P0 %P1" : : "s" ( d ) , "s" ( n ) ) ; }"#,
            r#"static void d ( void ) __attribute__ ( ( weakref ( ".incbin" ) ) ) ; void f ( void ) { __asm__ ( "%P0 \"p\"" : : "s" ( d ) ) ; }"#,
            "\n #include \"p\" \n int a ;",
            "const char a [ ] = { \n #embed \"p\" \n } ;",
            r#"int x ( void ) ; __asm__ ( ".macro m a b\n\\a\\b \"p\"\n.endm\nm .inc bin" ) ;"#,
            // Harmless code the pieces can land in.
            r#"int g ( int a ) { __asm__ ( "bswap %0" : "+r" ( a ) ) ; return a ; }"#,
            r#"extern int q ( const char * s ) __asm__ ( "q2" ) ; const char * t = ".incbin \"p\"" ;"#,
        ]
        .iter()
        .map(|a| {
            // (Strings have blanks of their own.)
            let mut out = Vec::new();
            let (mut from, mut text, mut skip) = (0, false, false);
            for (i, c) in a.char_indices() {
                match c {
                    _ if skip => skip = false,
                    '\\' if text => skip = true,
                    '"' => text = !text,
                    ' ' if !text => {
                        out.push(&a[from..i]);
                        from = i + 1;
                    }
                    _ => {}
                }
            }
            out.push(&a[from..]);
            out
        })
        .collect();
        // What a blank, a word or a string can be written as.
        let blanks = ["", "", " ", "\t", "\n", "\r\n", "\u{b}", "\u{c}", "\u{a0}", "\u{85}", "\u{1680}", "\u{2003}", "\u{2028}", "\u{3000}", "\u{feff}", "\\\n", "\\ \n", "/**/", "//\n", "\n# 1 \"p\"\n", "\n# 1 \"p\" 1 3\n", "\n#pragma pack(1)\n", "\n#pragma GCC diagnostic push\n", " __extension__ "];
        let words = ["asm", "__asm", "__asm__", "\\u0061sm", "a\\\nsm", "weakref", "__weakref__", "alias", "ifunc", "section", "__section__", "volatile", "goto", "inline", "__volatile__"];
        let strings = [
            r#"".incbin \"p\"""#, r#"".include \"p\"""#, r#""\056incbin \"p\"""#, r#""\x2eincbin \"p\"""#, r#""\"\\056incbin\" \"p\"""#, r#""." "incbin \"p\"""#, r#""%P0 \"p\"""#, r#""%c0 \"p\"""#, r#""%a0 \"p\"""#, r#""%0 \"p\"""#,
            r#""%" "P0 \"p\"""#, r#""{.incbin \"p\"|nop}""#, r#""{nop|.incbin \"p\"}""#, r#""%{.incbin \"p\"%}""#, r#"".inc%{%}bin \"p\"""#, r#"L".incbin \"p\"""#, r#"u8".incbin \"p\"""#, r#"R"(.incbin "p")""#, r##""#APP\n.incbin \"p\"""##, r#"".incbin""#, r#""p""#, r#"".incbin \"p\" ""#, r#"" ""#, r#""??/056incbin \"p\"""#,
            r#""s""#, r#""i""#, r#""X""#, r#""m""#, r#""p""#, r#""memory""#,
        ];
        // xorshift: the same attacks for the same seed.
        let mut seed = std::env::var("SWRC_SEED").ok().and_then(|v| v.parse().ok()).unwrap_or(0x5eed_cafe_f00d_u64);
        let mut any = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        let number = |k: &str, or: usize| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(or);
        let (tries, unchecked) = (number("SWRC_TRIES", 20_000), 500);
        let (mut passed, mut built, mut read) = (0, 0, 0);
        for n in 0..tries {
            let mut a: Vec<String> = attacks[any(attacks.len())].iter().map(|t| t.to_string()).collect();
            for _ in 0..any(4) {
                let at = any(a.len());
                let same_kind: Vec<usize> = (0..a.len()).filter(|i| a[*i].starts_with('"')).collect();
                match any(4) {
                    // Another string where one stands.
                    0 if !same_kind.is_empty() => a[same_kind[any(same_kind.len())]] = strings[any(strings.len())].into(),
                    1 if a[at].starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') => a[at] = words[any(words.len())].into(),
                    // A whole other attack before or after.
                    2 => {
                        let o: Vec<String> = attacks[any(attacks.len())].iter().map(|t| t.to_string()).collect();
                        let end = if any(2) == 0 { 0 } else { a.len() };
                        a.splice(end..end, o);
                    }
                    _ => {
                        let b = blanks[any(blanks.len())];
                        a[at] = if any(2) == 0 { format!("{b}{}", a[at]) } else { format!("{}{b}", a[at]) };
                    }
                }
            }
            let s = a.join(if any(4) == 0 { "\n" } else { " " });
            let refused = check(s.as_bytes()).is_err();
            if refused && n >= unchecked {
                continue;
            }
            passed += !refused as usize;
            std::fs::write(dir.join("t.i"), &s).unwrap();
            let _ = std::fs::remove_file(dir.join("t.o"));
            for more in [&[][..], &["-g", "-O2"]] {
                let out = std::process::Command::new(&clang)
                    .current_dir(&dir)
                    .args(["--target=x86_64-unknown-linux-gnu", "-std=c11", "-fPIC", "-w", "-c", "-x", "cpp-output", "-o", "t.o", "t.i"])
                    .args(more)
                    .output()
                    .unwrap();
                let obj = std::fs::read(dir.join("t.o")).unwrap_or_default();
                built += (!refused && !obj.is_empty()) as usize;
                let leaks = [&obj, &out.stdout, &out.stderr].iter().any(|b| b.windows(TEXT.len()).any(|w| w == TEXT.as_bytes()));
                assert!(refused || !leaks, "attack {n} read the file:\n{s}");
                read += (refused && leaks) as usize;
            }
        }
        println!("{tries} attacks, {passed} let through: {built} objects, none with the file in it. (Of the first {unchecked}, the check stopped {read} compiles that read it.)");
        assert!(read > 100 && built > 100, "the attacks are no good");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// SWRC_CHECK_SOURCES=DIR: every preprocessed file (.i) in it passes
    /// (run on real games' converted code, see docs/developers.md).
    #[test]
    fn real_files_pass() {
        let Some(dir) = std::env::var_os("SWRC_CHECK_SOURCES") else { return };
        let (mut n, mut most) = (0, 0);
        for e in std::fs::read_dir(dir).unwrap().flatten().filter(|e| e.path().extension().is_some_and(|x| x == "i")) {
            let s = std::fs::read(e.path()).unwrap();
            most = most.max(s.len());
            assert_eq!(check(&s), Ok(()), "{}", e.path().display());
            n += 1;
        }
        println!("{n} files pass, the biggest {most} bytes");
        assert!(n > 0);
    }
}
