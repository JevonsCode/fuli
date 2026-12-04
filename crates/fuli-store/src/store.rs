//! The store itself: one SQLite connection, where it lives, and the helpers every table
//! module shares. Each group of tables adds its own `impl Store` in its own file.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};

use fuli_domain::now_rfc3339;

use crate::error::{StoreError, StoreResult};
use crate::schema::initialize_database;

/// Folder name under the per-user data location. A sibling of the released app's folder,
/// never inside it, so the two never touch each other's files.
pub const DATA_DIR_NAME: &str = "FULI-next";
/// A new file name: the pre-split builds used `fuli.db` in the same folder; it is left alone.
pub const DB_FILE_NAME: &str = "fuli-next.db";
pub const DATA_DIR_ENV: &str = "FULI_DATA_DIR";

pub struct Store {
    pub(crate) conn: Connection,
    db_path: Option<PathBuf>,
}

impl Store {
    pub fn open_path(path: impl AsRef<Path>) -> StoreResult<Self> {
        let p = path.as_ref();
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(p)?;
        initialize_database(&conn)?;
        Ok(Self {
            conn,
            db_path: Some(p.to_path_buf()),
        })
    }

    pub fn open_in_memory() -> StoreResult<Self> {
        let conn = Connection::open_in_memory()?;
        initialize_database(&conn)?;
        Ok(Self {
            conn,
            db_path: None,
        })
    }

    pub fn open_default() -> StoreResult<Self> {
        Self::open_path(Self::default_db_path())
    }

    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    pub fn db_path(&self) -> Option<&Path> {
        self.db_path.as_deref()
    }

    /// The per-user folder FULI keeps everything in.
    pub fn default_data_dir() -> PathBuf {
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

    pub fn default_db_path() -> PathBuf {
        Self::default_data_dir().join(DB_FILE_NAME)
    }

    /// The folder next to the database file (the data folder), or `None` for an in-memory store.
    pub fn data_dir(&self) -> Option<PathBuf> {
        self.db_path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
    }

    /// Runs `work` inside one transaction: everything it wrote is kept, or nothing is.
    /// Called while a transaction is already open, it becomes a step of that one: a step
    /// that fails takes back only its own writes, and the caller decides whether to go on.
    pub fn in_transaction<T>(&self, work: impl FnOnce(&Self) -> StoreResult<T>) -> StoreResult<T> {
        let (begin, keep, undo) = if self.conn.is_autocommit() {
            ("BEGIN IMMEDIATE", "COMMIT", "ROLLBACK")
        } else {
            (
                "SAVEPOINT fuli_step",
                "RELEASE fuli_step",
                "ROLLBACK TO fuli_step; RELEASE fuli_step",
            )
        };
        self.conn.execute_batch(begin)?;
        match work(self) {
            Ok(value) => {
                self.conn.execute_batch(keep)?;
                Ok(value)
            }
            Err(err) => {
                let _ = self.conn.execute_batch(undo);
                Err(err)
            }
        }
    }

    // ---- settings ---------------------------------------------------------------------

    pub fn get_setting(&self, key: &str) -> StoreResult<Option<String>> {
        self.conn
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| {
                r.get(0)
            })
            .optional()
            .map_err(Into::into)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> StoreResult<()> {
        self.conn.execute(
            "INSERT INTO settings (key, value, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            params![key, value, now_rfc3339()],
        )?;
        Ok(())
    }

    pub fn delete_setting(&self, key: &str) -> StoreResult<()> {
        self.conn
            .execute("DELETE FROM settings WHERE key = ?1", [key])?;
        Ok(())
    }

    /// Every setting whose key starts with `prefix`, sorted by key.
    pub fn settings_with_prefix(&self, prefix: &str) -> StoreResult<Vec<(String, String)>> {
        let mut stmt = self.conn.prepare(
            "SELECT key, value FROM settings WHERE substr(key, 1, length(?1)) = ?1 ORDER BY key",
        )?;
        let rows = stmt
            .query_map([prefix], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

/// A name that is empty after trimming is never stored.
pub(crate) fn require_text(field: &str, value: &str) -> StoreResult<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(StoreError::InvalidInput(format!("{field} is empty")));
    }
    Ok(trimmed.to_string())
}

/// Reads a text column that stores one of a `text_enum!` type's spellings.
pub(crate) fn parse_column<T>(
    raw: String,
    parse: impl Fn(&str) -> Option<T>,
    column: &'static str,
) -> rusqlite::Result<T> {
    parse(&raw).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Text,
            format!("unknown {column}: {raw}").into(),
        )
    })
}

