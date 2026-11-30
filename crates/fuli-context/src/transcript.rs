//! What the model was actually given in a turn, read from the host's own session file.
//!
//! Opened on demand from the run log (never on the hook path). Nothing is copied into
//! FULI's database: the host file is the source, read line by line.
//!
//! - Claude Code (`~/.claude/projects/**.jsonl`): `api-request-shape` rows hold the system
//!   prompt and every tool definition; `api-request` rows list the messages sent (by hash)
//!   and `api-request-blob` rows hold the ones that are not ordinary conversation rows
//!   (reminders, injected instructions, hook context).
//! - Codex (`~/.codex/sessions/**/rollout-*.jsonl`): `session_meta.base_instructions`,
//!   `developer` messages, `additional_tools`, and injected `user` messages
//!   (AGENTS.md, environment context).

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Section {
    pub title: String,
    pub chars: usize,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Group {
    pub title: String,
    pub sections: Vec<Section>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct TurnContext {
    /// `claude-code`, `codex` or `unknown`.
    pub source: String,
    pub path: String,
    pub model: Option<String>,
    pub groups: Vec<Group>,
    /// Plain-language note on what could not be shown.
    pub note: String,
}

fn section(title: impl Into<String>, text: impl Into<String>) -> Section {
    let text = text.into();
    Section {
        title: title.into(),
        chars: text.chars().count(),
        text,
    }
}

/// First non-empty line, cut to a short title.
fn headline(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let t: String = line.chars().take(60).collect();
    if line.chars().count() > 60 {
        format!("{t}…")
    } else {
        t
    }
}

fn content_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .filter_map(|c| c.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n\n"),
        _ => String::new(),
    }
}

fn lines(path: &Path) -> std::io::Result<impl Iterator<Item = Value>> {
    let f = File::open(path)?;
    Ok(BufReader::new(f)
        .lines()
        .map_while(Result::ok)
        .filter_map(|l| serde_json::from_str::<Value>(&l).ok()))
}

/// The model of the newest request in a session file, read from its last 512 KiB only
/// (cheap enough for every turn end, however long the session).
pub fn latest_model(path: &str) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let start = len.saturating_sub(512 * 1024);
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = Vec::new();
    f.take(512 * 1024).read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);
    text.lines().rev().find_map(|line| {
        let v: Value = serde_json::from_str(line).ok()?;
        [
            "/params/model",  // Claude Code api-request
            "/message/model", // Claude Code assistant row
            "/payload/model", // Codex turn_context
            "/payload/thread_settings/model",
        ]
        .iter()
        .find_map(|p| v.pointer(p).and_then(Value::as_str))
        .filter(|m| !m.is_empty() && !m.starts_with('<'))
        .map(String::from)
    })
}

pub fn read_turn_context(path: &str) -> std::io::Result<TurnContext> {
    let p = Path::new(path);
    let mut kind = "unknown";
    for v in lines(p)?.take(400) {
        match v.get("type").and_then(Value::as_str) {
            Some("session_meta") | Some("response_item") | Some("turn_context") => {
                kind = "codex";
                break;
            }
            Some("api-request") | Some("api-request-shape") | Some("api-request-blob") => {
                kind = "claude-code";
                break;
            }
            _ => {}
        }
    }
    let mut ctx = match kind {
        "claude-code" => read_claude(p)?,
        "codex" => read_codex(p)?,
        _ => TurnContext {
            note: "看不懂这个会话文件的格式，没法列出模型收到的内容".into(),
            ..Default::default()
        },
    };
    ctx.source = kind.to_string();
    ctx.path = path.to_string();
    Ok(ctx)
}

fn tool_section(t: &Value) -> Section {
    let name = t.get("name").and_then(Value::as_str).unwrap_or("?");
    let desc = t.get("description").and_then(Value::as_str).unwrap_or("");
    let schema = t
        .get("input_schema")
        .or_else(|| t.get("parameters"))
        .map(|s| serde_json::to_string_pretty(s).unwrap_or_default())
        .unwrap_or_default();
    let text = if schema.is_empty() {
        desc.to_string()
    } else {
        format!("{desc}\n\n参数：\n{schema}")
    };
    section(name, text)
}

