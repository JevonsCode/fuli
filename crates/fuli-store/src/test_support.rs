//! Small builders shared by the table tests. Synthetic data only.

use fuli_domain::{Bot, Project};

use crate::store::Store;

pub(crate) fn store() -> Store {
    Store::open_in_memory().unwrap()
}

pub(crate) fn project(store: &Store, name: &str) -> Project {
    store.create_project(name, "").unwrap()
}

pub(crate) fn bot(store: &Store, name: &str) -> Bot {
    store.create_bot(name, "", "zh-CN", None).unwrap()
}

/// Rewrites one timestamp column so ordering and staleness tests do not depend on the clock.
pub(crate) fn set_time(store: &Store, table: &str, column: &str, id: &str, value: &str) {
    store
        .connection()
        .execute(
            &format!("UPDATE {table} SET {column} = ?1 WHERE id = ?2"),
            [value, id],
        )
        .unwrap();
}
