//! The call log's rows as people read them: who did it, from where, what, how long it
//! took and roughly how many tokens it cost; and a chain of calls with each call indented
//! under the one that caused it.

use std::collections::HashMap;

use fuli_ui_kit::Locale;
use serde_json::Value;

use crate::daemon::{count, list, text};

#[derive(Debug, Clone, PartialEq)]
pub struct CallRow {
    pub id: String,
    pub parent_id: String,
    pub trace_id: String,
    pub source: String,
    pub tool: String,
    pub title: String,
    pub detail: String,
    pub client: String,
    pub project_id: String,
    pub bot_id: String,
    pub ok: bool,
    pub ms: u64,
    pub tokens: u64,
    pub at: String,
}

pub fn parse_calls(answer: &Value) -> Vec<CallRow> {
    list(answer, "calls")
        .iter()
        .map(|c| CallRow {
            id: text(c, "id").to_string(),
            parent_id: text(c, "parent_id").to_string(),
            trace_id: text(c, "trace_id").to_string(),
            source: text(c, "source").to_string(),
            tool: text(c, "tool").to_string(),
            title: text(c, "title").to_string(),
            detail: text(c, "detail").to_string(),
            client: text(c, "client").to_string(),
            project_id: text(c, "project_id").to_string(),
            bot_id: text(c, "bot_id").to_string(),
            ok: c.get("ok").and_then(Value::as_bool).unwrap_or(true),
            ms: count(c, "ms"),
            tokens: count(c, "tokens"),
            at: text(c, "at").to_string(),
        })
        .filter(|c| !c.id.is_empty())
        .collect()
}

/// The sources a call can come from, in the order the filter lists them.
pub const SOURCES: [&str; 6] = ["mcp", "hook", "tidy", "wake", "ui", "cli"];

/// Where a call came from, in plain words.
pub fn source_word(source: &str, l: Locale) -> String {
    match source {
        "mcp" => l.s("calls.src_bot"),
        "hook" => l.s("calls.src_hook"),
        "tidy" => l.s("calls.src_tidy"),
        "wake" => l.s("calls.src_wake"),
        "ui" => l.s("calls.src_window"),
        "cli" => l.s("calls.src_cli"),
        other => return other.to_string(),
    }
    .to_string()
}

/// What kind of call it was, in plain words. A management call names its action after
/// the word for managing ("管理 · project.list").
pub fn tool_word(tool: &str, l: Locale) -> String {
    let word = match tool {
        "fuli_recall" => l.s("calls.tool_recall"),
        "fuli_save" => l.s("calls.tool_save"),
        "fuli_board" => l.s("calls.tool_board"),
        "fuli_send" | "fuli_message" => l.s("calls.tool_message"),
        "hook.prompt" => l.s("calls.tool_prompt"),
        "tidy.run" => l.s("calls.tool_tidy"),
        "wake" => l.s("calls.tool_wake"),
        _ => match tool.split_once(':') {
            Some(("fuli_manage", action)) => {
                return format!("{} · {action}", l.s("calls.tool_manage"));
            }
            _ if tool == "fuli_manage" => l.s("calls.tool_manage"),
            _ => return tool.to_string(),
        },
    };
    word.to_string()
}

/// The words a board call names itself by when it carries no row title of its own.
const BOARD_ACTIONS: [&str; 6] = ["open", "update", "close", "list", "get", "done"];

/// The call's heading. The service titles some calls with the bare action they ran
/// ("update", "proposal.approve"); those read better as the kind of call.
pub fn heading(row: &CallRow, l: Locale) -> String {
    let manage = row.tool.starts_with("fuli_manage");
    match row.title.as_str() {
        "" => tool_word(&row.tool, l),
        action if row.tool == "fuli_manage" => tool_word(&format!("fuli_manage:{action}"), l),
        _ if manage => tool_word(&row.tool, l),
        action if row.tool == "fuli_board" && BOARD_ACTIONS.contains(&action) => {
            tool_word(&row.tool, l)
        }
        title => title.to_string(),
    }
}

/// Who made the call and from where, without saying the same thing twice: a person's
/// call from the command line reads "命令行", not "cli · 命令行".
pub fn who_and_where(row: &CallRow, bot: Option<&str>, l: Locale) -> String {
    let place = source_word(&row.source, l);
    let who = match bot {
        Some(bot) => bot.to_string(),
        None if row.source == "mcp" && !row.client.is_empty() => row.client.clone(),
        None => return place,
    };
    format!("{who} · {place}")
}

/// "120 ms", "2.4 s", "1 min 5 s".
pub fn duration(ms: u64) -> String {
    match ms {
        0..=999 => format!("{ms} ms"),
        1000..=59_999 => format!("{:.1} s", ms as f64 / 1000.0),
        _ => format!("{} min {} s", ms / 60_000, (ms % 60_000) / 1000),
    }
}

/// Rough tokens, rounded so nobody reads them as exact, and named so the
/// number is not taken for something else: "≈ 340 token", "≈ 1.2k token".
pub fn tokens(n: u64) -> String {
    match n {
        0 => String::new(),
        1..=999 => format!("≈ {n} token"),
        _ => format!("≈ {:.1}k token", n as f64 / 1000.0),
    }
}

