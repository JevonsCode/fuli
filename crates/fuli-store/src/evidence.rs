//! Where a memory came from (evidence: exact quotes from episodes) and how memories relate
//! (one edge table).

use std::collections::BTreeSet;

use rusqlite::{OptionalExtension, params};

use fuli_domain::{EdgeKind, Evidence, MemoryEdge, QuoteRef, TargetKind, new_id, now_rfc3339};

use crate::error::{StoreError, StoreResult};
use crate::store::{Store, not_found, parse_column, placeholders, require_changed};

const EVIDENCE_COLS: &str = "id, target_kind, target_id, episode_id, quote, created_at";
const EDGE_COLS: &str = "id, src_kind, src_id, dst_kind, dst_id, kind, note, created_at";

fn row_to_evidence(r: &rusqlite::Row<'_>) -> rusqlite::Result<Evidence> {
    Ok(Evidence {
        id: r.get(0)?,
        target_kind: parse_column(r.get(1)?, TargetKind::parse, "target kind")?,
        target_id: r.get(2)?,
        episode_id: r.get(3)?,
        quote: r.get(4)?,
        created_at: r.get(5)?,
    })
}

fn row_to_edge(r: &rusqlite::Row<'_>) -> rusqlite::Result<MemoryEdge> {
    Ok(MemoryEdge {
        id: r.get(0)?,
        src_kind: parse_column(r.get(1)?, TargetKind::parse, "edge source kind")?,
        src_id: r.get(2)?,
        dst_kind: parse_column(r.get(3)?, TargetKind::parse, "edge target kind")?,
        dst_id: r.get(4)?,
        kind: parse_column(r.get(5)?, EdgeKind::parse, "edge kind")?,
        note: r.get(6)?,
        created_at: r.get(7)?,
    })
}

/// The table holding rows of a target kind.
pub(crate) fn target_table(kind: TargetKind) -> &'static str {
    match kind {
        TargetKind::Knowledge => "knowledge",
        TargetKind::Habit => "habits",
        TargetKind::Workflow => "workflows",
        TargetKind::BotMemory => "bot_memory",
        TargetKind::WorkItem => "work_items",
        TargetKind::Episode => "episodes",
        TargetKind::Proposal => "proposals",
    }
}

