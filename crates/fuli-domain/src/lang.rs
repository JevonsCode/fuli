//! Which language people read FULI's words in. One rule for the `fuli` command, the tray
//! and the window. Decided once per process and passed along, so tests pick a language
//! without touching the environment.

/// Overrides the system language: `zh` or `en`.
pub const LANG_ENV: &str = "FULI_LANG";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Zh,
    En,
}

/// `FULI_LANG` when it names a language, else the system locale, else English.
pub fn detect() -> Lang {
    let explicit = std::env::var(LANG_ENV).ok();
    from_values(explicit.as_deref(), sys_locale::get_locale().as_deref())
}

/// The rule behind [`detect`], on plain values.
pub fn from_values(explicit: Option<&str>, locale: Option<&str>) -> Lang {
    match explicit.map(|v| v.trim().to_lowercase()).as_deref() {
        Some(v) if v.starts_with("zh") => return Lang::Zh,
        Some(v) if v.starts_with("en") => return Lang::En,
        _ => {}
    }
    match locale {
        Some(l) if l.trim().to_lowercase().starts_with("zh") => Lang::Zh,
        _ => Lang::En,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_explicit_choice_wins_then_the_locale_then_english() {
        assert_eq!(from_values(Some("zh"), Some("en-US")), Lang::Zh);
        assert_eq!(from_values(Some("en"), Some("zh-CN")), Lang::En);
        assert_eq!(from_values(Some("fr"), Some("zh-Hans-CN")), Lang::Zh);
        assert_eq!(from_values(None, Some("zh_TW")), Lang::Zh);
        assert_eq!(from_values(None, Some("de-DE")), Lang::En);
        assert_eq!(from_values(None, None), Lang::En);
    }
}
