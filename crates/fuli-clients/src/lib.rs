//! One folder per client FULI can live in, and the table of what each can do.
//!
//! Everything else in FULI talks to clients through [`registry`]: look a client up with
//! [`get`], read its [`Capabilities`], and use what it offers (setup, hooks, waking a turn,
//! one-shot JSON). Client specifics live only in the client folders below.

pub mod acp;
pub mod capabilities;
mod config_json;
mod error;
pub mod hook_event;
mod image;
pub mod live;
pub mod live_run;
mod npm_shim;
pub mod one_shot;
pub mod policy;
pub mod process;
pub mod registry;
pub mod setup_plan;

pub mod antigravity;
pub mod claude_code;
pub mod codex;
pub mod cursor;
pub mod dsh;
pub mod kiro;
pub mod opencode;
pub mod pi;

pub use capabilities::{Capabilities, ClientInfo};
pub use error::ClientError;
pub use hook_event::{FULI_INTERNAL_ENV, HookEvent, HookEventKind, is_fuli_internal};
pub use live::{Launch, LaunchRequest, LiveEvent, LiveState, LiveTracker, ProviderAdapter};
pub use one_shot::{OneShot, OneShotOutput, OneShotRequest};
pub use process::CommandSpec;
pub use registry::{Client, ClientHooks, ClientSetup, all, capability_table, get, installed};
pub use setup_plan::{AppliedSetup, SetupPlan, apply, undo};

#[cfg(test)]
pub(crate) mod testutil {
    use std::path::{Path, PathBuf};

    /// A fresh folder under the system temp dir, removed on drop. Tests use it as the home
    /// directory so no real client config is ever touched.
    pub(crate) struct TempDir(PathBuf);

    impl TempDir {
        pub(crate) fn new(tag: &str) -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static N: AtomicU64 = AtomicU64::new(0);
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let dir = std::env::temp_dir().join(format!(
                "fuli-clients-{tag}-{}-{nanos}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        pub(crate) fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}
