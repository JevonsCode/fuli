//! FULI Bots under other FULI Bots.
//!
//! A FULI Bot is the memory of one piece of work. It can sit under another one (at most two
//! levels): it reads its parent's knowledge and rules, and keeps what it learns itself until
//! it is promoted to the parent. A Bot is long-lived (`long`) or temporary (`temp`); a
//! temporary one is put away once idle, after the person picks which of its items move up.

use rusqlite::{OptionalExtension as _, params};
use serde::{Deserialize, Serialize};

use crate::{FuliStore, StoreError, StoreResult};
use fuli_domain::{FuliAgent, LIFESPAN_LONG, LIFESPAN_TEMP, MountRole, now_rfc3339};

/// Parent → child → grandchild at most.
pub const MAX_DEPTH: usize = 2;
/// A temporary Bot with no activity for this long is suggested to be put away.
pub const TEMP_IDLE_DAYS: i64 = 7;

/// What putting a temporary Bot away did, so it can be undone.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetireOutcome {
    pub agent_id: String,
    /// Items moved to the parent, with the knowledge base each came from.
    pub promoted: Vec<(String, String)>,
}

impl FuliStore {
    /// The Bot's parent, its parent's parent, ... nearest first.
    pub fn agent_ancestors(&self, agent_id: &str) -> StoreResult<Vec<FuliAgent>> {
        let mut out = Vec::new();
        let mut cur = self.get_agent(agent_id)?;
        while let Some(a) = cur {
            let Some(pid) = a.parent_id.clone() else {
                break;
            };
            if out.len() >= MAX_DEPTH || pid == agent_id {
                break;
            }
            let parent = self.get_agent(&pid)?;
            if let Some(p) = &parent {
                out.push(p.clone());
            }
            cur = parent;
        }
        Ok(out)
    }

    /// Bots directly under this one (archived ones left out).
    pub fn list_child_agents(&self, parent_id: &str) -> StoreResult<Vec<FuliAgent>> {
        Ok(self
            .list_agents(false)?
            .into_iter()
            .filter(|a| a.parent_id.as_deref() == Some(parent_id))
            .collect())
    }

    /// Put `agent_id` under `parent_id` (or at the top with `None`). Refuses loops and a
    /// third level.
    pub fn set_agent_parent(&self, agent_id: &str, parent_id: Option<&str>) -> StoreResult<()> {
        self.get_agent(agent_id)?
            .ok_or_else(|| StoreError::NotFound(format!("agent {agent_id}")))?;
        if let Some(pid) = parent_id {
            if pid == agent_id {
                return Err(StoreError::InvalidInput(
                    "不能把一个 FULI Bot 放在它自己下面".into(),
                ));
            }
            self.get_agent(pid)?
                .ok_or_else(|| StoreError::NotFound(format!("agent {pid}")))?;
            let above = self.agent_ancestors(pid)?;
            if above.iter().any(|a| a.id == agent_id) {
                return Err(StoreError::InvalidInput("这样会绕成一个圈".into()));
            }
            let below = self.depth_below(agent_id)?;
            if above.len() + 1 + below > MAX_DEPTH {
                return Err(StoreError::InvalidInput(
                    "最多两层：上级 → 下级 → 再下一级".into(),
                ));
            }
        }
        self.conn.execute(
            "UPDATE agents SET parent_id = ?2, updated_at = ?3 WHERE id = ?1",
            params![agent_id, parent_id, now_rfc3339()],
        )?;
        Ok(())
    }

    /// How many levels hang below this Bot.
    fn depth_below(&self, agent_id: &str) -> StoreResult<usize> {
        let kids = self.list_child_agents(agent_id)?;
        let mut deepest = 0;
        for k in kids {
            deepest = deepest.max(1 + self.depth_below(&k.id)?);
            if deepest > MAX_DEPTH {
                break;
            }
        }
        Ok(deepest)
    }

