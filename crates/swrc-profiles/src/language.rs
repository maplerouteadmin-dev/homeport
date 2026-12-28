//! The console's languages: the system language list, the games' own
//! (control.nacp) list, which of a game's languages a system language gets
//! (IApplicationFunctions::GetDesiredLanguage) and the region that goes
//! with it. Shared by the runtime (services::set, services::applet) and
//! Homeport's language setting.

/// The system's language codes in SystemLanguage order, as the console lists
/// them (titles turn a language into an index into this list). Firmware
/// before 4.0.0 listed the first 15 (GetAvailableLanguageCodes).
pub const LANGUAGES: [&str; 18] = [
    "ja", "en-US", "fr", "de", "it", "es", "zh-CN", "ko", "nl", "pt", "ru", "zh-TW", "en-GB", "fr-CA", "es-419", "zh-Hans", "zh-Hant", "pt-BR",
];

/// The languages to choose from: the console's list without zh-CN and
/// zh-TW, which firmware 4.0.0 and newer replaced by zh-Hans and zh-Hant
/// (games get the same language from both).
pub fn choosable() -> impl Iterator<Item = &'static str> {
    LANGUAGES.iter().copied().filter(|l| !matches!(*l, "zh-CN" | "zh-TW"))
}

/// The language when none is chosen.
pub const DEFAULT: &str = "en-US";

/// A known system language code, as the console spells it (case and `_`
/// for `-` don't matter).
pub fn known(code: &str) -> Option<&'static str> {
    let want = code.trim().replace('_', "-");
    LANGUAGES.iter().copied().find(|l| l.eq_ignore_ascii_case(&want))
}

/// The languages a game has, from its supported-language flags.
pub fn game_languages(flags: u32) -> Vec<&'static str> {
    (0..APP_LANGUAGES.len()).filter(|i| flags & (1 << i) != 0).map(|i| APP_LANGUAGES[i]).collect()
}

/// A game's supported-language flags from its control.nacp (0x302C), in
/// the prepared game's folder (control/control.nacp); 0 when unknown.
pub fn nacp_flags(nacp: &[u8]) -> u32 {
    nacp.get(0x302C..0x3030).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// The console's region (set GetRegionCode; libnx SetRegion: 0 Japan,
/// 1 USA, 2 Europe, 3 Australia, 4 Hong Kong/Taiwan/Korea, 5 China) that
/// goes with a system language. On a Switch the region comes with the
/// console, not the language; here there is no console, so it is the region
/// whose consoles have that language: Japanese a Japanese console, the
/// American variants the Americas, the European languages Europe, Korean
/// and Chinese the Hong Kong/Taiwan/Korea one (never China's, a separate
/// system with its own services).
pub fn region_for(lang: &str) -> u32 {
    match lang {
        "ja" => 0,
        "en-US" | "fr-CA" | "es-419" | "pt-BR" => 1,
        "en-GB" | "fr" | "de" | "it" | "es" | "nl" | "pt" | "ru" => 2,
        "ko" | "zh-CN" | "zh-TW" | "zh-Hans" | "zh-Hant" => 4,
        _ => 1,
    }
}

pub fn region_name(region: u32) -> &'static str {
    ["Japan", "USA", "Europe", "Australia", "Hong Kong/Taiwan/Korea", "China"].get(region as usize).copied().unwrap_or("?")
}

/// A game's languages (its control.nacp's supported-language flags, bit n =
/// ApplicationLanguage n), in that order, as language codes. The order of
/// the NACP's titles and of ns's ConvertApplicationLanguageToLanguageCode.
pub const APP_LANGUAGES: [&str; 16] = [
    "en-US", "en-GB", "ja", "fr", "de", "es-419", "es", "it", "nl", "fr-CA", "pt", "ru", "ko", "zh-Hant", "zh-Hans", "pt-BR",
];

/// The ApplicationLanguage of a system language (both Chinese spellings
/// are one each).
fn app_language(lang: &str) -> usize {
    let lang = match lang {
        "zh-CN" => "zh-Hans",
        "zh-TW" => "zh-Hant",
        l => l,
    };
    APP_LANGUAGES.iter().position(|l| *l == lang).unwrap_or(0)
}

/// The order a system language's speaker would take a game's languages in,
/// when the game lacks theirs (like the console's ns priority lists, walked
/// against the game's flags): their own; its other variant (English UK/US,
/// French/Canadian French, Spanish/Latin American, Portuguese/Brazilian,
/// Chinese simplified/traditional); then English, British first for the
/// European languages. Whatever else the game has comes after (its first
/// language).
fn preferences(lang: &str) -> Vec<&'static str> {
    let own = APP_LANGUAGES[app_language(lang)];
    let sibling = match own {
        "en-US" => Some("en-GB"),
        "en-GB" => Some("en-US"),
        "fr" => Some("fr-CA"),
        "fr-CA" => Some("fr"),
        "es" => Some("es-419"),
        "es-419" => Some("es"),
        "pt" => Some("pt-BR"),
        "pt-BR" => Some("pt"),
        "zh-Hans" => Some("zh-Hant"),
        "zh-Hant" => Some("zh-Hans"),
        _ => None,
    };
    let european = matches!(own, "en-GB" | "fr" | "de" | "it" | "es" | "nl" | "pt" | "ru");
    let english = if european { ["en-GB", "en-US"] } else { ["en-US", "en-GB"] };
    let mut v = vec![own];
    v.extend(sibling);
    for e in english {
        if !v.contains(&e) {
            v.push(e);
        }
    }
    v
}

