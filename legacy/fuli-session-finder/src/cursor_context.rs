//! The messages Cursor sent to the model in one conversation, read from its local database.
//!
//! `globalStorage/state.vscdb` table `cursorDiskKV`:
//! - `composerData:<conversation id>`: JSON; `modelConfig.modelName`, and `conversationState`
//!   = `~` + base64 protobuf whose field 1 entries are the 32-byte ids of the messages in order.
//! - `agentKv:blob:<hex id>`: one message as JSON (`role`, `content`), including the system
//!   prompt and the context Cursor adds on its own. Tool definitions are not kept locally.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags, OptionalExtension as _};
use serde_json::Value;

#[derive(Debug, Clone, Default)]
pub struct CursorConversation {
    pub model: Option<String>,
    /// Messages in the order the model saw them.
    pub messages: Vec<Value>,
}

/// Cursor's global state database for this user.
pub fn cursor_state_db() -> PathBuf {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_default();
    let base = if cfg!(target_os = "macos") {
        home.join("Library").join("Application Support")
    } else if cfg!(windows) {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData").join("Roaming"))
    } else {
        home.join(".config")
    };
    base.join("Cursor")
        .join("User")
        .join("globalStorage")
        .join("state.vscdb")
}

fn open_read_only(path: &Path) -> Option<Connection> {
    // Plain read-only first so changes still in the WAL (the latest turn) are visible.
    Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()
    .or_else(|| crate::sources::open_ro(path))
}

fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' | b'\n' | b'\r' => continue,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

fn varint(b: &[u8], i: &mut usize) -> Option<u64> {
    let (mut r, mut shift) = (0u64, 0u32);
    loop {
        let c = *b.get(*i)?;
        *i += 1;
        r |= u64::from(c & 0x7f) << shift;
        if c < 0x80 {
            return Some(r);
        }
        shift += 7;
        if shift > 63 {
            return None;
        }
    }
}

/// Field-1 32-byte entries of the protobuf, as hex.
fn message_ids(state: &[u8]) -> Vec<String> {
    let mut ids = Vec::new();
    let mut i = 0;
    while i < state.len() {
        let Some(tag) = varint(state, &mut i) else {
            break;
        };
        match tag & 7 {
            0 => {
                if varint(state, &mut i).is_none() {
                    break;
                }
            }
            1 => i += 8,
            5 => i += 4,
            2 => {
                let Some(len) = varint(state, &mut i) else {
                    break;
                };
                let end = i + len as usize;
                if end > state.len() {
                    break;
                }
                if tag >> 3 == 1 && len == 32 {
                    ids.push(state[i..end].iter().map(|b| format!("{b:02x}")).collect());
                }
                i = end;
            }
            _ => break,
        }
    }
    ids
}

/// One conversation's messages, or `None` when Cursor has no record of it here.
pub fn read_cursor_conversation(db: &Path, conversation_id: &str) -> Option<CursorConversation> {
    let conn = open_read_only(db)?;
    let raw: String = conn
        .query_row(
            "SELECT value FROM cursorDiskKV WHERE key = ?1",
            [format!("composerData:{conversation_id}")],
            |r| r.get(0),
        )
        .optional()
        .ok()??;
    let data: Value = serde_json::from_str(&raw).ok()?;
    let model = data
        .pointer("/modelConfig/modelName")
        .and_then(Value::as_str)
        .map(String::from);
    let state = data
        .get("conversationState")
        .and_then(Value::as_str)
        .map(|s| s.trim_start_matches('~'))
        .and_then(base64_decode)
        .unwrap_or_default();
    let mut stmt = conn
        .prepare("SELECT value FROM cursorDiskKV WHERE key = ?1")
        .ok()?;
    let messages = message_ids(&state)
        .into_iter()
        .filter_map(|id| {
            // Stored as TEXT or BLOB depending on the Cursor version.
            stmt.query_row([format!("agentKv:blob:{id}")], |r| {
                Ok(match r.get_ref(0)? {
                    rusqlite::types::ValueRef::Text(t) | rusqlite::types::ValueRef::Blob(t) => {
                        t.to_vec()
                    }
                    _ => Vec::new(),
                })
            })
            .optional()
            .ok()
            .flatten()
        })
        .filter_map(|raw| serde_json::from_slice::<Value>(&raw).ok())
        .filter(|m| m.get("role").is_some())
        .collect();
    Some(CursorConversation { model, messages })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_messages_in_order_from_a_cursor_database() {
        let path = std::env::temp_dir().join(format!("fuli-cursor-{}.vscdb", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE cursorDiskKV (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB);",
        )
        .unwrap();
        let a = [0xaa_u8; 32];
        let b = [0xbb_u8; 32];
        let mut state = vec![0x0a, 32];
        state.extend_from_slice(&a);
        state.extend_from_slice(&[0x10, 0x05]); // field 2 varint, skipped
        state.extend_from_slice(&[0x0a, 32]);
        state.extend_from_slice(&b);
        let b64 = {
            const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
            let mut s = String::new();
            for chunk in state.chunks(3) {
                let n = chunk.iter().fold(0u32, |acc, &x| (acc << 8) | u32::from(x))
                    << (8 * (3 - chunk.len()));
                for k in 0..=chunk.len() {
                    s.push(T[((n >> (18 - 6 * k)) & 63) as usize] as char);
                }
            }
            s
        };
        let comp = serde_json::json!({"modelConfig": {"modelName": "grok-4.7"}, "conversationState": format!("~{b64}")});
        conn.execute(
            "INSERT INTO cursorDiskKV VALUES ('composerData:c1', ?1)",
            [comp.to_string()],
        )
        .unwrap();
        let hex = |x: &[u8]| x.iter().map(|b| format!("{b:02x}")).collect::<String>();
        conn.execute(
            "INSERT INTO cursorDiskKV VALUES (?1, ?2)",
            [
                format!("agentKv:blob:{}", hex(&a)),
                r#"{"role":"system","content":"You are in Cursor."}"#.into(),
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO cursorDiskKV VALUES (?1, ?2)",
            [format!("agentKv:blob:{}", hex(&b)), r#"{"role":"user","content":"<user_info>mac</user_info><user_query>hi</user_query>"}"#.into()],
        )
        .unwrap();
        drop(conn);
        let c = read_cursor_conversation(&path, "c1").unwrap();
        assert_eq!(c.model.as_deref(), Some("grok-4.7"));
        assert_eq!(c.messages.len(), 2);
        assert_eq!(c.messages[0]["role"], "system");
        assert!(read_cursor_conversation(&path, "nope").is_none());
        let _ = std::fs::remove_file(&path);
    }
}

/// Reads a real conversation from this machine's Cursor:
/// `FULI_CURSOR_ID=<id> cargo test -p fuli-session-finder real_cursor -- --ignored --nocapture`.
#[cfg(test)]
#[test]
#[ignore]
fn real_cursor_conversation() {
    let id = std::env::var("FULI_CURSOR_ID").unwrap();
    let c = read_cursor_conversation(&cursor_state_db(), &id).unwrap();
    let roles: Vec<&str> = c
        .messages
        .iter()
        .filter_map(|m| m["role"].as_str())
        .collect();
    println!(
        "model {:?}, {} messages, first {:?}",
        c.model,
        roles.len(),
        roles.first()
    );
    assert!(!c.messages.is_empty());
}
