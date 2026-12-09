//! Proposals: what tidying or a bot suggests changing in memory, waiting for the person
//! or applied by policy. Applying the payload is another crate's job; this file only
//! keeps the record and its state.

use rusqlite::{OptionalExtension, params};

use fuli_domain::{
    EvidenceBasis, Proposal, ProposalOp, ProposalStatus, QuoteRef, TargetKind, new_id, now_rfc3339,
};

use crate::error::{StoreError, StoreResult};
use crate::store::{Store, given, json_column, not_found, parse_column};

const PROPOSAL_COLS: &str = "id, op, project_id, payload_json, quotes_json, basis, reason, source, \
     tidy_run_id, status, auto_applied, applied_kind, applied_id, decided_by, created_at, decided_at";
const DEFAULT_SOURCE: &str = "tidy";

fn row_to_proposal(r: &rusqlite::Row<'_>) -> rusqlite::Result<Proposal> {
    let payload: String = r.get(3)?;
    let applied_kind: Option<String> = r.get(11)?;
    Ok(Proposal {
        id: r.get(0)?,
        op: parse_column(r.get(1)?, ProposalOp::parse, "proposal op")?,
        project_id: r.get(2)?,
        payload: serde_json::from_str(&payload).unwrap_or(serde_json::Value::Null),
        quotes: json_column(r.get(4)?),
        basis: parse_column(r.get(5)?, EvidenceBasis::parse, "evidence basis")?,
        reason: r.get(6)?,
        source: r.get(7)?,
        tidy_run_id: r.get(8)?,
        status: parse_column(r.get(9)?, ProposalStatus::parse, "proposal status")?,
        auto_applied: r.get(10)?,
        applied_kind: applied_kind
            .map(|k| parse_column(k, TargetKind::parse, "applied kind"))
            .transpose()?,
        applied_id: r.get(12)?,
        decided_by: r.get(13)?,
        created_at: r.get(14)?,
        decided_at: r.get(15)?,
    })
}

/// A new proposal.
#[derive(Debug, Clone, PartialEq)]
pub struct ProposalInput {
    pub op: ProposalOp,
    pub project_id: Option<String>,
    pub payload: serde_json::Value,
    pub quotes: Vec<QuoteRef>,
    pub basis: EvidenceBasis,
    pub reason: String,
    /// `tidy` or `bot:<id>`; empty = `tidy`.
    pub source: String,
    pub tidy_run_id: Option<String>,
}