    pub fn set_agent_lifespan(&self, agent_id: &str, lifespan: &str) -> StoreResult<()> {
        if lifespan != LIFESPAN_LONG && lifespan != LIFESPAN_TEMP {
            return Err(StoreError::InvalidInput("只能是 long 或 temp".into()));
        }
        self.conn.execute(
            "UPDATE agents SET lifespan = ?2, updated_at = ?3 WHERE id = ?1",
            params![agent_id, lifespan, now_rfc3339()],
        )?;
        Ok(())
    }

    /// A new FULI Bot under `parent_id`. A Bot of the same name is reused when it already sits
    /// there or nowhere; a same-named Bot elsewhere gets a distinct name.
    pub fn create_child_agent(
        &self,
        parent_id: &str,
        name: &str,
        description: &str,
        lifespan: &str,
    ) -> StoreResult<FuliAgent> {
        let parent = self
            .get_agent(parent_id)?
            .ok_or_else(|| StoreError::NotFound(format!("agent {parent_id}")))?;
        let mut final_name = name.trim().to_string();
        if let Some(existing) =
            self.find_agent_by_name_key(&fuli_domain::normalize_name_key(&final_name))?
            && existing.parent_id.as_deref() != Some(parent_id)
            && (existing.parent_id.is_some() || existing.id == parent_id)
        {
            final_name = format!("{} · {}", parent.name, final_name);
        }
        let agent = self.create_agent(&final_name, description, &parent.reply_lang, "")?;
        if agent.id == parent_id {
            return Err(StoreError::InvalidInput("名字和上级一样".into()));
        }
        self.set_agent_parent(&agent.id, Some(parent_id))?;
        self.set_agent_lifespan(&agent.id, lifespan)?;
        self.get_agent(&agent.id)?
            .ok_or_else(|| StoreError::NotFound(format!("agent {}", agent.id)))
    }

    /// Turn a knowledge base attached to `parent_id` into a long-lived child Bot that owns it
    /// (its items, sources and history stay as they are).
    pub fn split_kb_into_child(&self, parent_id: &str, kb_id: &str) -> StoreResult<FuliAgent> {
        let mounts = self.list_agent_mounts(parent_id)?;
        let mount = mounts
            .iter()
            .find(|m| m.kb_id == kb_id && m.mount_role != MountRole::Primary)
            .ok_or_else(|| {
                StoreError::InvalidInput("这个知识库不是挂在这个 FULI Bot 上的子项目".into())
            })?;
        let kb = self
            .get_kb(kb_id)?
            .ok_or_else(|| StoreError::NotFound(format!("knowledge base {kb_id}")))?;
        let name = mount.kb_name.replace(" 知识库", "");
        let child = self.create_child_agent(parent_id, &name, &kb.description, LIFESPAN_LONG)?;
        let tx = self.conn.unchecked_transaction()?;
        // The child's own empty knowledge base gives way to the one it takes over.
        if let Some(own) = self.primary_kb_for_agent(&child.id)?
            && own.id != kb_id
        {
            let empty: i64 = tx.query_row(
                "SELECT COUNT(*) FROM kb_items WHERE kb_id = ?1",
                [&own.id],
                |r| r.get(0),
            )?;
            tx.execute(
                "DELETE FROM agent_kb_mounts WHERE agent_id = ?1 AND kb_id = ?2",
                params![child.id, own.id],
            )?;
            if empty == 0 {
                tx.execute("DELETE FROM knowledge_bases WHERE id = ?1", [&own.id])?;
            }
        }
        tx.execute(
            "DELETE FROM agent_kb_mounts WHERE agent_id = ?1 AND kb_id = ?2",
            params![parent_id, kb_id],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO agent_kb_mounts (agent_id, kb_id, mount_role, created_at)
             VALUES (?1, ?2, 'primary', ?3)",
            params![child.id, kb_id, now_rfc3339()],
        )?;
        tx.commit()?;
        Ok(child)
    }

