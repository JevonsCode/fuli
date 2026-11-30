//! Spot projects that should read each other.
//!
//! When the knowledge of one FULI Bot keeps naming another FULI Bot (its name, the first
//! word of its name, or the folder name of a repository bound to it), FULI proposes a link
//! from the first to the second. A proposal is only a dashed line until the person confirms
//! it; a link the person already confirmed or turned off is never touched again.

use std::collections::HashSet;

use fuli_domain::{KbItemStatus, KbLinkType, LinkAuthority};

use crate::{FuliStore, StoreResult};

/// Items that must name the other project before a link is proposed.
pub const LINK_SUGGEST_MIN_MENTIONS: usize = 3;
const SUGGESTED_WEIGHT: f64 = 0.6;

/// A proposed link that was just written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuggestedLink {
    pub from_agent: String,
    pub to_agent: String,
    pub mentions: usize,
}

/// What a project can be called in someone else's notes. Lower-case.
fn names_for(store: &FuliStore, agent: &fuli_domain::FuliAgent) -> StoreResult<Vec<String>> {
    let mut out: HashSet<String> = HashSet::new();
    let name = agent.name.trim().to_lowercase();
    if name.chars().count() >= 3 {
        out.insert(name.clone());
    }
    let words: Vec<&str> = name.split_whitespace().collect();
    if words.len() > 1 && words[0].chars().count() >= 4 {
        out.insert(words[0].to_string());
    }
    for b in store.list_agent_bindings(&agent.id)? {
        let last = b
            .canonical_key
            .trim_end_matches('/')
            .trim_end_matches(".git")
            .rsplit(['/', '\\', ':'])
            .next()
            .unwrap_or("")
            .to_lowercase();
        if last.chars().count() >= 4 {
            out.insert(last);
        }
    }
    Ok(out.into_iter().collect())
}

