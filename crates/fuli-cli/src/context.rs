//! What every command needs to know about where it runs: which pipe the background service
//! listens on, which data folder it uses, where its program is, and the language to speak.
//! Read from flags and the environment once in `main`; tests build it directly so they never
//! change the process environment.

use std::path::PathBuf;

use fuli_domain::lang::{self, Lang};

/// Overrides where the background service program is found.
pub const DAEMON_BIN_ENV: &str = "FULI_DAEMON_BIN";
/// Turns on diagnostics on stderr for the quiet paths (hooks).
pub const DEBUG_ENV: &str = "FULI_DEBUG";

#[derive(Debug, Clone)]
pub struct Context {
    pub ipc_name: String,
    pub data_dir: PathBuf,
    /// The background service program; it may not exist (checked when starting it).
    pub daemon_bin: PathBuf,
    pub lang: Lang,
    pub debug: bool,
}

impl Context {
    /// The context for a real run: flags first, then the environment and the defaults.
    pub fn from_flags(ipc_name: Option<&str>, data_dir: Option<PathBuf>) -> Self {
        Self {
            ipc_name: fuli_ipc::resolve_ipc_name(ipc_name),
            data_dir: data_dir.unwrap_or_else(fuli_domain::paths::data_dir),
            daemon_bin: daemon_bin_from_env(),
            lang: lang::detect(),
            debug: std::env::var(DEBUG_ENV).is_ok_and(|v| !v.trim().is_empty()),
        }
    }
}

/// The program name of the background service on this platform.
pub fn daemon_program_name() -> &'static str {
    if cfg!(windows) {
        "fuli-daemon.exe"
    } else {
        "fuli-daemon"
    }
}

/// `FULI_DAEMON_BIN`, else the service program next to this executable.
fn daemon_bin_from_env() -> PathBuf {
    if let Ok(explicit) = std::env::var(DAEMON_BIN_ENV)
        && !explicit.trim().is_empty()
    {
        return PathBuf::from(explicit.trim());
    }
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(daemon_program_name())))
        .unwrap_or_else(|| PathBuf::from(daemon_program_name()))
}

#[cfg(test)]
pub mod testing {
    //! Fresh, isolated contexts for tests: a unique pipe name, a temp data folder that is
    //! removed on drop, and a service program path that does not exist.

    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::Context;
    use fuli_domain::lang::Lang;

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    /// `fuli-cli-test-<tag>-<pid>-<nanos>-<n>`: unique across parallel tests and processes.
    pub fn unique_name(tag: &str) -> String {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        format!(
            "fuli-cli-test-{tag}-{}-{nanos}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        )
    }

    /// A temp folder removed on drop.
    pub struct TempDir(PathBuf);

    impl TempDir {
        pub fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(unique_name(tag));
            std::fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }

        pub fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A context on its own pipe name and data folder, in English, with no service program.
    pub fn context(tag: &str, data_dir: &Path) -> Context {
        Context {
            ipc_name: unique_name(tag),
            data_dir: data_dir.to_path_buf(),
            daemon_bin: data_dir.join("no-such-service-program"),
            lang: Lang::En,
            debug: false,
        }
    }
}
