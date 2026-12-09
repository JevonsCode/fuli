//! The record of the last setup change made to each client, kept in FULI's data folder so
//! `fuli setup --undo` can take it back later.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use fuli_clients::AppliedSetup;

pub fn record_path(data_dir: &Path, client_id: &str) -> PathBuf {
    data_dir.join("setup").join(format!("{client_id}.json"))
}

pub fn save(data_dir: &Path, applied: &AppliedSetup) -> io::Result<PathBuf> {
    let path = record_path(data_dir, &applied.client_id);
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let body = serde_json::to_vec_pretty(applied)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    fs::write(&path, body)?;
    Ok(path)
}

/// The stored record; `Ok(None)` when there is none.
pub fn load(data_dir: &Path, client_id: &str) -> io::Result<Option<AppliedSetup>> {
    match fs::read(record_path(data_dir, client_id)) {
        Ok(raw) => serde_json::from_slice(&raw)
            .map(Some)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub fn exists(data_dir: &Path, client_id: &str) -> bool {
    record_path(data_dir, client_id).is_file()
}

pub fn remove(data_dir: &Path, client_id: &str) {
    let _ = fs::remove_file(record_path(data_dir, client_id));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::testing::TempDir;
    use fuli_clients::setup_plan::SetupAction;

    #[test]
    fn a_record_round_trips_and_goes_away() {
        let dir = TempDir::new("store");
        let applied = AppliedSetup {
            client_id: "cursor".into(),
            action: SetupAction::Install,
            files: Vec::new(),
            commands: Vec::new(),
        };
        assert!(load(dir.path(), "cursor").unwrap().is_none());
        let path = save(dir.path(), &applied).unwrap();
        assert_eq!(path, dir.path().join("setup").join("cursor.json"));
        assert_eq!(load(dir.path(), "cursor").unwrap(), Some(applied));
        assert!(exists(dir.path(), "cursor"));
        remove(dir.path(), "cursor");
        assert!(!exists(dir.path(), "cursor"));
        fs::write(record_path(dir.path(), "codex"), "{oops").unwrap();
        assert!(load(dir.path(), "codex").is_err());
    }
}
