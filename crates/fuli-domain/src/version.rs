//! What a version is called. NEXT builds are named `next-N`. The package version stays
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

#[cfg(test)]
mod tests {
    use super::*;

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
