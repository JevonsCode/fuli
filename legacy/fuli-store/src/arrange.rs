//! Arranging FULI Bots: merge one Bot into another (with an exact undo record),
//! move a knowledge item to another knowledge base, and reorder the Bot list.
//!
//! Every write here is one transaction. `merge_agents` never deletes anything: the
//! merged-away Bot is archived, and the returned [`MergeUndo`] lists exactly which rows
//! moved so [`FuliStore::undo_merge`] can put them back.

use fuli_domain::now_rfc3339;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::{FuliStore, StoreError, StoreResult};

/// What one merge moved. Serialized as JSON and handed back to `undo_merge`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeUndo {
    pub from_agent_id: String,
    pub into_agent_id: String,
    /// Primary KBs at merge time (items moved from the first to the second).
    pub from_kb_id: Option<String>,
    pub into_kb_id: Option<String>,
    /// `updated_at` of the merged-away Bot before it was archived.
    pub from_updated_at: String,
    pub binding_ids: Vec<String>,
    pub workstream_ids: Vec<String>,
    pub workflow_ids: Vec<String>,
    /// `(client_id, session_id)`
    pub sessions: Vec<(String, String)>,
    pub rule_ids: Vec<String>,
    pub kb_item_ids: Vec<String>,
    /// Attached knowledge bases newly mounted on the target Bot.
    pub added_mount_kb_ids: Vec<String>,
}

