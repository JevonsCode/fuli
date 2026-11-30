//! The concierge's own thinking: one of the person's AI clients (Claude Code by default),
//! in a conversation of its own that FULI keeps resuming, reads the message and the list of
//! projects and decides where it goes. The rule-based router stays as the fallback when no
//! client is installed, the client fails, or its answer cannot be used.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::concierge::BotSessionLedger;

/// Setting: the client the concierge thinks with (`auto` = the first installed of
/// [`BRAIN_CLIENTS`]), or `off` for rules only.
pub const SETTING_CONCIERGE_BRAIN: &str = "concierge_brain";
/// Clients that can be the concierge's runtime (read-only, resumable, scripted).
pub const BRAIN_CLIENTS: &[&str] = &["claude-code", "codex", "opencode"];

/// Settings key holding the concierge's own conversation in `client`.
pub fn brain_session_key(client: &str) -> String {
    format!("concierge_brain_session.{client}")
}

/// What the concierge knows about one project when it decides.
#[derive(Debug, Clone)]
pub struct BrainProject {
    pub ledger: BotSessionLedger,
    /// Repositories and folders bound to it.
    pub places: Vec<String>,
    /// Sub-project names (its other knowledge bases).
    pub subs: Vec<String>,
    /// The FULI Bot it sits under, by name.
    pub parent: Option<String>,
    pub temp: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrainDecision {
    pub agent_id: Option<String>,
    pub client: Option<String>,
    /// `Some(true)` continue the project's latest conversation in that client, `Some(false)`
    /// start a new one, `None` let the router decide.
    pub resume: Option<bool>,
    pub reason: String,
    /// The concierge could not tell and asks this instead.
    pub question: Option<String>,
    /// No FULI Bot fits: make a temporary one with this name under `agent_id`.
    pub new_temp_name: Option<String>,
}

fn short(s: &str, max: usize) -> String {
    let t = s.trim().replace('\n', " ");
    if t.chars().count() <= max {
        t
    } else {
        format!("{}…", t.chars().take(max).collect::<String>())
    }
}

/// The turn sent to the concierge's conversation. It carries everything needed, so a fresh
/// conversation works as well as a resumed one.
pub fn brain_prompt(message: &str, projects: &[BrainProject], clients: &[String]) -> String {
    let mut out = String::from(
        "你是 FULI 的大管家。用户在 FULI 里对你说了一句话，你只负责决定交给哪个项目（FULI Bot）、\
         用哪个客户端、接着原来的会话还是新开一个，不要动手做这件事，也不要调用任何工具。\n\
         只回一行 JSON，不要别的文字：\n\
         {\"project\":\"项目编号或 null\",\"client\":\"客户端或 null\",\"session\":\"resume|new|auto\",\
         \"reason\":\"一句话理由，说人话\",\"question\":\"拿不准时问用户的一句话，否则 null\",\"new_temp\":\"新临时 FULI Bot 的名字或 null\"}\n\
         一个 FULI Bot 是一件事的记忆，可以有下级；越具体的下级越合适就选下级。\n\
         这句话是一件具体的新任务、现有 FULI Bot 都不是专门做它的：new_temp 填一个按这件事起的短名字（比如「首屏白屏排查」），\
         project 填它应该挂在下面的那个 FULI Bot，FULI 会在那下面新建一个临时 FULI Bot；否则 new_temp 填 null。\n\
         拿不准是哪个项目时 project 填 null 并写 question；问所有项目的整体情况时 project 也填 null、question 填 null。\n\n",
    );
    out.push_str(&format!("能用的客户端：{}\n\n项目：\n", clients.join("、")));
    for (i, p) in projects.iter().enumerate() {
        let l = &p.ledger;
        out.push_str(&format!(
            "{}. 编号 {} ·「{}」",
            i + 1,
            l.agent_id,
            l.agent_name
        ));
        if let Some(parent) = &p.parent {
            out.push_str(&format!("（在「{parent}」下面）"));
        }
        if p.temp {
            out.push_str("（临时）");
        }
        if !l.description.trim().is_empty() {
            out.push_str(&format!("：{}", short(&l.description, 120)));
        }
        out.push('\n');
        if !p.subs.is_empty() {
            out.push_str(&format!("   子项目：{}\n", p.subs.join("、")));
        }
        if !p.places.is_empty() {
            out.push_str(&format!("   仓库和文件夹：{}\n", p.places.join("、")));
        }
        if let Some(ws) = &l.active_workstream_title {
            out.push_str(&format!("   正在做：{}\n", short(ws, 80)));
        }
        for s in l.recent_sessions.iter().take(3) {
            out.push_str(&format!(
                "   最近会话：{} · {} · {}\n",
                s.client_id,
                s.last_seen_at.get(..16).unwrap_or(&s.last_seen_at),
                short(&s.summary, 80)
            ));
        }
    }
    out.push_str(&format!("\n用户说：{}\n", short(message, 2000)));
    out
}

/// Read the concierge's answer. Unknown projects and clients are dropped, never guessed.
pub fn parse_brain_decision(
    text: &str,
    projects: &[BrainProject],
    clients: &[String],
) -> Option<BrainDecision> {
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    let v: Value = serde_json::from_str(text.get(start..=end)?).ok()?;
    let s = |k: &str| {
        v.get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|x| !x.is_empty() && *x != "null")
            .map(String::from)
    };
    let agent_id = s("project").and_then(|p| {
        projects
            .iter()
            .find(|x| x.ledger.agent_id == p || x.ledger.agent_name == p)
            .map(|x| x.ledger.agent_id.clone())
    });
    let client = s("client")
        .map(|c| crate::providers::normalize_client(&c))
        .filter(|c| clients.contains(c));
    let resume = match s("session").as_deref() {
        Some("resume") => Some(true),
        Some("new") => Some(false),
        _ => None,
    };
    Some(BrainDecision {
        agent_id,
        client,
        resume,
        reason: s("reason").unwrap_or_default(),
        question: s("question"),
        new_temp_name: s("new_temp").map(|n| n.chars().take(40).collect()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(id: &str, name: &str) -> BrainProject {
        BrainProject {
            ledger: BotSessionLedger {
                agent_id: id.into(),
                agent_name: name.into(),
                description: "活动落地页".into(),
                latest_session: None,
                recent_sessions: Vec::new(),
                active_workstream_title: Some("半日游改版".into()),
                active_workstream_state: None,
                open_workstream_count: 1,
                active_rule_count: 0,
            },
            places: vec!["git.example.com/team/spark-station".into()],
            subs: vec!["Halfday".into()],
            parent: None,
            temp: false,
        }
    }

    #[test]
    fn prompt_lists_projects_and_the_message() {
        let p = brain_prompt(
            "改一下半日游首屏",
            &[project("a1", "活动承接")],
            &["claude-code".into()],
        );
        assert!(p.contains("编号 a1 ·「活动承接」"));
        assert!(p.contains("子项目：Halfday"));
        assert!(p.contains("spark-station"));
        assert!(p.contains("用户说：改一下半日游首屏"));
    }

    #[test]
    fn answer_is_read_and_unknown_values_are_dropped() {
        let ps = [project("a1", "活动承接")];
        let clients = vec!["claude-code".to_string(), "codex".to_string()];
        let d = parse_brain_decision(
            "好的\n{\"project\":\"a1\",\"client\":\"Claude\",\"session\":\"resume\",\"reason\":\"在做半日游\",\"question\":null}",
            &ps,
            &clients,
        )
        .unwrap();
        assert_eq!(d.agent_id.as_deref(), Some("a1"));
        assert_eq!(d.client.as_deref(), Some("claude-code"));
        assert_eq!(d.resume, Some(true));
        let d = parse_brain_decision(
            r#"{"project":"zzz","client":"vim","session":"auto","reason":"","question":"是哪个项目？"}"#,
            &ps,
            &clients,
        )
        .unwrap();
        assert_eq!((d.agent_id, d.client, d.resume), (None, None, None));
        assert_eq!(d.question.as_deref(), Some("是哪个项目？"));
        // By name works too.
        let d = parse_brain_decision(r#"{"project":"活动承接"}"#, &ps, &clients).unwrap();
        assert_eq!(d.agent_id.as_deref(), Some("a1"));
        assert!(parse_brain_decision("没有 JSON", &ps, &clients).is_none());
        let d = parse_brain_decision(
            r#"{"project":"a1","new_temp":"首屏白屏排查"}"#,
            &ps,
            &clients,
        )
        .unwrap();
        assert_eq!(d.new_temp_name.as_deref(), Some("首屏白屏排查"));
    }
}