fn read_claude(p: &Path) -> std::io::Result<TurnContext> {
    // Pass 1: follow each request chain (messages = previous[..keep] + tail) and remember
    // the latest main-thread request. Only hashes are kept here.
    let mut chains: HashMap<String, Vec<String>> = HashMap::new();
    let mut last: Option<(Vec<String>, String, Option<String>)> = None;
    let mut any: Option<(Vec<String>, String, Option<String>)> = None;
    for v in lines(p)? {
        if v.get("type").and_then(Value::as_str) != Some("api-request") {
            continue;
        }
        let source = v["querySource"].as_str().unwrap_or("").to_string();
        let key = format!("{source}|{}", v["thread"]);
        let keep = v["keep"].as_u64().unwrap_or(0) as usize;
        let tail = v["tail"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|h| h.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_else(Vec::new);
        let chain = chains.entry(key).or_default();
        chain.truncate(keep);
        chain.extend(tail);
        let shape = v["shapeHash"].as_str().unwrap_or("").to_string();
        let model = v["params"]["model"].as_str().map(String::from);
        let entry = (chain.clone(), shape, model);
        if source == "repl_main_thread" {
            last = Some(entry);
        } else {
            any = Some(entry);
        }
    }
    let Some((messages, shape_hash, model)) = last.or(any) else {
        return Ok(TurnContext {
            note: "这个会话文件里还没有发给模型的请求记录".into(),
            ..Default::default()
        });
    };

    // Pass 2: pick up that request's shape and the message blobs it used.
    let wanted: HashSet<&str> = messages.iter().map(String::as_str).collect();
    let mut blobs: HashMap<String, Value> = HashMap::new();
    let mut shape: Option<Value> = None;
    for v in lines(p)? {
        match v.get("type").and_then(Value::as_str) {
            Some("api-request-shape") if v["shapeHash"].as_str() == Some(&shape_hash) => {
                shape = Some(v["shape"].clone());
            }
            Some("api-request-blob") => {
                if let Some(h) = v["hash"].as_str()
                    && wanted.contains(h)
                {
                    blobs.insert(h.to_string(), v["message"].clone());
                }
            }
            _ => {}
        }
    }

    let mut groups = Vec::new();
    let mut note = String::new();
    match &shape {
        Some(sh) => {
            let system: Vec<Section> = sh["system"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|b| content_text(&Value::Array(vec![b.clone()])))
                .filter(|t| !t.trim().is_empty())
                .map(|t| section(headline(&t), t))
                .collect();
            groups.push(Group {
                title: "系统提示词".into(),
                sections: system,
            });
            let tools: Vec<Section> = sh["tools"]
                .as_array()
                .into_iter()
                .flatten()
                .map(tool_section)
                .collect();
            groups.push(Group {
                title: format!("工具（{} 个）", tools.len()),
                sections: tools,
            });
        }
        None => note = "这一轮的系统提示词和工具定义没找到（文件里可能被压缩掉了）".into(),
    }

    let mut injected = Vec::new();
    let mut seen = HashSet::new();
    let mut conversation = 0usize;
    for h in &messages {
        let Some(m) = blobs.get(h) else {
            conversation += 1;
            continue;
        };
        let role = m["role"].as_str().unwrap_or("");
        let text = content_text(&m["content"]);
        let is_injected = role == "system" || text.contains("<system-reminder>");
        if !is_injected || text.trim().is_empty() {
            conversation += 1;
            continue;
        }
        if seen.insert(text.clone()) {
            injected.push(section(
                headline(&text.replace("<system-reminder>", "")),
                text,
            ));
        }
    }
    groups.push(Group {
        title: format!("自动加进对话的内容（{} 段）", injected.len()),
        sections: injected,
    });
    groups.push(Group {
        title: format!("对话和工具往来（{conversation} 条）"),
        sections: vec![section(
            "在对话记录里",
            "这些是你们的对话和工具调用结果，原样在客户端的对话记录里，这里不重复列出。",
        )],
    });
    Ok(TurnContext {
        model,
        groups,
        note,
        ..Default::default()
    })
}

/// Codex user messages that the host adds on its own (not typed by the person).
fn codex_injected_user(text: &str) -> bool {
    let t = text.trim_start();
    t.starts_with("# AGENTS.md")
        || t.starts_with("<environment_context>")
        || t.starts_with("# Applications mentioned")
        || t.starts_with("<user_instructions>")
}

fn read_codex(p: &Path) -> std::io::Result<TurnContext> {
    let mut system = Vec::new();
    let mut injected = Vec::new();
    let mut tools: Vec<Section> = Vec::new();
    let mut seen = HashSet::new();
    let mut model = None;
    let mut conversation = 0usize;
    for v in lines(p)? {
        let pl = &v["payload"];
        match v["type"].as_str() {
            Some("session_meta") => {
                if let Some(b) = pl["base_instructions"]
                    .as_str()
                    .or_else(|| pl["base_instructions"]["text"].as_str())
                    && seen.insert(b.to_string())
                {
                    system.push(section("基础指令", b));
                }
            }
            Some("turn_context") => {
                if let Some(m) = pl["model"].as_str() {
                    model = Some(m.to_string());
                }
            }
            Some("event_msg") if pl["type"] == "thread_settings_applied" => {
                if let Some(m) = pl["thread_settings"]["model"].as_str() {
                    model = Some(m.to_string());
                }
            }
            Some("response_item") => match (pl["type"].as_str(), pl["role"].as_str()) {
                (Some("message"), Some("developer")) => {
                    // Before the person's first message it is the system prompt; after
                    // that it was added per turn (hook context, time, tool updates).
                    let text = content_text(&pl["content"]);
                    if !text.trim().is_empty() && seen.insert(text.clone()) {
                        let s = section(headline(&text), text);
                        if conversation == 0 {
                            system.push(s);
                        } else {
                            injected.push(s);
                        }
                    }
                }
                (Some("message"), Some("user")) => {
                    let text = content_text(&pl["content"]);
                    if codex_injected_user(&text) {
                        if seen.insert(text.clone()) {
                            injected.push(section(headline(&text), text));
                        }
                    } else if !text.trim().is_empty() {
                        conversation += 1;
                    }
                }
                (Some("additional_tools"), _) => {
                    for ns in pl["tools"].as_array().into_iter().flatten() {
                        let prefix = ns["name"].as_str().unwrap_or("");
                        let inner = ns["tools"].as_array();
                        let list: Vec<Value> = match inner {
                            Some(a) => a.clone(),
                            None => vec![ns.clone()],
                        };
                        for t in &list {
                            let mut s = tool_section(t);
                            if inner.is_some() && !prefix.is_empty() {
                                s.title = format!("{prefix}.{}", s.title);
                            }
                            tools.retain(|x| x.title != s.title);
                            tools.push(s);
                        }
                    }
                }
                (Some("message"), Some("assistant"))
                | (Some("function_call"), _)
                | (Some("custom_tool_call"), _) => conversation += 1,
                _ => {}
            },
            _ => {}
        }
    }
    Ok(TurnContext {
        model,
        groups: vec![
            Group {
                title: "系统提示词".into(),
                sections: system,
            },
            Group {
                title: format!("工具（{} 个）", tools.len()),
                sections: tools,
            },
            Group {
                title: format!("自动加进对话的内容（{} 段）", injected.len()),
                sections: injected,
            },
            Group {
                title: format!("对话和工具往来（{conversation} 条）"),
                sections: vec![section(
                    "在对话记录里",
                    "这些是你们的对话和工具调用结果，原样在客户端的对话记录里，这里不重复列出。",
                )],
            },
        ],
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;

    struct Tmp(std::path::PathBuf);
    impl Tmp {
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn write(lines: &[Value]) -> Tmp {
        let path =
            std::env::temp_dir().join(format!("fuli-transcript-{}.jsonl", fuli_domain::new_id()));
        let mut f = File::create(&path).unwrap();
        for l in lines {
            writeln!(f, "{l}").unwrap();
        }
        Tmp(path)
    }

    #[test]
    fn claude_turn_shows_system_prompt_tools_and_injected_context() {
        let f = write(&[
            json!({"type":"api-request-shape","shapeHash":"S1","shape":{
                "system":[{"type":"text","text":"You are Claude Code."},{"type":"text","text":"Be brief."}],
                "tools":[{"name":"Read","description":"Reads a file","input_schema":{"type":"object"}}]}}),
            json!({"type":"api-request-blob","hash":"h1","message":{"role":"user","content":[{"type":"text","text":"<system-reminder>\nCLAUDE.md rules\n</system-reminder>"}]}}),
            json!({"type":"api-request-blob","hash":"h3","message":{"role":"system","content":"Today's date is 2026-11-29."}}),
            json!({"type":"api-request","querySource":"repl_main_thread","thread":{"type":"none"},"keep":0,"tail":["h1","h2"],"shapeHash":"S1","params":{"model":"m-1"}}),
            json!({"type":"api-request","querySource":"sdk","thread":{"type":"none"},"keep":0,"tail":["x"],"shapeHash":"S9","params":{}}),
            json!({"type":"api-request","querySource":"repl_main_thread","thread":{"type":"none"},"keep":2,"tail":["h3"],"shapeHash":"S1","params":{"model":"m-1"}}),
        ]);
        let ctx = read_turn_context(f.path().to_str().unwrap()).unwrap();
        assert_eq!(ctx.source, "claude-code");
        assert_eq!(ctx.model.as_deref(), Some("m-1"));
        let g = |i: usize| &ctx.groups[i];
        assert_eq!(g(0).title, "系统提示词");
        assert_eq!(g(0).sections.len(), 2);
        assert_eq!(g(0).sections[0].text, "You are Claude Code.");
        assert_eq!(g(1).sections[0].title, "Read");
        assert!(g(1).sections[0].text.contains("\"object\""));
        // h1 (reminder) + h3 (system) are injected; h2 is an ordinary conversation row.
        assert_eq!(g(2).sections.len(), 2);
        assert!(g(2).sections[0].text.contains("CLAUDE.md rules"));
        assert_eq!(g(3).title, "对话和工具往来（1 条）");
    }

    #[test]
    fn codex_turn_shows_base_instructions_developer_messages_and_agents_md() {
        let f = write(&[
            json!({"type":"session_meta","payload":{"base_instructions":"You are Codex."}}),
            json!({"type":"response_item","payload":{"type":"message","role":"developer","content":[{"type":"input_text","text":"<permissions instructions> sandbox"}]}}),
            json!({"type":"response_item","payload":{"type":"additional_tools","role":"developer","tools":[{"type":"namespace","name":"functions","tools":[{"name":"exec","description":"Run code","parameters":{"type":"object"}}]}]}}),
            json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"# AGENTS.md instructions\n- 说人话"}]}}),
            json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"帮我修一下"}]}}),
            json!({"type":"response_item","payload":{"type":"message","role":"developer","content":[{"type":"input_text","text":"Fuli task context: 回复用中文"}]}}),
            json!({"type":"turn_context","payload":{"model":"gpt-x"}}),
        ]);
        let ctx = read_turn_context(f.path().to_str().unwrap()).unwrap();
        assert_eq!(ctx.source, "codex");
        assert_eq!(ctx.model.as_deref(), Some("gpt-x"));
        assert_eq!(ctx.groups[0].sections.len(), 2);
        assert_eq!(ctx.groups[0].sections[0].text, "You are Codex.");
        assert_eq!(ctx.groups[1].sections[0].title, "functions.exec");
        assert!(ctx.groups[2].sections[0].text.contains("说人话"));
        assert!(ctx.groups[2].sections[1].text.contains("Fuli task context"));
        assert_eq!(ctx.groups[3].title, "对话和工具往来（1 条）");
    }

    #[test]
    fn latest_model_comes_from_the_newest_row() {
        let f = write(&[
            json!({"type":"assistant","message":{"model":"claude-old"}}),
            json!({"type":"api-request","params":{"model":"claude-opus-5-5"}}),
            json!({"type":"user","message":{"content":"hi"}}),
        ]);
        assert_eq!(
            latest_model(f.path().to_str().unwrap()).as_deref(),
            Some("claude-opus-5-5")
        );
        let c = write(&[json!({"type":"turn_context","payload":{"model":"gpt-x"}})]);
        assert_eq!(
            latest_model(c.path().to_str().unwrap()).as_deref(),
            Some("gpt-x")
        );
        assert_eq!(latest_model("/no/such/file"), None);
    }

    #[test]
    fn unknown_file_says_so_in_plain_words() {
        let f = write(&[json!({"hello":"world"})]);
        let ctx = read_turn_context(f.path().to_str().unwrap()).unwrap();
        assert_eq!(ctx.source, "unknown");
        assert!(ctx.groups.is_empty() && !ctx.note.is_empty());
    }
}