impl Store {
    pub(crate) fn target_exists(&self, kind: TargetKind, id: &str) -> StoreResult<bool> {
        let found: Option<i64> = self
            .conn
            .query_row(
                &format!("SELECT 1 FROM {} WHERE id = ?1", target_table(kind)),
                [id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(found.is_some())
    }

    fn require_target(&self, kind: TargetKind, id: &str) -> StoreResult<()> {
        if self.target_exists(kind, id)? {
            Ok(())
        } else {
            Err(not_found(kind.as_str(), id))
        }
    }

    /// Keeps the quotes that appear word for word in the episode they name, and counts
    /// the rest (unknown episode, or not verbatim) as rejected.
    pub fn verify_quotes(&self, quotes: &[QuoteRef]) -> StoreResult<(Vec<QuoteRef>, usize)> {
        let mut kept = Vec::new();
        let mut rejected = 0;
        for quote in quotes {
            match self.get_episode(&quote.episode_id)? {
                Some(ep) if ep.contains_verbatim(&quote.text) => kept.push(quote.clone()),
                _ => rejected += 1,
            }
        }
        Ok((kept, rejected))
    }

    /// Stores the quotes that check out as evidence for a memory, and links the memory to
    /// each episode it rests on with a `derived_from` edge. Returns the evidence stored
    /// for these quotes (a quote stored before is returned, not repeated).
    pub fn add_evidence(
        &self,
        target_kind: TargetKind,
        target_id: &str,
        quotes: &[QuoteRef],
    ) -> StoreResult<Vec<Evidence>> {
        self.require_target(target_kind, target_id)?;
        let (verified, _) = self.verify_quotes(quotes)?;
        self.in_transaction(|s| {
            let mut out = Vec::new();
            let mut episodes = BTreeSet::new();
            for quote in &verified {
                let text = quote.text.trim();
                let existing = s
                    .conn
                    .query_row(
                        &format!(
                            "SELECT {EVIDENCE_COLS} FROM evidence
                             WHERE target_kind = ?1 AND target_id = ?2 AND episode_id = ?3 AND quote = ?4"
                        ),
                        params![target_kind.as_str(), target_id, quote.episode_id, text],
                        row_to_evidence,
                    )
                    .optional()?;
                let evidence = match existing {
                    Some(e) => e,
                    None => {
                        let evidence = Evidence {
                            id: new_id(),
                            target_kind,
                            target_id: target_id.to_string(),
                            episode_id: quote.episode_id.clone(),
                            quote: text.to_string(),
                            created_at: now_rfc3339(),
                        };
                        s.conn.execute(
                            "INSERT INTO evidence (id, target_kind, target_id, episode_id, quote, created_at)
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                            params![
                                evidence.id,
                                target_kind.as_str(),
                                target_id,
                                evidence.episode_id,
                                evidence.quote,
                                evidence.created_at
                            ],
                        )?;
                        evidence
                    }
                };
                episodes.insert(evidence.episode_id.clone());
                out.push(evidence);
            }
            for episode_id in episodes {
                s.add_edge_inner(
                    target_kind,
                    target_id,
                    TargetKind::Episode,
                    &episode_id,
                    EdgeKind::DerivedFrom,
                    "",
                )?;
            }
            Ok(out)
        })
    }

    /// The evidence of one memory, oldest first.
    pub fn evidence_for(
        &self,
        target_kind: TargetKind,
        target_id: &str,
    ) -> StoreResult<Vec<Evidence>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {EVIDENCE_COLS} FROM evidence WHERE target_kind = ?1 AND target_id = ?2
             ORDER BY created_at, rowid"
        ))?;
        let rows = stmt
            .query_map(params![target_kind.as_str(), target_id], row_to_evidence)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// The memories whose evidence quotes any of these turns, each once, in the order they
    /// were first given that evidence. Tidying uses it to show what was already kept from
    /// the very turns it is reading.
    pub fn targets_citing_episodes(
        &self,
        episode_ids: &[String],
    ) -> StoreResult<Vec<(TargetKind, String)>> {
        if episode_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare(&format!(
            "SELECT target_kind, target_id FROM evidence WHERE episode_id IN ({})
             GROUP BY target_kind, target_id ORDER BY MIN(rowid)",
            placeholders(episode_ids.len())
        ))?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(episode_ids), |r| {
                Ok((
                    parse_column(r.get(0)?, TargetKind::parse, "target kind")?,
                    r.get::<_, String>(1)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Links two memories. Adding the same edge again returns the stored one; a
    /// `conflicts_with` edge counts as the same in either direction.
    pub fn add_edge(
        &self,
        src_kind: TargetKind,
        src_id: &str,
        dst_kind: TargetKind,
        dst_id: &str,
        kind: EdgeKind,
        note: &str,
    ) -> StoreResult<MemoryEdge> {
        self.require_target(src_kind, src_id)?;
        self.require_target(dst_kind, dst_id)?;
        self.add_edge_inner(src_kind, src_id, dst_kind, dst_id, kind, note)
    }

    /// `add_edge` without the existence checks. Safe inside a transaction.
    pub(crate) fn add_edge_inner(
        &self,
        src_kind: TargetKind,
        src_id: &str,
        dst_kind: TargetKind,
        dst_id: &str,
        kind: EdgeKind,
        note: &str,
    ) -> StoreResult<MemoryEdge> {
        if src_kind == dst_kind && src_id == dst_id {
            return Err(StoreError::InvalidInput(
                "an edge cannot point at its own start".into(),
            ));
        }
        let find = |sk: TargetKind, si: &str, dk: TargetKind, di: &str| {
            self.conn
                .query_row(
                    &format!(
                        "SELECT {EDGE_COLS} FROM memory_edges
                         WHERE src_kind = ?1 AND src_id = ?2 AND dst_kind = ?3 AND dst_id = ?4 AND kind = ?5"
                    ),
                    params![sk.as_str(), si, dk.as_str(), di, kind.as_str()],
                    row_to_edge,
                )
                .optional()
        };
        if kind == EdgeKind::ConflictsWith
            && let Some(reverse) = find(dst_kind, dst_id, src_kind, src_id)?
        {
            return Ok(reverse);
        }
        self.conn.execute(
            "INSERT OR IGNORE INTO memory_edges (id, src_kind, src_id, dst_kind, dst_id, kind, note, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                new_id(),
                src_kind.as_str(),
                src_id,
                dst_kind.as_str(),
                dst_id,
                kind.as_str(),
                note.trim(),
                now_rfc3339()
            ],
        )?;
        find(src_kind, src_id, dst_kind, dst_id)?
            .ok_or_else(|| not_found("edge", &format!("{src_id} -> {dst_id}")))
    }

    pub fn remove_edge(&self, id: &str) -> StoreResult<()> {
        let changed = self
            .conn
            .execute("DELETE FROM memory_edges WHERE id = ?1", [id])?;
        require_changed(changed, "edge", id)
    }

    /// Edges that start at this memory.
    pub fn edges_from(&self, kind: TargetKind, id: &str) -> StoreResult<Vec<MemoryEdge>> {
        self.edges_where("src_kind = ?1 AND src_id = ?2", kind, id)
    }

    /// Edges that end at this memory.
    pub fn edges_to(&self, kind: TargetKind, id: &str) -> StoreResult<Vec<MemoryEdge>> {
        self.edges_where("dst_kind = ?1 AND dst_id = ?2", kind, id)
    }

    fn edges_where(
        &self,
        condition: &str,
        kind: TargetKind,
        id: &str,
    ) -> StoreResult<Vec<MemoryEdge>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {EDGE_COLS} FROM memory_edges WHERE {condition} ORDER BY created_at, rowid"
        ))?;
        let rows = stmt
            .query_map(params![kind.as_str(), id], row_to_edge)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Pairs of the given ids joined by a `conflicts_with` edge in either direction,
    /// each pair once, smaller id first.
    pub fn conflicts_among(&self, ids: &[String]) -> StoreResult<Vec<(String, String)>> {
        if ids.len() < 2 {
            return Ok(Vec::new());
        }
        let list = placeholders(ids.len());
        let mut stmt = self.conn.prepare(&format!(
            "SELECT src_id, dst_id FROM memory_edges
             WHERE kind = 'conflicts_with' AND src_id IN ({list}) AND dst_id IN ({list})"
        ))?;
        let values: Vec<&str> = ids.iter().chain(ids.iter()).map(String::as_str).collect();
        let pairs = stmt
            .query_map(rusqlite::params_from_iter(values), |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let unique: BTreeSet<(String, String)> = pairs
            .into_iter()
            .map(|(a, b)| if a <= b { (a, b) } else { (b, a) })
            .collect();
        Ok(unique.into_iter().collect())
    }

    /// Deletes the evidence of a memory and every edge touching it.
    pub(crate) fn remove_links(&self, kind: TargetKind, id: &str) -> StoreResult<()> {
        self.conn.execute(
            "DELETE FROM evidence WHERE target_kind = ?1 AND target_id = ?2",
            params![kind.as_str(), id],
        )?;
        self.conn.execute(
            "DELETE FROM memory_edges WHERE (src_kind = ?1 AND src_id = ?2) OR (dst_kind = ?1 AND dst_id = ?2)",
            params![kind.as_str(), id],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::store;
    use crate::{EpisodeStart, KnowledgeInput};

    fn episode(s: &Store, session: &str, prompt: &str, reply: &str) -> String {
        s.begin_episode(&EpisodeStart {
            client_id: "codex".into(),
            session_id: session.into(),
            prompt: prompt.into(),
            ..Default::default()
        })
        .unwrap();
        s.finish_episode("codex", session, reply, &[], None)
            .unwrap()
            .id
    }

    fn knowledge(s: &Store, title: &str) -> String {
        s.save_knowledge(&KnowledgeInput {
            title: title.into(),
            body: "b".into(),
            ..Default::default()
        })
        .unwrap()
        .id
    }

    fn quote(episode_id: &str, text: &str) -> QuoteRef {
        QuoteRef {
            episode_id: episode_id.into(),
            text: text.into(),
        }
    }

    #[test]
    fn a_paraphrase_or_an_unknown_episode_is_rejected() {
        let s = store();
        let ep = episode(
            &s,
            "s1",
            "always run the end to end tests\nbefore a release",
            "noted",
        );
        let (kept, rejected) = s
            .verify_quotes(&[
                quote(&ep, "run the end to end tests before a release"),
                quote(&ep, "run tests before releasing"),
                quote("missing", "noted"),
                quote(&ep, "noted"),
            ])
            .unwrap();
        assert_eq!(kept.len(), 2);
        assert_eq!(rejected, 2);
    }

    #[test]
    fn the_memories_resting_on_given_turns_are_found_each_once() {
        let s = store();
        let ep1 = episode(&s, "s1", "the staging port is 8443", "ok");
        let ep2 = episode(&s, "s2", "deploy from the main branch", "ok");
        let ep3 = episode(&s, "s3", "unrelated chat", "ok");
        let port = knowledge(&s, "staging port");
        let deploy = knowledge(&s, "deploy branch");
        s.add_evidence(TargetKind::Knowledge, &port, &[quote(&ep1, "staging port")])
            .unwrap();
        s.add_evidence(
            TargetKind::Knowledge,
            &deploy,
            &[quote(&ep2, "main branch"), quote(&ep1, "8443")],
        )
        .unwrap();
        let found = s
            .targets_citing_episodes(&[ep1.clone(), ep2.clone()])
            .unwrap();
        assert_eq!(
            found,
            vec![
                (TargetKind::Knowledge, port),
                (TargetKind::Knowledge, deploy)
            ]
        );
        assert!(s.targets_citing_episodes(&[ep3]).unwrap().is_empty());
        assert!(s.targets_citing_episodes(&[]).unwrap().is_empty());
    }

    #[test]
    fn evidence_keeps_only_verified_quotes_and_links_each_episode_once() {
        let s = store();
        let ep1 = episode(&s, "s1", "the staging port is 8443", "ok");
        let ep2 = episode(&s, "s2", "yes 8443 on staging", "ok");
        let k = knowledge(&s, "staging port");
        let stored = s
            .add_evidence(
                TargetKind::Knowledge,
                &k,
                &[
                    quote(&ep1, "the staging port is 8443"),
                    quote(&ep1, "staging port"),
                    quote(&ep2, "8443 on staging"),
                    quote(&ep2, "port 9000"),
                ],
            )
            .unwrap();
        assert_eq!(stored.len(), 3);
        let edges = s.edges_from(TargetKind::Knowledge, &k).unwrap();
        assert_eq!(edges.len(), 2);
        assert!(
            edges
                .iter()
                .all(|e| e.kind == EdgeKind::DerivedFrom && e.dst_kind == TargetKind::Episode)
        );
        let again = s
            .add_evidence(TargetKind::Knowledge, &k, &[quote(&ep1, "staging port")])
            .unwrap();
        assert_eq!(again[0].id, stored[1].id);
        assert_eq!(s.evidence_for(TargetKind::Knowledge, &k).unwrap().len(), 3);
        assert!(matches!(
            s.add_evidence(TargetKind::Habit, "missing", &[]),
            Err(StoreError::NotFound(_))
        ));
    }

    #[test]
    fn edges_are_idempotent_and_conflicts_are_found_in_either_direction() {
        let s = store();
        let a = knowledge(&s, "a");
        let b = knowledge(&s, "b");
        let c = knowledge(&s, "c");
        let first = s
            .add_edge(
                TargetKind::Knowledge,
                &a,
                TargetKind::Knowledge,
                &b,
                EdgeKind::ConflictsWith,
                "",
            )
            .unwrap();
        let reverse = s
            .add_edge(
                TargetKind::Knowledge,
                &b,
                TargetKind::Knowledge,
                &a,
                EdgeKind::ConflictsWith,
                "",
            )
            .unwrap();
        assert_eq!(first.id, reverse.id);
        let linked = s
            .add_edge(
                TargetKind::Knowledge,
                &a,
                TargetKind::Knowledge,
                &c,
                EdgeKind::LinkedTo,
                "see",
            )
            .unwrap();
        assert_eq!(
            s.add_edge(
                TargetKind::Knowledge,
                &a,
                TargetKind::Knowledge,
                &c,
                EdgeKind::LinkedTo,
                ""
            )
            .unwrap()
            .id,
            linked.id
        );
        s.add_edge(
            TargetKind::Knowledge,
            &c,
            TargetKind::Knowledge,
            &b,
            EdgeKind::ConflictsWith,
            "",
        )
        .unwrap();

        let ids = vec![a.clone(), b.clone()];
        let expected = if a < b {
            (a.clone(), b.clone())
        } else {
            (b.clone(), a.clone())
        };
        assert_eq!(s.conflicts_among(&ids).unwrap(), vec![expected]);
        assert_eq!(
            s.conflicts_among(&[a.clone(), b.clone(), c.clone()])
                .unwrap()
                .len(),
            2
        );
        assert!(
            s.conflicts_among(&[a.clone(), c.clone()])
                .unwrap()
                .is_empty()
        );

        assert!(
            s.add_edge(
                TargetKind::Knowledge,
                &a,
                TargetKind::Knowledge,
                &a,
                EdgeKind::LinkedTo,
                ""
            )
            .is_err()
        );
        assert!(matches!(
            s.add_edge(
                TargetKind::Knowledge,
                &a,
                TargetKind::Habit,
                "missing",
                EdgeKind::LinkedTo,
                ""
            ),
            Err(StoreError::NotFound(_))
        ));
        s.remove_edge(&linked.id).unwrap();
        assert!(matches!(
            s.remove_edge(&linked.id),
            Err(StoreError::NotFound(_))
        ));
        assert_eq!(s.edges_to(TargetKind::Knowledge, &b).unwrap().len(), 2);
    }
}