impl Store {
    pub fn add_proposal(&self, input: &ProposalInput) -> StoreResult<Proposal> {
        let project_id = given(input.project_id.as_deref());
        if let Some(p) = &project_id {
            self.require_project(p)?;
        }
        let source = given(Some(&input.source)).unwrap_or_else(|| DEFAULT_SOURCE.to_string());
        let id = new_id();
        self.conn.execute(
            "INSERT INTO proposals (id, op, project_id, payload_json, quotes_json, basis, reason, source,
                 tidy_run_id, status, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'pending', ?10)",
            params![
                id,
                input.op.as_str(),
                project_id,
                serde_json::to_string(&input.payload)?,
                serde_json::to_string(&input.quotes)?,
                input.basis.as_str(),
                input.reason.trim(),
                source,
                given(input.tidy_run_id.as_deref()),
                now_rfc3339()
            ],
        )?;
        self.require_proposal(&id)
    }

    pub fn get_proposal(&self, id: &str) -> StoreResult<Option<Proposal>> {
        self.conn
            .query_row(
                &format!("SELECT {PROPOSAL_COLS} FROM proposals WHERE id = ?1"),
                [id],
                row_to_proposal,
            )
            .optional()
            .map_err(Into::into)
    }

    fn require_proposal(&self, id: &str) -> StoreResult<Proposal> {
        self.get_proposal(id)?
            .ok_or_else(|| not_found("proposal", id))
    }

    /// Proposals matching every given filter, newest first.
    pub fn list_proposals(
        &self,
        status: Option<ProposalStatus>,
        project_id: Option<&str>,
        limit: usize,
    ) -> StoreResult<Vec<Proposal>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {PROPOSAL_COLS} FROM proposals
             WHERE (?1 IS NULL OR status = ?1) AND (?2 IS NULL OR project_id = ?2)
             ORDER BY created_at DESC, rowid DESC LIMIT ?3"
        ))?;
        let rows = stmt
            .query_map(
                params![status.map(|x| x.as_str()), given(project_id), limit as i64],
                row_to_proposal,
            )?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Every proposal in one of `statuses` that belongs to this project or to no project
    /// (`None`: only those of no project), latest answer first. No limit: callers compare
    /// new suggestions with all of them, so an old "no" keeps counting.
    pub fn proposals_in_reach(
        &self,
        statuses: &[ProposalStatus],
        project_id: Option<&str>,
    ) -> StoreResult<Vec<Proposal>> {
        let marks: Vec<String> = (0..statuses.len()).map(|i| format!("?{}", i + 2)).collect();
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {PROPOSAL_COLS} FROM proposals
             WHERE status IN ({}) AND (project_id IS NULL OR project_id = ?1)
             ORDER BY COALESCE(decided_at, created_at) DESC, rowid DESC",
            marks.join(", ")
        ))?;
        let mut values = vec![given(project_id)];
        values.extend(statuses.iter().map(|s| Some(s.as_str().to_string())));
        let rows = stmt
            .query_map(rusqlite::params_from_iter(values), row_to_proposal)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn pending_proposal_count(&self) -> StoreResult<usize> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM proposals WHERE status = 'pending'",
            [],
            |r| r.get(0),
        )?;
        Ok(n as usize)
    }

    /// Suggestions waiting for the person that touch one project, plus those tied to no
    /// project. `None` counts only those tied to no project.
    pub fn pending_proposal_count_for(&self, project_id: Option<&str>) -> StoreResult<usize> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM proposals
             WHERE status = 'pending' AND (project_id IS NULL OR project_id = ?1)",
            params![given(project_id)],
            |r| r.get(0),
        )?;
        Ok(n as usize)
    }

    /// Records that a proposal was applied and what it created or changed, so it can be
    /// taken back. A pending, rejected or undone proposal may be applied.
    pub fn mark_proposal_applied(
        &self,
        id: &str,
        applied_kind: Option<TargetKind>,
        applied_id: Option<&str>,
        auto_applied: bool,
        decided_by: &str,
    ) -> StoreResult<Proposal> {
        self.move_proposal(
            id,
            &[
                ProposalStatus::Pending,
                ProposalStatus::Rejected,
                ProposalStatus::Undone,
            ],
            |s| {
                s.conn.execute(
                    "UPDATE proposals SET status = 'applied', applied_kind = ?2, applied_id = ?3,
                     auto_applied = ?4, decided_by = ?5, decided_at = ?6
                 WHERE id = ?1",
                    params![
                        id,
                        applied_kind.map(|k| k.as_str()),
                        given(applied_id),
                        auto_applied,
                        decided_by.trim(),
                        now_rfc3339()
                    ],
                )
            },
        )
    }

    /// Only a pending proposal can be rejected.
    pub fn reject_proposal(&self, id: &str, decided_by: &str) -> StoreResult<Proposal> {
        self.move_proposal(id, &[ProposalStatus::Pending], |s| {
            s.conn.execute(
                "UPDATE proposals SET status = 'rejected', decided_by = ?2, decided_at = ?3 WHERE id = ?1",
                params![id, decided_by.trim(), now_rfc3339()],
            )
        })
    }

    /// A rejected proposal waits for the person again. It keeps the time it was turned
    /// down, so a yes typed before that no can never put it into effect later.
    pub fn reopen_proposal(&self, id: &str) -> StoreResult<Proposal> {
        self.move_proposal(id, &[ProposalStatus::Rejected], |s| {
            s.conn.execute(
                "UPDATE proposals SET status = 'pending', decided_by = '' WHERE id = ?1",
                params![id],
            )
        })
    }

    /// Only an applied proposal can be undone. What it applied is kept on the row.
    pub fn mark_proposal_undone(&self, id: &str) -> StoreResult<Proposal> {
        self.move_proposal(id, &[ProposalStatus::Applied], |s| {
            s.conn.execute(
                "UPDATE proposals SET status = 'undone', decided_at = ?2 WHERE id = ?1",
                params![id, now_rfc3339()],
            )
        })
    }

    fn move_proposal(
        &self,
        id: &str,
        allowed_from: &[ProposalStatus],
        write: impl FnOnce(&Self) -> rusqlite::Result<usize>,
    ) -> StoreResult<Proposal> {
        let current = self.require_proposal(id)?;
        if !allowed_from.contains(&current.status) {
            return Err(StoreError::InvalidInput(format!(
                "proposal {id} is {}",
                current.status.as_str()
            )));
        }
        write(self)?;
        self.require_proposal(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{project, store};

    fn input(project_id: Option<String>) -> ProposalInput {
        ProposalInput {
            op: ProposalOp::AddKnowledge,
            project_id,
            payload: serde_json::json!({"title": "staging port", "body": "8443"}),
            quotes: vec![QuoteRef {
                episode_id: "e1".into(),
                text: "8443".into(),
            }],
            basis: EvidenceBasis::Stated,
            reason: "said twice".into(),
            source: String::new(),
            tidy_run_id: None,
        }
    }

    #[test]
    fn a_proposal_moves_from_pending_to_applied_to_undone() {
        let s = store();
        let p = s.add_proposal(&input(None)).unwrap();
        assert_eq!(
            (p.status, p.source.as_str()),
            (ProposalStatus::Pending, "tidy")
        );
        assert_eq!(p.payload["body"], "8443");
        assert_eq!(p.quotes.len(), 1);
        assert_eq!(s.pending_proposal_count().unwrap(), 1);
        assert!(matches!(
            s.mark_proposal_undone(&p.id),
            Err(StoreError::InvalidInput(_))
        ));

        let applied = s
            .mark_proposal_applied(
                &p.id,
                Some(TargetKind::Knowledge),
                Some("k1"),
                true,
                "policy",
            )
            .unwrap();
        assert_eq!(applied.status, ProposalStatus::Applied);
        assert_eq!(applied.applied_kind, Some(TargetKind::Knowledge));
        assert_eq!(applied.applied_id.as_deref(), Some("k1"));
        assert!(applied.auto_applied && applied.decided_at.is_some());
        assert_eq!(s.pending_proposal_count().unwrap(), 0);
        assert!(
            s.mark_proposal_applied(&p.id, None, None, false, "human")
                .is_err()
        );
        assert!(s.reject_proposal(&p.id, "human").is_err());

        let undone = s.mark_proposal_undone(&p.id).unwrap();
        assert_eq!(undone.status, ProposalStatus::Undone);
        assert_eq!(undone.applied_id.as_deref(), Some("k1"));
    }

    #[test]
    fn proposals_list_newest_first_by_status_and_project() {
        let s = store();
        let proj = project(&s, "P");
        let first = s.add_proposal(&input(None)).unwrap();
        let second = s.add_proposal(&input(Some(proj.id.clone()))).unwrap();
        s.reject_proposal(&first.id, "human").unwrap();
        let all: Vec<String> = s
            .list_proposals(None, None, 10)
            .unwrap()
            .into_iter()
            .map(|p| p.id)
            .collect();
        assert_eq!(all, [second.id.clone(), first.id.clone()]);
        assert_eq!(
            s.list_proposals(Some(ProposalStatus::Rejected), None, 10)
                .unwrap()[0]
                .id,
            first.id
        );
        assert_eq!(s.list_proposals(None, Some(&proj.id), 10).unwrap().len(), 1);
        assert!(matches!(
            s.reject_proposal("missing", "human"),
            Err(StoreError::NotFound(_))
        ));
        assert!(matches!(
            s.add_proposal(&input(Some("missing".into()))),
            Err(StoreError::NotFound(_))
        ));
    }

    #[test]
    fn a_reopened_proposal_keeps_the_time_it_was_turned_down() {
        let s = store();
        let p = s.add_proposal(&input(None)).unwrap();
        let rejected = s.reject_proposal(&p.id, "human").unwrap();
        assert!(rejected.decided_at.is_some());
        let waiting = s.reopen_proposal(&p.id).unwrap();
        assert_eq!(waiting.status, ProposalStatus::Pending);
        assert_eq!(waiting.decided_by, "");
        assert_eq!(waiting.decided_at, rejected.decided_at);
    }

    #[test]
    fn proposals_in_reach_are_this_project_s_and_global_ones_of_the_asked_statuses() {
        let s = store();
        let here = project(&s, "Here");
        let there = project(&s, "There");
        let ids = |statuses: &[ProposalStatus], project: Option<&str>| -> Vec<String> {
            s.proposals_in_reach(statuses, project)
                .unwrap()
                .into_iter()
                .map(|p| p.id)
                .collect()
        };
        let global = s.add_proposal(&input(None)).unwrap();
        let mine = s.add_proposal(&input(Some(here.id.clone()))).unwrap();
        let theirs = s.add_proposal(&input(Some(there.id.clone()))).unwrap();
        let waiting = s.add_proposal(&input(Some(here.id.clone()))).unwrap();
        for p in [&global, &mine, &theirs] {
            s.reject_proposal(&p.id, "human").unwrap();
        }
        let no = [ProposalStatus::Rejected, ProposalStatus::Undone];
        let found = ids(&no, Some(&here.id));
        assert_eq!(found.len(), 2);
        assert!(found.contains(&global.id) && found.contains(&mine.id));
        assert_eq!(ids(&no, None), vec![global.id]);
        assert_eq!(
            ids(&[ProposalStatus::Pending], Some(&here.id)),
            vec![waiting.id]
        );
        assert!(ids(&[], Some(&here.id)).is_empty());
    }
}
