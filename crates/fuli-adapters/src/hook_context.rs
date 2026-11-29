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
    if sections.is_empty() {
        return String::new();
    }
    format!("[FULI]\n{}", sections.join("\n\n"))
}
