//! UI copy, one file per language under `locales/`.
//!
//! Each file holds `dotted.key = value` lines; `#` starts a comment line and
//! `{name}` marks a placeholder that [`Locale::f`] fills in. Iron rule: plain
//! human language, no internal jargon, enum names or field names.
//!
//! Adding a language: add `locales/<code>.txt`, a `Locale` variant, and one
//! arm in `Locale::source` / `Locale::code`. The window picks the locale from the
//! language FULI detects (see `fuli_domain::lang`).

use std::collections::HashMap;
use std::fmt::Display;
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Locale {
    ZhCn,
    EnUs,
}

type Table = HashMap<&'static str, &'static str>;

impl Locale {
    pub const ALL: [Locale; 2] = [Locale::ZhCn, Locale::EnUs];
    /// Missing keys fall back to this locale, then to the key itself.
    pub const FALLBACK: Locale = Locale::ZhCn;

    /// The file name of this locale's copy, for test messages.
    #[cfg(test)]
    fn code(self) -> &'static str {
        match self {
            Self::ZhCn => "zh-CN",
            Self::EnUs => "en-US",
        }
    }

    /// Raw text of this locale's copy file.
    pub fn source(self) -> &'static str {
        match self {
            Self::ZhCn => include_str!("../locales/zh-CN.txt"),
            Self::EnUs => include_str!("../locales/en-US.txt"),
        }
    }

    fn table(self) -> &'static Table {
        static ZH: OnceLock<Table> = OnceLock::new();
        static EN: OnceLock<Table> = OnceLock::new();
        let cell = match self {
            Self::ZhCn => &ZH,
            Self::EnUs => &EN,
        };
        cell.get_or_init(|| parse(self.source()).into_iter().collect())
    }

    /// Copy for `key`, e.g. `l.s("common.save")`.
    pub fn s(self, key: &'static str) -> &'static str {
        self.table()
            .get(key)
            .or_else(|| Self::FALLBACK.table().get(key))
            .copied()
            .unwrap_or(key)
    }

    /// Copy for `key` with `{name}` placeholders filled from `args`.
    pub fn f(self, key: &'static str, args: &[(&str, &dyn Display)]) -> String {
        let mut out = self.s(key).to_string();
        for (name, value) in args {
            out = out.replace(&format!("{{{name}}}"), &value.to_string());
        }
        out
    }
}

/// Parses a copy file into `(key, value)` pairs in file order.
/// Duplicates are kept so tests can report them.
pub fn parse(src: &'static str) -> Vec<(&'static str, &'static str)> {
    src.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(|line| {
            let (key, value) = line.split_once(" = ")?;
            Some((key.trim(), value.trim()))
        })
        .collect()
}