    /// Move one item of a Bot up to its parent's own knowledge base.
    pub fn promote_kb_item_to_parent(&self, agent_id: &str, item_id: &str) -> StoreResult<String> {
        let agent = self
            .get_agent(agent_id)?
            .ok_or_else(|| StoreError::NotFound(format!("agent {agent_id}")))?;
        let pid = agent
            .parent_id
            .ok_or_else(|| StoreError::InvalidInput("这个 FULI Bot 没有上级".into()))?;
        let to = self
            .primary_kb_for_agent(&pid)?
            .ok_or_else(|| StoreError::NotFound("上级的知识库".into()))?;
        self.move_kb_item(item_id, &to.id)
    }

    /// Temporary Bots with nothing new for `idle_days` (sessions, knowledge, edits).
    pub fn idle_temp_agents(&self, idle_days: i64) -> StoreResult<Vec<FuliAgent>> {
        let cutoff = fuli_domain::rfc3339_hours_ago(idle_days * 24);
        let mut out = Vec::new();
        for a in self.list_agents(false)? {
            if !a.is_temp() {
                continue;
            }
            let last: Option<String> = self
                .conn
                .query_row(
                    "SELECT MAX(t) FROM (
                        SELECT ?2 AS t
                        UNION ALL SELECT MAX(updated_at) FROM sessions WHERE agent_id = ?1
                        UNION ALL SELECT MAX(i.updated_at) FROM kb_items i
                            JOIN agent_kb_mounts m ON m.kb_id = i.kb_id
                            WHERE m.agent_id = ?1 AND m.mount_role = 'primary')",
                    params![a.id, a.updated_at],
                    |r| r.get(0),
                )
                .optional()?
                .flatten();
            if last.is_none_or(|t| t < cutoff) {
                out.push(a);
            }
        }
        Ok(out)
    }

    /// Put a temporary Bot away: the chosen items move up to its parent, the rest stay with
    /// the archived Bot (nothing is deleted). Undo with [`Self::undo_retire_agent`].
    pub fn retire_agent(
        &self,
        agent_id: &str,
        keep_item_ids: &[String],
    ) -> StoreResult<RetireOutcome> {
        let mut promoted = Vec::new();
        for id in keep_item_ids {
            let from = self.promote_kb_item_to_parent(agent_id, id)?;
            promoted.push((id.clone(), from));
        }
        self.conn.execute(
            "UPDATE agents SET archived = 1, updated_at = ?2 WHERE id = ?1",
            params![agent_id, now_rfc3339()],
        )?;
        Ok(RetireOutcome {
            agent_id: agent_id.to_string(),
            promoted,
        })
    }

    pub fn undo_retire_agent(&self, outcome: &RetireOutcome) -> StoreResult<()> {
        for (item, from) in &outcome.promoted {
            self.move_kb_item(item, from)?;
        }
        self.conn.execute(
            "UPDATE agents SET archived = 0, updated_at = ?2 WHERE id = ?1",
            params![outcome.agent_id, now_rfc3339()],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::UpsertKbItemInput;
    use fuli_domain::{KbItemStatus, KbItemType};

    fn item(store: &FuliStore, kb: &str, title: &str) -> String {
        store
            .upsert_kb_item(UpsertKbItemInput {
                id: None,
                kb_id: kb.into(),
                stable_key: None,
                item_type: KbItemType::Fact,
                status: KbItemStatus::Confirmed,
                lang: "zh-CN".into(),
                translation_of_id: None,
                title: title.into(),
                body: title.into(),
                context_summary: String::new(),
                aliases: Vec::new(),
                evidence: serde_json::json!({}),
                change_reason: String::new(),
                changed_by: "test".into(),
            })
            .unwrap()
            .id
    }

    #[test]
    fn children_read_up_keep_their_own_and_stay_two_levels_deep() {
        let s = FuliStore::open_in_memory().unwrap();
        let root = s.create_agent("活动承接", "", "zh-CN", "").unwrap();
        let half = s
            .create_child_agent(&root.id, "Halfday", "", LIFESPAN_LONG)
            .unwrap();
        let fix = s
            .create_child_agent(&half.id, "首屏白屏排查", "", LIFESPAN_TEMP)
            .unwrap();
        assert_eq!(half.parent_id.as_deref(), Some(root.id.as_str()));
        assert!(fix.is_temp());
        assert_eq!(
            s.agent_ancestors(&fix.id)
                .unwrap()
                .iter()
                .map(|a| a.name.as_str())
                .collect::<Vec<_>>(),
            ["Halfday", "活动承接"]
        );
        // No third level, no loops.
        assert!(
            s.create_child_agent(&fix.id, "再下一级", "", LIFESPAN_TEMP)
                .is_err()
        );
        assert!(s.set_agent_parent(&root.id, Some(&fix.id)).is_err());
        assert!(s.set_agent_parent(&root.id, Some(&root.id)).is_err());

        // The child sees the parent's knowledge; what it learns stays with it.
        let root_kb = s.primary_kb_for_agent(&root.id).unwrap().unwrap();
        item(&s, &root_kb.id, "locale 只看生效的 locale");
        let kbs: Vec<String> = s
            .authorized_kbs_for_agent(&fix.id)
            .unwrap()
            .into_iter()
            .map(|k| k.kb_id)
            .collect();
        assert!(kbs.contains(&root_kb.id));
        assert_eq!(
            s.primary_kb_for_agent(&fix.id).unwrap().unwrap().name,
            "首屏白屏排查 知识库"
        );
    }

    #[test]
    fn a_temporary_bot_is_put_away_with_the_chosen_items_moved_up_and_can_come_back() {
        let s = FuliStore::open_in_memory().unwrap();
        let root = s.create_agent("活动承接", "", "zh-CN", "").unwrap();
        let tmp = s
            .create_child_agent(&root.id, "排查", "", LIFESPAN_TEMP)
            .unwrap();
        let tmp_kb = s.primary_kb_for_agent(&tmp.id).unwrap().unwrap();
        let keep = item(&s, &tmp_kb.id, "白屏是 Deer 配置缺字段");
        let drop = item(&s, &tmp_kb.id, "试过清缓存没用");
        assert!(s.idle_temp_agents(TEMP_IDLE_DAYS).unwrap().is_empty());
        assert_eq!(s.idle_temp_agents(-1).unwrap().len(), 1);

        let out = s
            .retire_agent(&tmp.id, std::slice::from_ref(&keep))
            .unwrap();
        let root_kb = s.primary_kb_for_agent(&root.id).unwrap().unwrap();
        assert_eq!(s.get_kb_item(&keep).unwrap().unwrap().kb_id, root_kb.id);
        assert_eq!(s.get_kb_item(&drop).unwrap().unwrap().kb_id, tmp_kb.id);
        assert!(s.get_agent(&tmp.id).unwrap().unwrap().archived);

        s.undo_retire_agent(&out).unwrap();
        assert_eq!(s.get_kb_item(&keep).unwrap().unwrap().kb_id, tmp_kb.id);
        assert!(!s.get_agent(&tmp.id).unwrap().unwrap().archived);
    }

    #[test]
    fn an_attached_knowledge_base_becomes_a_child_bot_that_owns_it() {
        let s = FuliStore::open_in_memory().unwrap();
        let root = s.create_agent("活动承接", "", "zh-CN", "").unwrap();
        let kb = s.create_kb("Halfday", "半日游", "zh-CN", false).unwrap();
        s.mount_kb_to_agent(&root.id, &kb.id, MountRole::AttachedReadonly)
            .unwrap();
        let id = item(&s, &kb.id, "半日游页面 Deer 配置");
        let child = s.split_kb_into_child(&root.id, &kb.id).unwrap();
        assert_eq!(child.name, "Halfday");
        assert_eq!(
            s.primary_kb_for_agent(&child.id).unwrap().unwrap().id,
            kb.id
        );
        assert_eq!(s.list_agent_mounts(&root.id).unwrap().len(), 1);
        assert_eq!(s.get_kb_item(&id).unwrap().unwrap().kb_id, kb.id);
        assert!(s.split_kb_into_child(&root.id, &kb.id).is_err());
    }
}
