//! What a build is called. NEXT builds are named `next-N`. The package version stays
//! semver (`1.0.0-next.N`), so Cargo and installers still order one build after another.

/// The name people see for the package version `raw`: `1.0.0-next.3` is `next-3`. Any
/// other version keeps its number.
pub fn name(raw: &str) -> String {
    match raw.split_once("-next.") {
        Some((_, n)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => {
            format!("next-{n}")
        }
        _ => raw.to_string(),
    }
}

/// The product a build of version `raw` belongs to. NEXT runs beside the released FULI,
/// so its window, tray and taskbar entry say which of the two they are.
pub fn product(raw: &str) -> &'static str {
    match raw.contains("-next.") {
        true => "FULI NEXT",
        false => "FULI",
    }
}

/// Product and build in one line, for a window title or a tray tooltip: `FULI NEXT next-3`,
/// `FULI 1.2.3`.
pub fn full_name(raw: &str) -> String {
    match raw.contains("-next.") {
        true => format!("{} {}", product(raw), name(raw)),
        false => format!("{} {raw}", product(raw)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_next_build_says_it_is_next_and_which_one() {
        assert_eq!(product("1.0.0-next.3"), "FULI NEXT");
        assert_eq!(product("1.2.3"), "FULI");
        assert_eq!(full_name("1.0.0-next.3"), "FULI NEXT next-3");
        assert_eq!(full_name("1.2.3"), "FULI 1.2.3");
    }

    #[test]
    fn a_next_build_is_called_next_n_and_a_release_keeps_its_number() {
        assert_eq!(name("1.0.0-next.0"), "next-0");
        assert_eq!(name("1.0.0-next.12"), "next-12");
        assert_eq!(name("1.2.3"), "1.2.3");
        assert_eq!(name("1.0.0-beta.4"), "1.0.0-beta.4");
        assert_eq!(name("1.0.0-next."), "1.0.0-next.");
        assert_eq!(name("1.0.0-next.x1"), "1.0.0-next.x1");
    }
}