/// Placeholder names (`{name}`) used in a value, sorted.
pub fn placeholders(value: &str) -> Vec<&str> {
    let mut names: Vec<&str> = value
        .split('{')
        .skip(1)
        .filter_map(|rest| rest.split_once('}').map(|(name, _)| name))
        .filter(|name| !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_'))
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeSet, HashSet};
    use std::path::{Path, PathBuf};

    fn keys(locale: Locale) -> Vec<&'static str> {
        parse(locale.source()).into_iter().map(|(k, _)| k).collect()
    }

    #[test]
    fn resolves_copy_and_falls_back() {
        assert_eq!(Locale::ZhCn.s("nav.board"), "进度看板");
        assert_eq!(Locale::EnUs.s("nav.board"), "Board");
        assert_eq!(Locale::EnUs.s("no.such.key"), "no.such.key");
    }

    #[test]
    fn visible_lines_stay_short_and_free_of_internal_names() {
        for locale in Locale::ALL {
            for (key, value) in parse(locale.source()) {
                assert!(
                    value.chars().count() <= 100,
                    "{key} in {} is over 100 characters",
                    locale.code()
                );
                for jargon in ["waiting_you", "proposal", "_id", "null", "undefined"] {
                    assert!(
                        !value.contains(jargon),
                        "{key} in {} shows `{jargon}`",
                        locale.code()
                    );
                }
            }
        }
    }

    #[test]
    fn fills_placeholders() {
        assert_eq!(placeholders("{a} 和 {b}，{a}"), vec!["a", "b"]);
        assert_eq!(placeholders("{} {:.1}"), Vec::<&str>::new());
        let first = parse(Locale::FALLBACK.source())
            .into_iter()
            .find(|(_, v)| !placeholders(v).is_empty())
            .expect("at least one placeholder key");
        let names = placeholders(first.1);
        let args: Vec<(&str, &dyn Display)> =
            names.iter().map(|n| (*n, &1 as &dyn Display)).collect();
        assert!(!Locale::ZhCn.f(first.0, &args).contains('{'));
    }

    #[test]
    fn every_line_is_a_comment_or_entry() {
        for locale in Locale::ALL {
            for (n, line) in locale.source().lines().enumerate() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                assert!(
                    line.split_once(" = ")
                        .is_some_and(|(k, v)| !k.trim().is_empty() && !v.trim().is_empty()),
                    "{}:{} is not `key = value`: {line}",
                    locale.code(),
                    n + 1
                );
            }
        }
    }

    #[test]
    fn locales_have_same_keys_without_duplicates() {
        let reference: BTreeSet<_> = keys(Locale::FALLBACK).into_iter().collect();
        for locale in Locale::ALL {
            let list = keys(locale);
            let mut seen = HashSet::new();
            let dups: Vec<_> = list.iter().filter(|k| !seen.insert(**k)).collect();
            assert!(
                dups.is_empty(),
                "{} has duplicate keys: {dups:?}",
                locale.code()
            );
            let set: BTreeSet<_> = list.into_iter().collect();
            let missing: Vec<_> = reference.difference(&set).collect();
            let extra: Vec<_> = set.difference(&reference).collect();
            assert!(
                missing.is_empty(),
                "{} is missing {missing:?}",
                locale.code()
            );
            assert!(
                extra.is_empty(),
                "{} has extra keys {extra:?}",
                locale.code()
            );
        }
    }

    #[test]
    fn placeholders_match_across_locales() {
        for (key, value) in parse(Locale::FALLBACK.source()) {
            let expected = placeholders(value);
            for locale in Locale::ALL {
                assert_eq!(
                    placeholders(locale.s(key)),
                    expected,
                    "placeholders differ for `{key}` in {}",
                    locale.code()
                );
            }
        }
    }

    fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                rust_files(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }

    /// Keys passed as literals to `.s("…")` / `.f("…", …)` anywhere in the UI crates.
    fn referenced_keys() -> BTreeSet<String> {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut files = Vec::new();
        for dir in ["../fuli-ui/src", "src"] {
            rust_files(&manifest.join(dir), &mut files);
        }
        let mut found = BTreeSet::new();
        for file in files {
            if file.ends_with("i18n.rs") {
                continue;
            }
            let text = std::fs::read_to_string(&file).unwrap();
            for marker in [".s(", ".f("] {
                for rest in text.split(marker).skip(1) {
                    // rustfmt may move the key onto the next line.
                    let rest = rest.trim_start();
                    if let Some((key, _)) = rest.strip_prefix('"').and_then(|r| r.split_once('"')) {
                        found.insert(key.to_string());
                    }
                }
            }
        }
        found
    }

    #[test]
    fn every_referenced_key_exists_and_every_key_is_used() {
        let defined: BTreeSet<String> = keys(Locale::FALLBACK)
            .into_iter()
            .map(String::from)
            .collect();
        let used = referenced_keys();
        let undefined: Vec<_> = used.difference(&defined).collect();
        let unused: Vec<_> = defined.difference(&used).collect();
        assert!(
            undefined.is_empty(),
            "keys used in code but missing from locales: {undefined:?}"
        );
        assert!(
            unused.is_empty(),
            "keys in locales that no code uses: {unused:?}"
        );
    }
}