impl FuliStore {
    /// Propose links between projects whose knowledge names each other. Returns what was
    /// newly proposed; running it again proposes nothing new.
    pub fn suggest_kb_links(&self) -> StoreResult<Vec<SuggestedLink>> {
        let agents = self.list_agents(false)?;
        let links = self.list_kb_links()?;
        let mut primary = Vec::new();
        for a in &agents {
            if let Some(kb) = self.primary_kb_for_agent(&a.id)? {
                primary.push((a, kb.id, names_for(self, a)?));
            }
        }
        let mut out = Vec::new();
        for (a, a_kb, _) in &primary {
            let family: HashSet<String> = self
                .agent_ancestors(&a.id)?
                .into_iter()
                .map(|x| x.id)
                .collect();
            // Where this Bot (or a Bot above it) already points: never proposed again.
            let mut from_kbs = vec![a_kb.clone()];
            for id in &family {
                if let Some(kb) = self.primary_kb_for_agent(id)? {
                    from_kbs.push(kb.id);
                }
            }
            let items = self.list_kb_items(Some(a_kb), Some(KbItemStatus::Confirmed))?;
            let texts: Vec<(String, String)> = items
                .iter()
                .map(|i| {
                    (
                        i.title.clone(),
                        format!("{}\n{}", i.title, i.body).to_lowercase(),
                    )
                })
                .collect();
            for (b, b_kb, names) in &primary {
                if b.id == a.id
                    || names.is_empty()
                    || family.contains(&b.id)
                    || self.agent_ancestors(&b.id)?.iter().any(|x| x.id == a.id)
                    || links
                        .iter()
                        .any(|l| l.to_kb_id == *b_kb && from_kbs.contains(&l.from_kb_id))
                {
                    continue;
                }
                let hits: Vec<&String> = texts
                    .iter()
                    .filter(|(_, t)| names.iter().any(|n| t.contains(n.as_str())))
                    .map(|(title, _)| title)
                    .collect();
                if hits.len() < LINK_SUGGEST_MIN_MENTIONS {
                    continue;
                }
                let examples: Vec<String> = hits
                    .iter()
                    .take(2)
                    .map(|t| format!("「{}」", t.chars().take(24).collect::<String>()))
                    .collect();
                let rationale = format!(
                    "「{}」有 {} 条知识提到「{}」，比如{}",
                    a.name,
                    hits.len(),
                    b.name,
                    examples.join("、")
                );
                self.upsert_kb_link(
                    a_kb,
                    b_kb,
                    KbLinkType::Cites,
                    LinkAuthority::Suggested,
                    SUGGESTED_WEIGHT,
                    &rationale,
                )?;
                out.push(SuggestedLink {
                    from_agent: a.name.clone(),
                    to_agent: b.name.clone(),
                    mentions: hits.len(),
                });
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::UpsertKbItemInput;
    use fuli_domain::{BindingKind, BindingRole, KbItemType, LIFESPAN_LONG};

    fn note(s: &FuliStore, kb: &str, title: &str) {
        s.upsert_kb_item(UpsertKbItemInput {
            id: None,
            kb_id: kb.into(),
            stable_key: None,
            item_type: KbItemType::Fact,
            status: KbItemStatus::Confirmed,
            lang: "zh-CN".into(),
            translation_of_id: None,
            title: title.into(),
            body: String::new(),
            context_summary: String::new(),
            aliases: Vec::new(),
            evidence: serde_json::json!({}),
            change_reason: String::new(),
            changed_by: "test".into(),
        })
        .unwrap();
    }

    #[test]
    fn a_project_that_keeps_naming_another_gets_a_proposed_link_once() {
        let s = FuliStore::open_in_memory().unwrap();
        let act = s.create_agent("活动承接", "", "zh-CN", "").unwrap();
        let deer = s.create_agent("Deer Framework", "", "zh-CN", "").unwrap();
        let other = s.create_agent("复利", "", "zh-CN", "").unwrap();
        s.bind_agent(
            &deer.id,
            BindingKind::DirPath,
            "/w/deer-framework",
            BindingRole::Own,
            "local",
        )
        .unwrap();
        let act_kb = s.primary_kb_for_agent(&act.id).unwrap().unwrap().id;
        note(&s, &act_kb, "半日游开关在 Deer 平台配置");
        note(&s, &act_kb, "落地页模块顺序由 deer-framework 的 DSL 决定");
        note(&s, &act_kb, "Deer FAT 配置改完要发布");
        note(&s, &act_kb, "locale 只看生效的 locale");

        let got = s.suggest_kb_links().unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(
            (got[0].from_agent.as_str(), got[0].to_agent.as_str(), got[0].mentions),
            ("活动承接", "Deer Framework", 3)
        );
        let link = &s.list_kb_links().unwrap()[0];
        assert_eq!(link.authority, LinkAuthority::Suggested);
        assert!(link.rationale.contains("3 条知识提到「Deer Framework」"));
        // Proposed links are not read until confirmed.
        assert!(
            !s.authorized_kbs_for_agent(&act.id)
                .unwrap()
                .iter()
                .any(|k| k.kb_name.starts_with("Deer"))
        );
        assert!(s.suggest_kb_links().unwrap().is_empty());

        // Turned off by the person: stays off.
        let deer_kb = s.primary_kb_for_agent(&deer.id).unwrap().unwrap().id;
        s.upsert_kb_link(
            &act_kb,
            &deer_kb,
            KbLinkType::Cites,
            LinkAuthority::Revoked,
            0.9,
            "",
        )
        .unwrap();
        assert!(s.suggest_kb_links().unwrap().is_empty());
        let _ = other;
    }

    #[test]
    fn children_are_not_proposed_what_their_parent_already_reads() {
        let s = FuliStore::open_in_memory().unwrap();
        let act = s.create_agent("活动承接", "", "zh-CN", "").unwrap();
        let half = s
            .create_child_agent(&act.id, "Halfday", "", LIFESPAN_LONG)
            .unwrap();
        let deer = s.create_agent("Deer Framework", "", "zh-CN", "").unwrap();
        let act_kb = s.primary_kb_for_agent(&act.id).unwrap().unwrap().id;
        let deer_kb = s.primary_kb_for_agent(&deer.id).unwrap().unwrap().id;
        s.upsert_kb_link(
            &act_kb,
            &deer_kb,
            KbLinkType::Cites,
            LinkAuthority::HumanConfirmed,
            0.9,
            "",
        )
        .unwrap();
        let half_kb = s.primary_kb_for_agent(&half.id).unwrap().unwrap().id;
        for t in ["Deer 配置 1", "Deer 配置 2", "Deer 配置 3", "提到 活动承接 一次"] {
            note(&s, &half_kb, t);
        }
        // Nothing: the parent already reads Deer, and parents are read anyway.
        assert!(s.suggest_kb_links().unwrap().is_empty());
    }
}