impl FuliStore {
    /// Merge Bot `from` into Bot `into` and archive `from`. Bindings that `into` already
    /// has, and attached KBs it already mounts, are left where they are.
    pub fn merge_agents(&self, from: &str, into: &str) -> StoreResult<MergeUndo> {
        if from == into {
            return Err(StoreError::InvalidInput(
                "cannot merge a FULI Bot into itself".into(),
            ));
        }
        let from_agent = self
            .get_agent(from)?
            .ok_or_else(|| StoreError::NotFound(format!("agent {from}")))?;
        let into_agent = self
            .get_agent(into)?
            .ok_or_else(|| StoreError::NotFound(format!("agent {into}")))?;
        if from_agent.archived || into_agent.archived {
            return Err(StoreError::InvalidInput(
                "cannot merge an archived FULI Bot".into(),
            ));
        }
        let from_kb_id = self.primary_kb_for_agent(from)?.map(|k| k.id);
        let into_kb_id = self.primary_kb_for_agent(into)?.map(|k| k.id);

        let tx = self.conn.unchecked_transaction()?;
        let ids = |sql: &str, args: &[&str]| -> StoreResult<Vec<String>> {
            let mut stmt = tx.prepare(sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(args), |r| r.get(0))?;
            rows.collect::<Result<Vec<String>, _>>().map_err(Into::into)
        };

        let binding_ids = ids(
            "SELECT b.id FROM agent_bindings b
             WHERE b.agent_id = ?1 AND NOT EXISTS (
               SELECT 1 FROM agent_bindings t
               WHERE t.agent_id = ?2 AND t.kind = b.kind AND t.canonical_key = b.canonical_key)
             ORDER BY b.id",
            &[from, into],
        )?;
        for id in &binding_ids {
            tx.execute(
                "UPDATE agent_bindings SET agent_id = ?1 WHERE id = ?2",
                params![into, id],
            )?;
        }

        let workstream_ids = ids(
            "SELECT id FROM workstreams WHERE agent_id = ?1 ORDER BY id",
            &[from],
        )?;
        tx.execute(
            "UPDATE workstreams SET agent_id = ?1 WHERE agent_id = ?2",
            params![into, from],
        )?;

        let workflow_ids = ids(
            "SELECT id FROM workflows WHERE agent_id = ?1 ORDER BY id",
            &[from],
        )?;
        tx.execute(
            "UPDATE workflows SET agent_id = ?1 WHERE agent_id = ?2",
            params![into, from],
        )?;

        let sessions = {
            let mut stmt = tx.prepare(
                "SELECT client_id, session_id FROM sessions WHERE agent_id = ?1
                 ORDER BY client_id, session_id",
            )?;
            let rows = stmt.query_map([from], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<Result<Vec<(String, String)>, _>>()?
        };
        tx.execute(
            "UPDATE sessions SET agent_id = ?1 WHERE agent_id = ?2",
            params![into, from],
        )?;

        let rule_ids = ids(
            "SELECT id FROM rules_and_prefs WHERE scope_kind = 'agent' AND scope_id = ?1 ORDER BY id",
            &[from],
        )?;
        tx.execute(
            "UPDATE rules_and_prefs SET scope_id = ?1 WHERE scope_kind = 'agent' AND scope_id = ?2",
            params![into, from],
        )?;

        let kb_item_ids = match (&from_kb_id, &into_kb_id) {
            (Some(fk), Some(ik)) if fk != ik => {
                let moved = ids(
                    "SELECT id FROM kb_items WHERE kb_id = ?1 ORDER BY id",
                    &[fk],
                )?;
                tx.execute(
                    "UPDATE kb_items SET kb_id = ?1 WHERE kb_id = ?2",
                    params![ik, fk],
                )?;
                tx.execute(
                    "UPDATE kb_items_fts SET kb_id = ?1 WHERE kb_id = ?2",
                    params![ik, fk],
                )?;
                moved
            }
            _ => Vec::new(),
        };

        let added_mount_kb_ids = ids(
            "SELECT m.kb_id FROM agent_kb_mounts m
             WHERE m.agent_id = ?1 AND m.mount_role = 'attached_readonly'
               AND NOT EXISTS (SELECT 1 FROM agent_kb_mounts t
                               WHERE t.agent_id = ?2 AND t.kb_id = m.kb_id)
             ORDER BY m.kb_id",
            &[from, into],
        )?;
        let now = now_rfc3339();
        for kb in &added_mount_kb_ids {
            tx.execute(
                "INSERT INTO agent_kb_mounts (agent_id, kb_id, mount_role, created_at)
                 VALUES (?1, ?2, 'attached_readonly', ?3)",
                params![into, kb, now],
            )?;
        }

        tx.execute(
            "UPDATE agents SET archived = 1, updated_at = ?1 WHERE id = ?2",
            params![now, from],
        )?;
        tx.commit()?;

        Ok(MergeUndo {
            from_agent_id: from.to_string(),
            into_agent_id: into.to_string(),
            from_kb_id,
            into_kb_id,
            from_updated_at: from_agent.updated_at,
            binding_ids,
            workstream_ids,
            workflow_ids,
            sessions,
            rule_ids,
            kb_item_ids,
            added_mount_kb_ids,
        })
    }

    /// Reverse a merge. Only rows that are still on the target Bot go back, so anything
    /// the user moved again after the merge stays where they put it.
    pub fn undo_merge(&self, record: &MergeUndo) -> StoreResult<()> {
        let (from, into) = (&record.from_agent_id, &record.into_agent_id);
        if self.get_agent(from)?.is_none() {
            return Err(StoreError::NotFound(format!("agent {from}")));
        }
        let tx = self.conn.unchecked_transaction()?;
        for id in &record.binding_ids {
            tx.execute(
                "UPDATE agent_bindings SET agent_id = ?1 WHERE id = ?2 AND agent_id = ?3",
                params![from, id, into],
            )?;
        }
        for id in &record.workstream_ids {
            tx.execute(
                "UPDATE workstreams SET agent_id = ?1 WHERE id = ?2 AND agent_id = ?3",
                params![from, id, into],
            )?;
        }
        for id in &record.workflow_ids {
            tx.execute(
                "UPDATE workflows SET agent_id = ?1 WHERE id = ?2 AND agent_id = ?3",
                params![from, id, into],
            )?;
        }
        for (client, session) in &record.sessions {
            tx.execute(
                "UPDATE sessions SET agent_id = ?1
                 WHERE client_id = ?2 AND session_id = ?3 AND agent_id = ?4",
                params![from, client, session, into],
            )?;
        }
        for id in &record.rule_ids {
            tx.execute(
                "UPDATE rules_and_prefs SET scope_id = ?1
                 WHERE id = ?2 AND scope_kind = 'agent' AND scope_id = ?3",
                params![from, id, into],
            )?;
        }
        if let (Some(fk), Some(ik)) = (&record.from_kb_id, &record.into_kb_id) {
            for id in &record.kb_item_ids {
                let n = tx.execute(
                    "UPDATE kb_items SET kb_id = ?1 WHERE id = ?2 AND kb_id = ?3",
                    params![fk, id, ik],
                )?;
                if n > 0 {
                    tx.execute(
                        "UPDATE kb_items_fts SET kb_id = ?1 WHERE item_id = ?2",
                        params![fk, id],
                    )?;
                }
            }
        }
        for kb in &record.added_mount_kb_ids {
            tx.execute(
                "DELETE FROM agent_kb_mounts
                 WHERE agent_id = ?1 AND kb_id = ?2 AND mount_role = 'attached_readonly'",
                params![into, kb],
            )?;
        }
        tx.execute(
            "UPDATE agents SET archived = 0, updated_at = ?1 WHERE id = ?2",
            params![record.from_updated_at, from],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Move one knowledge item to another knowledge base. Returns the KB it came from.
    pub fn move_kb_item(&self, item_id: &str, to_kb_id: &str) -> StoreResult<String> {
        let prev: String = self
            .conn
            .query_row("SELECT kb_id FROM kb_items WHERE id = ?1", [item_id], |r| {
                r.get(0)
            })
            .optional()?
            .ok_or_else(|| StoreError::NotFound(format!("kb_item {item_id}")))?;
        let target = self
            .get_kb(to_kb_id)?
            .ok_or_else(|| StoreError::NotFound(format!("knowledge base {to_kb_id}")))?;
        if prev == to_kb_id {
            return Ok(prev);
        }
        if target.read_only {
            return Err(StoreError::InvalidInput(
                "the target knowledge base is read-only".into(),
            ));
        }
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "UPDATE kb_items SET kb_id = ?1 WHERE id = ?2",
            params![to_kb_id, item_id],
        )?;
        tx.execute(
            "UPDATE kb_items_fts SET kb_id = ?1 WHERE item_id = ?2",
            params![to_kb_id, item_id],
        )?;
        tx.commit()?;
        Ok(prev)
    }

    /// Put the listed Bots in this order (1, 2, 3, ...). Bots not listed keep their
    /// place value; a new Bot (0) shows first.
    pub fn reorder_agents(&self, ordered_ids: &[String]) -> StoreResult<()> {
        let tx = self.conn.unchecked_transaction()?;
        for (idx, id) in ordered_ids.iter().enumerate() {
            tx.execute(
                "UPDATE agents SET sort_order = ?1 WHERE id = ?2",
                params![idx as i64 + 1, id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CheckpointInput, UpsertKbItemInput, UpsertRuleInput};
    use fuli_domain::{
        BindingKind, BindingRole, ConstraintClass, KbItemStatus, KbItemType, MountRole,
        PreferenceAspect, RuleApplicability, RuleAuthority, RuleScope, RuleStatus, WorkflowStatus,
    };

    fn item(store: &FuliStore, kb_id: &str, title: &str) -> String {
        store
            .upsert_kb_item(UpsertKbItemInput {
                id: None,
                kb_id: kb_id.into(),
                stable_key: None,
                item_type: KbItemType::Fact,
                status: KbItemStatus::Confirmed,
                lang: "zh-CN".into(),
                translation_of_id: None,
                title: title.into(),
                body: format!("{title} 的内容"),
                context_summary: String::new(),
                aliases: vec![],
                evidence: serde_json::json!({}),
                change_reason: String::new(),
                changed_by: "test".into(),
            })
            .unwrap()
            .id
    }

    fn rule(store: &FuliStore, agent_id: &str) -> String {
        store
            .upsert_rule_or_pref(UpsertRuleInput {
                id: None,
                scope_kind: RuleScope::Agent,
                scope_id: agent_id.into(),
                constraint_class: ConstraintClass::Preference,
                aspect: PreferenceAspect::Taste,
                pref_key: "reply.lang".into(),
                authority: RuleAuthority::HumanExplicit,
                status: RuleStatus::Active,
                content: "回复用中文".into(),
                rationale: String::new(),
                applicability: RuleApplicability::default(),
            })
            .unwrap()
            .id
    }

    /// Every row a merge can touch, as sorted text, so a round trip can be compared.
    fn snapshot(store: &FuliStore) -> Vec<String> {
        let queries = [
            "SELECT id || '|' || archived || '|' || updated_at FROM agents",
            "SELECT id || '|' || agent_id || '|' || canonical_key FROM agent_bindings",
            "SELECT agent_id || '|' || kb_id || '|' || mount_role FROM agent_kb_mounts",
            "SELECT id || '|' || agent_id FROM workstreams",
            "SELECT id || '|' || agent_id FROM workflows",
            "SELECT client_id || '|' || session_id || '|' || IFNULL(agent_id, '') FROM sessions",
            "SELECT id || '|' || scope_kind || '|' || scope_id FROM rules_and_prefs",
            "SELECT id || '|' || kb_id || '|' || updated_at FROM kb_items",
            "SELECT item_id || '|' || kb_id FROM kb_items_fts",
        ];
        let mut out = Vec::new();
        for (i, q) in queries.iter().enumerate() {
            let mut stmt = store.conn.prepare(q).unwrap();
            let mut rows: Vec<String> = stmt
                .query_map([], |r| r.get::<_, String>(0))
                .unwrap()
                .map(|r| format!("{i}:{}", r.unwrap()))
                .collect();
            rows.sort();
            out.extend(rows);
        }
        out
    }

    struct Fixture {
        store: FuliStore,
        a: String,
        b: String,
        a_kb: String,
        b_kb: String,
        shared_kb: String,
        a_only_kb: String,
    }

    fn fixture() -> Fixture {
        let store = FuliStore::open_in_memory().unwrap();
        let a = store.create_agent("旧项目", "", "zh-CN", "").unwrap().id;
        let b = store.create_agent("新项目", "", "zh-CN", "").unwrap().id;
        let a_kb = store.primary_kb_for_agent(&a).unwrap().unwrap().id;
        let b_kb = store.primary_kb_for_agent(&b).unwrap().unwrap().id;

        let git = "https://github.com/acme/app.git";
        store
            .bind_agent(&a, BindingKind::GitRemote, git, BindingRole::Own, "origin")
            .unwrap();
        store
            .bind_agent(&b, BindingKind::GitRemote, git, BindingRole::Own, "origin")
            .unwrap();
        store
            .bind_agent(
                &a,
                BindingKind::DirPath,
                "/tmp/old-app",
                BindingRole::Own,
                "local",
            )
            .unwrap();

        let shared_kb = store.create_kb("公司规范", "", "zh-CN", true).unwrap().id;
        let a_only_kb = store.create_kb("设计规范", "", "zh-CN", true).unwrap().id;
        for kb in [&shared_kb, &a_only_kb] {
            store
                .mount_kb_to_agent(&a, kb, MountRole::AttachedReadonly)
                .unwrap();
        }
        store
            .mount_kb_to_agent(&b, &shared_kb, MountRole::AttachedReadonly)
            .unwrap();

        item(&store, &a_kb, "端口");
        item(&store, &a_kb, "发版");
        item(&store, &b_kb, "已有");
        rule(&store, &a);
        store
            .checkpoint_workstream(CheckpointInput {
                workstream_id: None,
                agent_id: a.clone(),
                title: Some("迁移".into()),
                status: None,
                worktree_path: None,
                branch_name: None,
                goal: "迁移".into(),
                current_state: "进行中".into(),
                decisions: vec![],
                next_steps: vec![],
                reused_refs: vec![],
                source_client: "codex".into(),
                source_session_id: "s1".into(),
            })
            .unwrap();
        store
            .upsert_workflow(
                None,
                &a,
                "发版检查",
                "",
                &["a".into()],
                WorkflowStatus::Active,
            )
            .unwrap();
        store
            .upsert_session("codex", "s1", Some(&a), None, "/tmp/old-app", None)
            .unwrap();
        Fixture {
            store,
            a,
            b,
            a_kb,
            b_kb,
            shared_kb,
            a_only_kb,
        }
    }

    fn count(store: &FuliStore, sql: &str, arg: &str) -> i64 {
        store.conn.query_row(sql, [arg], |r| r.get(0)).unwrap()
    }

    #[test]
    fn merge_moves_everything_into_the_target_and_archives_the_source() {
        let f = fixture();
        let s = &f.store;
        let undo = s.merge_agents(&f.a, &f.b).unwrap();

        assert!(s.get_agent(&f.a).unwrap().unwrap().archived);
        assert!(!s.list_agents(false).unwrap().iter().any(|x| x.id == f.a));

        // The duplicate git remote stays behind; the folder binding moves.
        assert_eq!(undo.binding_ids.len(), 1);
        let b_keys: Vec<_> = s
            .list_agent_bindings(&f.b)
            .unwrap()
            .into_iter()
            .map(|x| x.canonical_key)
            .collect();
        assert_eq!(b_keys.len(), 2);
        assert!(b_keys.iter().any(|k| k.contains("old-app")));

        let q = |sql: &str, id: &str| count(s, sql, id);
        assert_eq!(
            q("SELECT COUNT(*) FROM workstreams WHERE agent_id = ?1", &f.b),
            1
        );
        assert_eq!(
            q("SELECT COUNT(*) FROM workflows WHERE agent_id = ?1", &f.b),
            1
        );
        assert_eq!(
            q("SELECT COUNT(*) FROM sessions WHERE agent_id = ?1", &f.b),
            1
        );
        assert_eq!(
            q(
                "SELECT COUNT(*) FROM rules_and_prefs WHERE scope_id = ?1",
                &f.b
            ),
            1
        );
        assert_eq!(
            q("SELECT COUNT(*) FROM kb_items WHERE kb_id = ?1", &f.b_kb),
            3
        );
        assert_eq!(
            q("SELECT COUNT(*) FROM kb_items WHERE kb_id = ?1", &f.a_kb),
            0
        );
        assert_eq!(
            q(
                "SELECT COUNT(*) FROM kb_items_fts WHERE kb_id = ?1",
                &f.b_kb
            ),
            3,
            "search index follows the items"
        );

        // The attached KB only A had is now on B; the shared one is not duplicated.
        assert_eq!(undo.added_mount_kb_ids, vec![f.a_only_kb.clone()]);
        let b_mounts: Vec<_> = s
            .list_agent_mounts(&f.b)
            .unwrap()
            .into_iter()
            .map(|m| m.kb_id)
            .collect();
        assert!(b_mounts.contains(&f.a_only_kb));
        assert_eq!(b_mounts.iter().filter(|k| **k == f.shared_kb).count(), 1);

        // Work in A's folder now resolves to B.
        let (res, _) = s.resolve_agent_by_cwd("/tmp/old-app").unwrap();
        assert!(matches!(
            res,
            fuli_domain::AgentResolution::Matched { ref agent, .. } if agent.id == f.b
        ));
    }

    #[test]
    fn undo_merge_restores_every_row() {
        let f = fixture();
        let before = snapshot(&f.store);
        let undo = f.store.merge_agents(&f.a, &f.b).unwrap();
        assert_ne!(snapshot(&f.store), before);

        // The record survives a JSON round trip (the UI and MCP hand it back as JSON).
        let json = serde_json::to_string(&undo).unwrap();
        let back: MergeUndo = serde_json::from_str(&json).unwrap();
        f.store.undo_merge(&back).unwrap();
        assert_eq!(snapshot(&f.store), before);
    }

    #[test]
    fn undo_leaves_rows_the_user_moved_again_after_the_merge() {
        let f = fixture();
        let c = f.store.create_agent("第三个", "", "zh-CN", "").unwrap().id;
        let c_kb = f.store.primary_kb_for_agent(&c).unwrap().unwrap().id;
        let undo = f.store.merge_agents(&f.a, &f.b).unwrap();
        let moved_item = undo.kb_item_ids[0].clone();
        f.store.move_kb_item(&moved_item, &c_kb).unwrap();
        f.store.undo_merge(&undo).unwrap();
        assert_eq!(
            f.store.get_kb_item(&moved_item).unwrap().unwrap().kb_id,
            c_kb
        );
        assert!(!f.store.get_agent(&f.a).unwrap().unwrap().archived);
    }

    #[test]
    fn merge_refuses_itself_archived_and_missing_bots() {
        let f = fixture();
        let s = &f.store;
        assert!(matches!(
            s.merge_agents(&f.a, &f.a),
            Err(StoreError::InvalidInput(_))
        ));
        assert!(matches!(
            s.merge_agents(&f.a, "nope"),
            Err(StoreError::NotFound(_))
        ));
        let c = s.create_agent("第三个", "", "zh-CN", "").unwrap().id;
        s.merge_agents(&c, &f.b).unwrap();
        assert!(matches!(
            s.merge_agents(&f.a, &c),
            Err(StoreError::InvalidInput(_))
        ));
        assert!(matches!(
            s.merge_agents(&c, &f.a),
            Err(StoreError::InvalidInput(_))
        ));
        // Nothing moved by the refused merges.
        assert_eq!(
            count(s, "SELECT COUNT(*) FROM kb_items WHERE kb_id = ?1", &f.a_kb),
            2
        );
    }

    #[test]
    fn move_kb_item_returns_previous_kb_and_refuses_read_only() {
        let f = fixture();
        let s = &f.store;
        let id = item(s, &f.a_kb, "单条");
        assert_eq!(s.move_kb_item(&id, &f.b_kb).unwrap(), f.a_kb);
        assert_eq!(s.get_kb_item(&id).unwrap().unwrap().kb_id, f.b_kb);
        let fts_kb: String = s
            .conn
            .query_row(
                "SELECT kb_id FROM kb_items_fts WHERE item_id = ?1",
                [&id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(fts_kb, f.b_kb, "search index follows the item");
        // Moving back is the undo.
        assert_eq!(s.move_kb_item(&id, &f.a_kb).unwrap(), f.b_kb);
        assert_eq!(s.get_kb_item(&id).unwrap().unwrap().kb_id, f.a_kb);
        // Same KB is a no-op.
        assert_eq!(s.move_kb_item(&id, &f.a_kb).unwrap(), f.a_kb);
        assert!(matches!(
            s.move_kb_item(&id, &f.shared_kb),
            Err(StoreError::InvalidInput(_))
        ));
        assert!(matches!(
            s.move_kb_item("nope", &f.b_kb),
            Err(StoreError::NotFound(_))
        ));
    }

    #[test]
    fn reorder_agents_sets_list_order_and_new_bots_show_first() {
        let f = fixture();
        let s = &f.store;
        let c = s.create_agent("第三个", "", "zh-CN", "").unwrap().id;
        let order = vec![f.b.clone(), c.clone(), f.a.clone()];
        s.reorder_agents(&order).unwrap();
        let ids: Vec<_> = s
            .list_agents(false)
            .unwrap()
            .into_iter()
            .map(|x| x.id)
            .collect();
        assert_eq!(ids, order);

        let d = s.create_agent("最新", "", "zh-CN", "").unwrap().id;
        let ids: Vec<_> = s
            .list_agents(false)
            .unwrap()
            .into_iter()
            .map(|x| x.id)
            .collect();
        assert_eq!(ids[0], d);
    }

    #[test]
    fn v3_database_gains_sort_order_on_open() {
        let dir = std::env::temp_dir().join(format!("fuli-v4-{}", fuli_domain::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("fuli.db");
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            crate::schema::initialize_database(&conn).unwrap();
            // Pretend this database was written before v4.
            conn.execute_batch(
                "ALTER TABLE agents DROP COLUMN sort_order;
                 ALTER TABLE roundtable_exchanges DROP COLUMN fail_reason;",
            )
            .unwrap();
            conn.pragma_update(None, "user_version", 3).unwrap();
        }
        let store = FuliStore::open_path(&path).unwrap();
        let a = store.create_agent("甲", "", "zh-CN", "").unwrap().id;
        store.reorder_agents(&[a]).unwrap();
        let v: i32 = store
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(v, crate::schema::SCHEMA_VERSION);
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
