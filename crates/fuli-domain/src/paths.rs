//! Where FULI keeps its files. The one place that knows, shared by the daemon, the store
//! and the `fuli` command (which must find the spool without linking the database).

use std::path::PathBuf;

/// Folder name under the per-user data location. A sibling of the released app's folder,
/// never inside it.
pub const DATA_DIR_NAME: &str = "FULI-next";
pub const DATA_DIR_ENV: &str = "FULI_DATA_DIR";

/// The per-user folder FULI keeps everything in.
pub fn data_dir() -> PathBuf {
    if let Ok(explicit) = std::env::var(DATA_DIR_ENV)
        && !explicit.trim().is_empty()
    {
        return PathBuf::from(explicit);
    }
    #[cfg(windows)]
    {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join(DATA_DIR_NAME)
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join("Library")
            .join("Application Support")
            .join(DATA_DIR_NAME)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
            .unwrap_or_else(std::env::temp_dir)
            .join("fuli-next")
    }
}

/// A new file name: builds before the split used `fuli.db` in the same folder; it is
/// left alone.
pub const DB_FILE_NAME: &str = "fuli-next.db";

pub fn db_path(data_dir: &std::path::Path) -> PathBuf {
    data_dir.join(DB_FILE_NAME)
}

/// Hook events wait here while the daemon is not running.
pub fn spool_dir(data_dir: &std::path::Path) -> PathBuf {
    data_dir.join("spool")
}

/// Sessions FULI starts itself (tidying) run in this empty folder. A hook whose working
/// directory is inside it records nothing, even if the environment marker was lost.
pub fn sandbox_dir(data_dir: &std::path::Path) -> PathBuf {
    data_dir.join("sandbox")
}

/// True when `cwd` is the sandbox folder or inside it.
pub fn is_inside_sandbox(data_dir: &std::path::Path, cwd: &str) -> bool {
    let fold = |raw: &str| {
        raw.trim()
            .replace('\\', "/")
            .trim_end_matches('/')
            .to_lowercase()
    };
    let sandbox = fold(&sandbox_dir(data_dir).to_string_lossy());
    let cwd = fold(cwd);
    !sandbox.is_empty() && (cwd == sandbox || cwd.starts_with(&format!("{sandbox}/")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn the_sandbox_check_matches_the_folder_and_what_is_under_it_only() {
        let data = Path::new("C:/Users/someone/AppData/Local/FULI-next");
        assert!(is_inside_sandbox(
            data,
            r"c:\users\someone\appdata\local\fuli-next\sandbox"
        ));
        assert!(is_inside_sandbox(
            data,
            "C:/Users/someone/AppData/Local/FULI-next/sandbox/run-1/"
        ));
        assert!(!is_inside_sandbox(
            data,
            "C:/Users/someone/AppData/Local/FULI-next/sandbox-other"
        ));
        assert!(!is_inside_sandbox(data, "C:/work/project"));
        assert!(!is_inside_sandbox(data, ""));
    }

    #[test]
    fn the_data_folder_is_never_the_released_apps_folder() {
        let dir = data_dir();
        assert!(
            !dir.components()
                .any(|c| c.as_os_str().eq_ignore_ascii_case("fuli")),
            "{dir:?}"
        );
    }
}
