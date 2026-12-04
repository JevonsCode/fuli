//! Hook events already handled. An event that waited in the spool can arrive twice (the
//! command could not tell whether the daemon got it); its id makes the second one harmless.

use rusqlite::params;

use fuli_domain::now_rfc3339;

use crate::error::StoreResult;
use crate::store::Store;

impl Store {
    /// Notes that an event is being handled. `false` = it was handled before; skip it.
    pub fn mark_event_seen(&self, event_id: &str) -> StoreResult<bool> {
        let added = self.conn.execute(
            "INSERT OR IGNORE INTO seen_events (event_id, seen_at) VALUES (?1, ?2)",
            params![event_id, now_rfc3339()],
        )?;
        Ok(added > 0)
    }

    /// Drops ids seen before `cutoff`: a replay only ever arrives soon after the original.
    pub fn forget_events_before(&self, cutoff: &str) -> StoreResult<usize> {
        Ok(self
            .conn
            .execute("DELETE FROM seen_events WHERE seen_at < ?1", [cutoff])?)
    }
}

#[cfg(test)]
mod tests {
    use crate::test_support::store;

    #[test]
    fn an_event_is_new_once_and_old_ids_are_dropped() {
        let s = store();
        assert!(s.mark_event_seen("ev-1").unwrap());
        assert!(!s.mark_event_seen("ev-1").unwrap());
        assert!(s.mark_event_seen("ev-2").unwrap());
        assert_eq!(s.forget_events_before("2000-01-01T00:00:00Z").unwrap(), 0);
        assert_eq!(s.forget_events_before("2999-01-01T00:00:00Z").unwrap(), 2);
        assert!(s.mark_event_seen("ev-1").unwrap());
    }
}
