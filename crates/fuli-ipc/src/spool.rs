//! Hook events that could not reach the daemon wait here as files and are collected when
//! it is back, so raw words are not lost while the daemon is down.
//!
//! One event per file, written under a temporary name and renamed into place, so two
//! clients firing at once never tear each other's event. The folder is capped; when it is
//! full the oldest events go first and a counter remembers how many were dropped.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::protocol::IpcRequest;

pub const MAX_SPOOL_FILES: usize = 200;
pub const MAX_SPOOL_BYTES: u64 = 10 * 1024 * 1024;
const EVENT_SUFFIX: &str = ".json";
const DROPPED_COUNTER: &str = "dropped.count";

/// One waiting event.
#[derive(Debug, Clone, PartialEq)]
pub struct SpooledEvent {
    pub path: PathBuf,
    pub request: IpcRequest,
}

/// Writes one request into the spool. Returns the file it ended up in.
pub fn write_event(spool_dir: &Path, request: &IpcRequest) -> io::Result<PathBuf> {
    fs::create_dir_all(spool_dir)?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    // Zero-padded so file names sort in the order the events happened.
    let stem = format!("{stamp:032}-{}", std::process::id());
    let tmp = spool_dir.join(format!("{stem}.tmp"));
    let done = spool_dir.join(format!("{stem}{EVENT_SUFFIX}"));
    let body =
        serde_json::to_vec(request).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    fs::write(&tmp, body)?;
    fs::rename(&tmp, &done)?;
    enforce_cap(spool_dir)?;
    Ok(done)
}

/// Waiting events, oldest first. Files that cannot be read as a request are skipped and
/// left in place (a half-written `.tmp` never matches the suffix).
pub fn pending(spool_dir: &Path) -> io::Result<Vec<SpooledEvent>> {
    let mut out = Vec::new();
    for path in event_files(spool_dir)? {
        let Ok(raw) = fs::read(&path) else { continue };
        if let Ok(request) = serde_json::from_slice::<IpcRequest>(&raw) {
            out.push(SpooledEvent { path, request });
        }
    }
    Ok(out)
}

/// Removes an event once the daemon has stored it.
pub fn remove(event: &SpooledEvent) -> io::Result<()> {
    match fs::remove_file(&event.path) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

/// How many events were thrown away because the spool was full, since the last reset.
pub fn dropped_count(spool_dir: &Path) -> u64 {
    fs::read_to_string(spool_dir.join(DROPPED_COUNTER))
        .ok()
        .and_then(|raw| raw.trim().parse().ok())
        .unwrap_or(0)
}

/// Clears the dropped counter after the daemon has reported it.
pub fn reset_dropped_count(spool_dir: &Path) {
    let _ = fs::remove_file(spool_dir.join(DROPPED_COUNTER));
}

fn event_files(spool_dir: &Path) -> io::Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(spool_dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err),
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(EVENT_SUFFIX))
        })
        .collect();
    files.sort();
    Ok(files)
}

fn enforce_cap(spool_dir: &Path) -> io::Result<()> {
    let files = event_files(spool_dir)?;
    let sizes: Vec<u64> = files
        .iter()
        .map(|p| fs::metadata(p).map(|m| m.len()).unwrap_or(0))
        .collect();
    let mut count = files.len();
    let mut bytes: u64 = sizes.iter().sum();
    let mut dropped = 0u64;
    for (path, size) in files.iter().zip(&sizes) {
        if count <= MAX_SPOOL_FILES && bytes <= MAX_SPOOL_BYTES {
            break;
        }
        if fs::remove_file(path).is_ok() {
            count -= 1;
            bytes = bytes.saturating_sub(*size);
            dropped += 1;
        }
    }
    if dropped > 0 {
        let total = dropped_count(spool_dir) + dropped;
        fs::write(spool_dir.join(DROPPED_COUNTER), total.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::TraceCtx;
    use serde_json::json;

    fn temp_spool(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("fuli-spool-{tag}-{}-{nanos}", std::process::id()))
    }

    fn hook(n: usize, padding: usize) -> IpcRequest {
        IpcRequest::Hook {
            event_id: format!("ev-{n}"),
            event: json!({"prompt": "x".repeat(padding)}),
            trace: TraceCtx::default(),
            received_at: "2026-12-05T00:00:00Z".into(),
        }
    }

    #[test]
    fn events_come_back_in_the_order_they_were_written_and_can_be_removed() {
        let dir = temp_spool("order");
        for n in 0..3 {
            write_event(&dir, &hook(n, 4)).unwrap();
        }
        // A half-written file is never picked up.
        fs::write(dir.join("0000-leftover.tmp"), b"{").unwrap();

        let waiting = pending(&dir).unwrap();
        let ids: Vec<String> = waiting
            .iter()
            .map(|e| match &e.request {
                IpcRequest::Hook { event_id, .. } => event_id.clone(),
                _ => String::new(),
            })
            .collect();
        assert_eq!(ids, vec!["ev-0", "ev-1", "ev-2"]);

        remove(&waiting[0]).unwrap();
        remove(&waiting[0]).unwrap(); // removing twice is harmless
        assert_eq!(pending(&dir).unwrap().len(), 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_full_spool_drops_the_oldest_events_and_counts_them() {
        let dir = temp_spool("cap");
        for n in 0..(MAX_SPOOL_FILES + 5) {
            write_event(&dir, &hook(n, 4)).unwrap();
        }
        let waiting = pending(&dir).unwrap();
        assert_eq!(waiting.len(), MAX_SPOOL_FILES);
        match &waiting[0].request {
            IpcRequest::Hook { event_id, .. } => assert_eq!(event_id, "ev-5"),
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(dropped_count(&dir), 5);
        reset_dropped_count(&dir);
        assert_eq!(dropped_count(&dir), 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_size_cap_also_applies() {
        let dir = temp_spool("bytes");
        let big = (MAX_SPOOL_BYTES as usize) / 3;
        for n in 0..4 {
            write_event(&dir, &hook(n, big)).unwrap();
        }
        let waiting = pending(&dir).unwrap();
        assert!(waiting.len() < 4);
        assert!(dropped_count(&dir) >= 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_spool_folder_is_just_empty() {
        let dir = temp_spool("missing");
        assert!(pending(&dir).unwrap().is_empty());
        assert_eq!(dropped_count(&dir), 0);
    }
}