/// Reads a JSON text column, falling back to the type's default when it is malformed.
pub(crate) fn json_column<T: serde::de::DeserializeOwned + Default>(raw: String) -> T {
    serde_json::from_str(&raw).unwrap_or_default()
}

/// Turns "no row was changed" into `NotFound` naming what was looked for.
pub(crate) fn require_changed(changed: usize, what: &str, id: &str) -> StoreResult<()> {
    if changed == 0 {
        return Err(not_found(what, id));
    }
    Ok(())
}

pub(crate) fn not_found(what: &str, id: &str) -> StoreError {
    StoreError::NotFound(format!("{what} {id}"))
}

/// An optional text argument where an empty string means "not given".
pub(crate) fn given(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
}

/// `?, ?, ?` with `n` placeholders, for `IN (...)` lists.
pub(crate) fn placeholders(n: usize) -> String {
    vec!["?"; n].join(", ")
}

/// A list limit as SQLite wants it: `default` when not given, never above `cap`.
pub(crate) fn sql_limit(limit: Option<usize>, default: usize, cap: usize) -> i64 {
    limit.unwrap_or(default).min(cap) as i64
}

/// A comma-separated column list with every column prefixed by a table alias, for joins.
pub(crate) fn prefixed_cols(cols: &str, alias: &str) -> String {
    cols.split(',')
        .map(|c| format!("{alias}.{}", c.trim()))
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_database_sits_in_its_own_folder_under_a_new_file_name() {
        let path = Store::default_db_path();
        assert_eq!(path.file_name().unwrap().to_string_lossy(), DB_FILE_NAME);
        assert!(
            !path
                .components()
                .any(|c| c.as_os_str().eq_ignore_ascii_case("fuli")),
            "{path:?} must not sit in the released app's folder"
        );
    }

    #[test]
    fn settings_round_trip_and_list_by_prefix() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(store.get_setting("tidy.policy").unwrap(), None);
        store.set_setting("tidy.policy", "ask_all").unwrap();
        store.set_setting("tidy.policy", "auto_routine").unwrap();
        store.set_setting("tidy.model", "deepseek-flash").unwrap();
        store.set_setting("ui.lang", "zh-CN").unwrap();
        assert_eq!(
            store.get_setting("tidy.policy").unwrap().as_deref(),
            Some("auto_routine")
        );
        let tidy = store.settings_with_prefix("tidy.").unwrap();
        assert_eq!(tidy.len(), 2);
        assert_eq!(tidy[0].0, "tidy.model");
        store.delete_setting("ui.lang").unwrap();
        assert_eq!(store.get_setting("ui.lang").unwrap(), None);
    }

    #[test]
    fn a_failed_transaction_leaves_nothing_behind() {
        let store = Store::open_in_memory().unwrap();
        let result: StoreResult<()> = store.in_transaction(|s| {
            s.set_setting("a", "1")?;
            Err(StoreError::InvalidInput("stop".into()))
        });
        assert!(result.is_err());
        assert_eq!(store.get_setting("a").unwrap(), None);
        store.in_transaction(|s| s.set_setting("a", "2")).unwrap();
        assert_eq!(store.get_setting("a").unwrap().as_deref(), Some("2"));
    }

    #[test]
    fn a_failed_step_takes_back_only_itself_and_a_failed_whole_takes_back_everything() {
        let store = Store::open_in_memory().unwrap();
        // The outer change goes on after one of its steps failed.
        store
            .in_transaction(|outer| {
                outer.set_setting("kept", "1")?;
                let step: StoreResult<()> = outer.in_transaction(|inner| {
                    inner.set_setting("lost", "1")?;
                    Err(StoreError::InvalidInput("this step failed".into()))
                });
                assert!(step.is_err());
                assert_eq!(outer.get_setting("lost")?, None);
                outer.in_transaction(|inner| inner.set_setting("also_kept", "1"))
            })
            .unwrap();
        assert_eq!(store.get_setting("kept").unwrap().as_deref(), Some("1"));
        assert_eq!(
            store.get_setting("also_kept").unwrap().as_deref(),
            Some("1")
        );
        assert_eq!(store.get_setting("lost").unwrap(), None);

        // A step that succeeded still goes when the whole fails.
        let whole: StoreResult<()> = store.in_transaction(|outer| {
            outer.in_transaction(|inner| inner.set_setting("step", "1"))?;
            Err(StoreError::InvalidInput("the whole failed".into()))
        });
        assert!(whole.is_err());
        assert_eq!(store.get_setting("step").unwrap(), None);
    }
}