/// A chain in reading order, each call with how deep it sits under the first one.
/// Calls whose parent is not in the chain start at the top level.
pub fn indent_chain(calls: &[CallRow]) -> Vec<(usize, CallRow)> {
    let ids: HashMap<&str, &CallRow> = calls.iter().map(|c| (c.id.as_str(), c)).collect();
    let depth = |call: &CallRow| {
        let mut depth = 0;
        let mut parent = call.parent_id.as_str();
        // A chain is short; the bound only guards against a loop in bad data.
        while let Some(up) = ids.get(parent).filter(|_| depth < 16) {
            depth += 1;
            parent = up.parent_id.as_str();
        }
        depth
    };
    let mut ordered: Vec<CallRow> = calls.to_vec();
    ordered.sort_by(|a, b| a.at.cmp(&b.at));
    let mut out: Vec<(usize, CallRow)> = Vec::new();
    // Depth-first: each call followed by the calls it caused.
    fn place(call: &CallRow, all: &[CallRow], depth: usize, out: &mut Vec<(usize, CallRow)>) {
        if out.iter().any(|(_, c)| c.id == call.id) || depth > 16 {
            return;
        }
        out.push((depth, call.clone()));
        for child in all.iter().filter(|c| c.parent_id == call.id) {
            place(child, all, depth + 1, out);
        }
    }
    for top in ordered.iter().filter(|c| depth(c) == 0) {
        place(top, &ordered, 0, &mut out);
    }
    out
}

/// The stored body as readable text: JSON pretty-printed, anything else as it is,
/// cut when it is very long so the drawer stays quick.
pub fn readable_body(raw: &str) -> String {
    const MAX: usize = 6000;
    let pretty = serde_json::from_str::<Value>(raw)
        .ok()
        .and_then(|v| serde_json::to_string_pretty(&v).ok())
        .unwrap_or_else(|| raw.to_string());
    match pretty.chars().count() > MAX {
        true => format!("{}\n…", pretty.chars().take(MAX).collect::<String>()),
        false => pretty,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn call(id: &str, parent: &str, at: &str) -> Value {
        json!({"id": id, "parent_id": parent, "trace_id": "t", "source": "mcp",
               "tool": "fuli_recall", "title": id, "ok": true, "ms": 5, "tokens": 10, "at": at})
    }

    #[test]
    fn a_chain_reads_top_down_with_each_call_under_its_cause() {
        let calls = parse_calls(&json!({"calls": [
            call("c", "b", "2026-12-05T10:00:03Z"),
            call("a", "", "2026-12-05T10:00:01Z"),
            call("b", "a", "2026-12-05T10:00:02Z"),
            call("d", "a", "2026-12-05T10:00:04Z"),
            call("orphan", "gone", "2026-12-05T10:00:05Z"),
        ]}));
        let chain = indent_chain(&calls);
        let shown: Vec<(usize, &str)> = chain.iter().map(|(d, c)| (*d, c.id.as_str())).collect();
        assert_eq!(
            shown,
            [(0, "a"), (1, "b"), (2, "c"), (1, "d"), (0, "orphan")]
        );
    }

    #[test]
    fn sources_tools_durations_and_tokens_read_plainly() {
        let zh = Locale::ZhCn;
        assert_eq!(source_word("hook", zh), "带上记忆");
        assert_eq!(source_word("mcp", Locale::EnUs), "A bot");
        assert_eq!(tool_word("fuli_recall", zh), "查记忆");
        assert_eq!(
            tool_word("fuli_manage:project.list", zh),
            "管理 · project.list"
        );
        assert_eq!(tool_word("something_new", zh), "something_new");
        for source in SOURCES {
            for l in Locale::ALL {
                assert_ne!(source_word(source, l), source);
            }
        }
        assert_eq!(duration(120), "120 ms");
        assert_eq!(duration(2400), "2.4 s");
        assert_eq!(duration(65_000), "1 min 5 s");
        assert_eq!(tokens(0), "");
        assert_eq!(tokens(340), "≈ 340 token");
        assert_eq!(tokens(1234), "≈ 1.2k token");
        assert!(readable_body(r#"{"a":1}"#).contains("\"a\": 1"));
        assert_eq!(readable_body("plain"), "plain");
        assert!(readable_body(&"x".repeat(7000)).ends_with('…'));
    }

    #[test]
    fn bare_action_titles_and_repeated_sources_are_not_shown() {
        let zh = Locale::ZhCn;
        let row = |source: &str, tool: &str, title: &str, client: &str| CallRow {
            source: source.into(),
            tool: tool.into(),
            title: title.into(),
            client: client.into(),
            ..parse_calls(&json!({"calls": [call("x", "", "2026-12-05T10:00:00Z")]}))[0].clone()
        };
        let approve = row("cli", "fuli_manage", "proposal.approve", "cli");
        assert_eq!(heading(&approve, zh), "管理 · proposal.approve");
        assert_eq!(who_and_where(&approve, None, zh), "命令行");
        let update = row("mcp", "fuli_board", "update", "codex");
        assert_eq!(heading(&update, zh), tool_word("fuli_board", zh));
        assert_eq!(
            who_and_where(&update, Some("Ada"), zh),
            format!("Ada · {}", source_word("mcp", zh))
        );
        assert_eq!(
            who_and_where(&update, None, zh),
            format!("codex · {}", source_word("mcp", zh))
        );
        let named = row("mcp", "fuli_board", "Login screen", "codex");
        assert_eq!(heading(&named, zh), "Login screen");
    }
}
