//! The plain-language context a host model reads at the start of a turn.
//!
//! Shared by `fuli-cli` (which prints it to the host) and `fuli-context` (which logs the
//! exact text in the run log), so both always agree on what the model was given.

use serde_json::Value;

fn non_empty_str(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn client_label(id: &str) -> &str {
    match id {
        "claude-code" => "Claude Code",
        "codex" => "Codex",
        "opencode" => "OpenCode",
        "cursor" => "Cursor",
        "kiro" => "Kiro",
        other => other,
    }
}

/// "刚刚" / "5 分钟前" / "1 小时前", from an RFC 3339 time.
fn ago(started_at: &str, now: chrono::DateTime<chrono::Utc>) -> String {
    let Ok(t) = chrono::DateTime::parse_from_rfc3339(started_at) else {
        return String::new();
    };
    let mins = (now - t.with_timezone(&chrono::Utc)).num_minutes().max(0);
    match mins {
        0 => "刚刚".into(),
        1..=59 => format!("{mins} 分钟前"),
        60..=1439 => format!("{} 小时前", mins / 60),
        _ => format!("{} 天前", mins / 1440),
    }
}

/// What the Bot's other sessions did recently, so this session can carry on from it.
fn recent_turn_lines(packet: &Value, now: chrono::DateTime<chrono::Utc>) -> Vec<String> {
    let Some(items) = packet.get("recent_turns").and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .map(|t| {
            let mut who = vec![
                ago(t["started_at"].as_str().unwrap_or(""), now),
                client_label(t["client_id"].as_str().unwrap_or("")).to_string(),
            ];
            if let Some(m) = non_empty_str(t, "model") {
                who.push(m);
            }
            who.retain(|s| !s.is_empty());
            let mut line = format!("- {}：", who.join(" · "));
            match non_empty_str(t, "prompt") {
                Some(p) => line.push_str(&format!("用户说「{p}」")),
                None => line.push_str("（没收到用户原话）"),
            }
            if let Some(r) = non_empty_str(t, "reply") {
                line.push_str(&format!("\n  它回复：{r}"));
            }
            let files: Vec<&str> = t["files"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            if !files.is_empty() {
                line.push_str(&format!("\n  改了：{}", files.join("、")));
            }
            if t["finished"] == false {
                line.push_str("\n  （这一轮还在进行中）");
            }
            line
        })
        .collect()
}

fn card_lines(packet: &Value, key: &str) -> Vec<String> {
    packet
        .get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|c| non_empty_str(c, "content"))
                .map(|c| format!("- {c}"))
                .collect()
        })
        .unwrap_or_default()
}

/// Render the plain-language context a host model should actually read this turn.
/// Empty when nothing new needs injecting (dedup already delivered it).
pub fn render_hook_context(packet: &Value) -> String {
    // A built-in command ("fuli off" ...) gets only its confirmation.
    if let Some(notice) = non_empty_str(packet, "session_notice") {
        return format!("{notice}\n用一句话把这件事告诉用户就好，不需要做别的。");
    }
    let mut sections = Vec::new();
    let rules = card_lines(packet, "hard_rules");
    if !rules.is_empty() {
        sections.push(format!("必须遵守：\n{}", rules.join("\n")));
    }
    let prefs = card_lines(packet, "preferences");
    if !prefs.is_empty() {
        sections.push(format!("用户习惯：\n{}", prefs.join("\n")));
    }
    if let Some(items) = packet.get("pending_inbox").and_then(Value::as_array) {
        let lines: Vec<String> = items
            .iter()
            .filter_map(|c| {
                let q = non_empty_str(c, "question")?;
                let from = non_empty_str(c, "from_client").unwrap_or_else(|| "其他客户端".into());
                let id = non_empty_str(c, "exchange_id").unwrap_or_default();
                Some(format!(
                    "- 来自 {from}：{q}（回复时调用 check_inbox，replyExchangeId={id}）"
                ))
            })
            .collect();
        if !lines.is_empty() {
            sections.push(format!("圆桌有人在等你回复：\n{}", lines.join("\n")));
        }
    }
    if let Some(items) = packet.get("open_workstreams").and_then(Value::as_array) {
        let lines: Vec<String> = items
            .iter()
            .filter_map(|c| non_empty_str(c, "title"))
            .map(|t| format!("- {t}"))
            .collect();
        if !lines.is_empty() {
            sections.push(format!("进行中的工作线：\n{}", lines.join("\n")));
        }
    }
    let turns = recent_turn_lines(packet, chrono::Utc::now());
    if !turns.is_empty() {
        sections.push(format!(
            "同一个项目的其他会话最近做了这些（接着做时以此为准，有冲突先问用户）：\n{}",
            turns.join("\n")
        ));
    }
    if sections.is_empty() {
        return String::new();
    }
    format!("[FULI]\n{}", sections.join("\n\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn other_sessions_turns_read_as_plain_lines() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-11-30T10:05:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let packet = json!({ "recent_turns": [
            { "client_id": "claude-code", "model": "claude-opus-5-5", "prompt": "把按钮改成蓝色",
              "reply": "改好了", "files": ["src/login.tsx"], "started_at": "2026-11-30T10:02:00Z", "finished": true },
            { "client_id": "codex", "prompt": "补测试", "started_at": "2026-11-30T10:05:00Z", "finished": false }
        ]});
        let lines = recent_turn_lines(&packet, now);
        assert_eq!(
            lines[0],
            "- 3 分钟前 · Claude Code · claude-opus-5-5：用户说「把按钮改成蓝色」\n  它回复：改好了\n  改了：src/login.tsx"
        );
        assert!(lines[1].starts_with("- 刚刚 · Codex：用户说「补测试」"));
        assert!(lines[1].ends_with("（这一轮还在进行中）"));
        assert!(render_hook_context(&packet).contains("其他会话最近做了这些"));
    }
}

#[cfg(test)]
mod ago_tests {
    #[test]
    fn older_turns_say_how_many_days_ago() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-11-30T12:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        assert_eq!(super::ago("2026-11-30T11:57:00Z", now), "3 分钟前");
        assert_eq!(super::ago("2026-11-30T09:00:00Z", now), "3 小时前");
        assert_eq!(super::ago("2026-11-27T10:00:00Z", now), "3 天前");
    }
}