/// IApplicationFunctions::GetDesiredLanguage: the language a game should
/// use, from the system language and the game's supported-language flags
/// (control.nacp 0x302C). The system language itself when the game has it,
/// or no flags at all (nothing to go by); otherwise the closest the game
/// has (preferences), else its first language. The second value says why
/// it isn't the system language, for the log.
pub fn desired_language(system: &str, supported: u32) -> (&'static str, Option<String>) {
    let own = APP_LANGUAGES[app_language(system)];
    let has = |l: &str| supported & (1 << app_language(l)) != 0;
    if supported & 0xFFFF == 0 {
        return (own, None);
    }
    if has(own) {
        return (own, None);
    }
    let pick = preferences(system)
        .into_iter()
        .find(|l| has(l))
        .unwrap_or_else(|| APP_LANGUAGES[(supported & 0xFFFF).trailing_zeros() as usize]);
    (pick, Some(format!("this game has no {} ({system}): it uses {} ({pick})", friendly(system), friendly(pick))))
}

/// A language's name as its speakers write it, with the name in English
/// (Homeport shows the same list). Japanese, Korean and Chinese in English
/// only: Homeport's fonts have no CJK letters.
pub fn friendly(code: &str) -> &'static str {
    match code {
        "ja" => "Japanese",
        "en-US" => "English (US)",
        "fr" => "Français (French)",
        "de" => "Deutsch (German)",
        "it" => "Italiano (Italian)",
        "es" => "Español (Spanish, Spain)",
        "zh-CN" | "zh-Hans" => "Chinese (Simplified)",
        "ko" => "Korean",
        "nl" => "Nederlands (Dutch)",
        "pt" => "Português (Portuguese, Portugal)",
        "ru" => "Русский (Russian)",
        "zh-TW" | "zh-Hant" => "Chinese (Traditional)",
        "en-GB" => "English (UK)",
        "fr-CA" => "Français canadien (French, Canada)",
        "es-419" => "Español (Spanish, Latin America)",
        "pt-BR" => "Português do Brasil (Portuguese, Brazil)",
        _ => "?",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flags(langs: &[&str]) -> u32 {
        langs.iter().map(|l| 1u32 << app_language(l)).fold(0, |a, b| a | b)
    }

    #[test]
    fn every_system_language_has_a_game_language() {
        for l in LANGUAGES {
            let own = APP_LANGUAGES[app_language(l)];
            assert!(own == l || (l == "zh-CN" && own == "zh-Hans") || (l == "zh-TW" && own == "zh-Hant"), "{l} -> {own}");
            assert_ne!(friendly(l), "?");
        }
    }

    #[test]
    fn supported_language_is_kept() {
        let all = flags(&APP_LANGUAGES);
        for l in APP_LANGUAGES {
            assert_eq!(desired_language(l, all), (l, None));
        }
        assert_eq!(desired_language("zh-CN", flags(&["en-US", "zh-Hans"])).0, "zh-Hans");
        assert_eq!(desired_language("zh-TW", flags(&["en-US", "zh-Hant"])).0, "zh-Hant");
        // No flags (no control data): the system language as it is.
        assert_eq!(desired_language("de", 0), ("de", None));
    }

    #[test]
    fn falls_back_sensibly() {
        // The other variant first.
        assert_eq!(desired_language("en-GB", flags(&["en-US", "ja"])).0, "en-US");
        assert_eq!(desired_language("fr-CA", flags(&["en-US", "fr"])).0, "fr");
        assert_eq!(desired_language("es-419", flags(&["en-US", "es"])).0, "es");
        assert_eq!(desired_language("pt-BR", flags(&["en-US", "pt"])).0, "pt");
        assert_eq!(desired_language("zh-Hans", flags(&["en-US", "zh-Hant"])).0, "zh-Hant");
        // Then English: British first in Europe, American elsewhere.
        assert_eq!(desired_language("nl", flags(&["en-US", "en-GB", "fr"])).0, "en-GB");
        assert_eq!(desired_language("ko", flags(&["en-US", "en-GB", "ja"])).0, "en-US");
        assert_eq!(desired_language("ru", flags(&["en-US", "ja"])).0, "en-US");
        // A Japan-only game: Japanese.
        let (l, why) = desired_language("fr", flags(&["ja"]));
        assert_eq!(l, "ja");
        assert!(why.unwrap().contains("Français"));
        // Otherwise the game's first language.
        assert_eq!(desired_language("ja", flags(&["de", "it"])).0, "de");
    }

    #[test]
    fn known_codes() {
        assert_eq!(known("FR"), Some("fr"));
        assert_eq!(known("pt_br"), Some("pt-BR"));
        assert_eq!(known("xx"), None);
        assert_eq!(game_languages(flags(&["en-US", "de"])), vec!["en-US", "de"]);
        let mut nacp = vec![0u8; 0x4000];
        nacp[0x302C..0x3030].copy_from_slice(&flags(&["ja", "fr"]).to_le_bytes());
        assert_eq!(game_languages(nacp_flags(&nacp)), vec!["ja", "fr"]);
        assert_eq!(nacp_flags(&[0u8; 16]), 0);
    }

    #[test]
    fn regions() {
        assert_eq!(region_for("en-US"), 1);
        assert_eq!(region_for("ja"), 0);
        assert_eq!(region_for("fr"), 2);
        assert_eq!(region_for("en-GB"), 2);
        assert_eq!(region_for("ko"), 4);
        assert_eq!(region_for("zh-Hans"), 4);
        assert_eq!(region_name(2), "Europe");
    }

}
