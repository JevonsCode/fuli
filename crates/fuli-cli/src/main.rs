#![recursion_limit = "256"]

use std::fs;
use std::io::{self, BufRead, Write};
use std::path::Path;
use std::time::Instant;

use fuli_adapters::{
    ClientKind, inspect_all_clients, remove_setup, resolve_fuli_cli_path, run_setup,
};
use fuli_ipc::{IpcRequest, IpcResponse, UiLifecycleState, resolve_ipc_name, send_request};
use serde_json::{Value, json};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args[0] == "--help" || args[0] == "-h" {
        print_help();
        return;
    }

    let ipc_name = extract_flag(&args, "--ipc-name");
    let endpoint = resolve_ipc_name(ipc_name.as_deref());

    let code = match args[0].as_str() {
        "status" => cmd_status(&endpoint, has_flag(&args, "--json")),
        "doctor" => cmd_doctor(&endpoint),
        "open" => cmd_open(&endpoint),
        "stop" => cmd_stop(&endpoint),
        "hook" => cmd_hook(&endpoint, &args[1..]),
        "mcp" => cmd_mcp(&endpoint, &args[1..]),
        "report" => cmd_report(&endpoint, &args[1..]),
        "dreaming" => cmd_dreaming(&endpoint),
        "export" => cmd_export(&endpoint, &args[1..]),
        "import" => cmd_import(&endpoint, &args[1..]),
        "setup" => cmd_setup(&endpoint, &args[1..]),
        "ask" | "concierge" => cmd_ask(&endpoint, &args[1..]),
        "sync-sessions" => cmd_sync_sessions(&endpoint, &args[1..]),
        "log" | "logs" => cmd_log(&endpoint, &args[1..]),
        other => {
            eprintln!("Unknown command: {other}");
            print_help();
            2
        }
    };

    if code != 0 {
        std::process::exit(code);
    }
}

fn print_help() {
    println!(
        "fuli v{} — ultra-light CLI, Hook & MCP relay (zero SQLite / zero GPU)\n\n\
         USAGE:\n  \
           fuli status [--json] [--ipc-name NAME]\n  \
           fuli doctor [--ipc-name NAME]\n  \
           fuli open [--ipc-name NAME]\n  \
           fuli stop [--ipc-name NAME]\n  \
           fuli hook --client <name> [--event prompt|pre_compact|stop] [--cwd <path>] [--session <id>] [--prompt <text>]\n  \
           fuli mcp [--client <name>] [--session <id>] [--ipc-name NAME]\n  \
           fuli report [--days 7] [--json]\n  \
           fuli dreaming\n  \
           fuli export [--out <file.json>]\n  \
           fuli import --file <file.json> [--from-v1 [--into-bot <name>]] [--dry-run]\n  \
           fuli log [--list] [--session ID] [--json] [--facets]
           [-q TEXT] [--client C] [--tool T] [--tag hit|miss|error|...] [--source hook|mcp]
           [--project-id ID] [--since 30m|2h|7d] [--errors] [--limit N]
  fuli setup --status | --client claude-code|codex|cursor|opencode [--apply | --remove] [--config <path>]\n  \
           fuli ask <prompt> [--bot <id|name>] [--client <claude-code|codex|opencode|cursor>] [--preview] [--write] [--json]\n  \
           fuli sync-sessions [--limit 40]",
        env!("CARGO_PKG_VERSION")
    );
}

fn extract_flag(args: &[String], flag: &str) -> Option<String> {
    args.windows(2)
        .find(|pair| pair[0] == flag)
        .map(|pair| pair[1].clone())
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

fn cmd_doctor(endpoint: &str) -> i32 {
    println!(
        "FULI NEXT 健康体检（fuli doctor v{}）\n",
        env!("CARGO_PKG_VERSION")
    );

    let t0 = Instant::now();
    match send_request(endpoint, &IpcRequest::Ping) {
        Ok(IpcResponse::Pong {
            pid,
            memory,
            ui_pid,
            ui_state,
            uptime_secs,
            db_path,
            ..
        }) => {
            let rtt = t0.elapsed().as_secs_f64() * 1000.0;
            let mem_ok = if memory.within_resident_budget() {
                "OK (< 25 MiB)"
            } else {
                "WARN (>= 25 MiB)"
            };
            println!(
                "  [OK] 后台服务 fuli-context 运行中 (PID {pid}, 运行 {uptime_secs}s, IPC {rtt:.2} ms)"
            );
            println!(
                "  [OK] 常驻内存：{:.2} MiB 工作集 / {:.2} MiB 私有 -> {mem_ok}",
                memory.working_set_mib(),
                memory.private_mib()
            );
            println!("  [OK] 单一数据库：{db_path}");
            let ui_desc = match (ui_pid, ui_state) {
                (Some(p), UiLifecycleState::Running) => format!("运行中 (PID {p})"),
                (Some(p), UiLifecycleState::GraceClosing) => format!("关窗宽限中 (PID {p})"),
                _ => "未启动 (0 MiB)".to_string(),
            };
            println!("  [OK] 桌面窗口 fuli-ui：{ui_desc}");
        }
        Ok(_) => println!("  [WARN] 收到意外的后台响应"),
        Err(err) => println!("  [OFF] 后台服务 fuli-context 尚未启动 ({err})"),
    }

    println!("\n  本机 AI 客户端接入与 CLI 状态：");
    for st in inspect_all_clients() {
        let mark = format!("[{}]", st.connection_label());
        let cli_tag = if st.cli_available {
            "CLI 就绪"
        } else {
            "仅收件箱"
        };
        let legacy = if st.legacy_fuli_present {
            "（旧版 FULI 也在，不会动它）"
        } else {
            ""
        };
        println!(
            "    {mark} {:<12} ({cli_tag}) -> {}{legacy}",
            st.display_name, st.config_path
        );
    }
    0
}

fn cmd_ask(endpoint: &str, args: &[String]) -> i32 {
    let preview_only = has_flag(args, "--preview");
    let allow_write = has_flag(args, "--write");
    let as_json = has_flag(args, "--json");
    let bot = extract_flag(args, "--bot");
    let client = extract_flag(args, "--client");
    let session = extract_flag(args, "--session");

    let mut prompt_parts: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--bot" | "--client" | "--session" | "--ipc-name" => {
                i += 2;
            }
            "--preview" | "--write" | "--json" => {
                i += 1;
            }
            other => {
                prompt_parts.push(other);
                i += 1;
            }
        }
    }
    let prompt = prompt_parts.join(" ").trim().to_string();
    if prompt.is_empty() {
        eprintln!(
            "Usage: fuli ask \"<prompt>\" [--bot <id|name>] [--client <name>] [--preview] [--write] [--json]"
        );
        return 2;
    }

    let mut payload = json!({
        "prompt": prompt,
        "allow_write": allow_write,
    });
    if let Some(b) = bot {
        payload["override_agent_id"] = json!(b);
    }
    if let Some(c) = client {
        payload["override_client"] = json!(c);
    }
    if let Some(s) = session {
        payload["override_session_id"] = json!(s);
    }

    let tool = if preview_only {
        "concierge_preview"
    } else {
        "concierge_dispatch"
    };
    match send_request(
        endpoint,
        &IpcRequest::ToolCall {
            tool: tool.into(),
            client: Some("cli".into()),
            session_id: None,
            arguments: payload,
        },
    ) {
        Ok(IpcResponse::Json { data, .. }) => {
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&data).unwrap_or_else(|_| data.to_string())
                );
            } else if preview_only {
                println!(
                    "FULI 大管家路由预览：\n  项目 (FULI Bot): {} ({}% 把握)\n  原因: {}\n  客户端 / 会话: {} ({})\n  工作目录: {}\n  策略: {} · {}",
                    data["selected_agent_name"].as_str().unwrap_or("—"),
                    data["confidence"].as_u64().unwrap_or(0),
                    data["reason"].as_str().unwrap_or("—"),
                    data["target_client"].as_str().unwrap_or("—"),
                    data["target_session_id"].as_str().unwrap_or("*"),
                    data["working_dir"].as_str().unwrap_or("未绑定目录"),
                    data["mode"].as_str().unwrap_or("—"),
                    if data["allow_write"].as_bool().unwrap_or(false) {
                        "允许改代码"
                    } else {
                        "只读安全"
                    },
                );
                if let Some(brief) = data["handoff_brief_preview"].as_str() {
                    println!("\n跨端接力简报预览：\n{brief}");
                }
            } else if data["needs_choice"].as_bool().unwrap_or(false) {
                let names: Vec<&str> = data["preview"]["candidate_bots"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|c| c["agent_name"].as_str())
                    .collect();
                println!(
                    "看不出是交给哪个项目，没有开工。用 --bot 指定一个：{}",
                    names.join(" / ")
                );
            } else {
                let task = &data["task"];
                println!(
                    "FULI 大管家 · [{} -> {} ({})]\n  状态: {}",
                    task["agent_name"].as_str().unwrap_or("—"),
                    task["target_client"].as_str().unwrap_or("—"),
                    task["target_session_id"].as_str().unwrap_or("*"),
                    task["step_label"].as_str().unwrap_or("—"),
                );
                if let Some(ans) = task["result_preview"].as_str() {
                    println!("\n{ans}");
                } else if data["async"].as_bool().unwrap_or(false) {
                    println!("  (后台执行中，打开 `fuli open` 可在大管家右侧实时查看进度)");
                }
            }
            0
        }
        Ok(IpcResponse::Error { code, message }) => {
            eprintln!("Concierge error ({code}): {message}");
            1
        }
        Ok(other) => {
            eprintln!("Unexpected response: {other:?}");
            1
        }
        Err(err) => {
            eprintln!("Cannot reach fuli-context: {err}");
            1
        }
    }
}

fn cmd_sync_sessions(endpoint: &str, args: &[String]) -> i32 {
    let limit: u64 = extract_flag(args, "--limit")
        .and_then(|s| s.parse().ok())
        .unwrap_or(40);
    match send_request(
        endpoint,
        &IpcRequest::ToolCall {
            tool: "sync_local_sessions".into(),
            client: Some("cli".into()),
            session_id: None,
            arguments: json!({ "limit": limit }),
        },
    ) {
        Ok(IpcResponse::Json { data, .. }) => {
            println!(
                "已扫描本机 {} 条客户端历史会话：新导入 {} 条，自动关联到 FULI Bot {} 条。",
                data["scanned"].as_u64().unwrap_or(0),
                data["imported"].as_u64().unwrap_or(0),
                data["matched_bots"].as_u64().unwrap_or(0),
            );
            0
        }
        Ok(IpcResponse::Error { code, message }) => {
            eprintln!("Sync error ({code}): {message}");
            1
        }
        Ok(other) => {
            eprintln!("Unexpected response: {other:?}");
            1
        }
        Err(err) => {
            eprintln!("Cannot reach fuli-context: {err}");
            1
        }
    }
}

fn cmd_status(endpoint: &str, as_json: bool) -> i32 {
    let t0 = Instant::now();
    match send_request(endpoint, &IpcRequest::Ping) {
        Ok(IpcResponse::Pong {
            version,
            pid,
            memory,
            ui_pid,
            ui_state,
            uptime_secs,
            db_path,
        }) => {
            let rtt_ms = t0.elapsed().as_secs_f64() * 1000.0;
            if as_json {
                println!(
                    "{}",
                    json!({
                        "status": "running",
                        "version": version,
                        "pid": pid,
                        "working_set_mib": round2(memory.working_set_mib()),
                        "private_mib": round2(memory.private_mib()),
                        "ui_pid": ui_pid,
                        "ui_state": ui_state,
                        "uptime_secs": uptime_secs,
                        "db_path": db_path,
                        "ipc_rtt_ms": round2(rtt_ms),
                    })
                );
            } else {
                let ui_desc = match (ui_pid, ui_state) {
                    (Some(upid), UiLifecycleState::Running) => format!("open (pid {upid})"),
                    (Some(upid), UiLifecycleState::GraceClosing) => {
                        format!("closing grace (pid {upid})")
                    }
                    _ => "stopped (0 MiB)".to_string(),
                };
                println!(
                    "fuli-context v{version} (pid {pid}) · running\n  \
                     memory:  {:.2} MiB working set / {:.2} MiB private\n  \
                     ui:      {ui_desc}\n  \
                     db:      {db_path}\n  \
                     uptime:  {uptime_secs}s (IPC {:.2} ms)",
                    memory.working_set_mib(),
                    memory.private_mib(),
                    rtt_ms
                );
            }
            0
        }
        Ok(other) => {
            eprintln!("Unexpected response from fuli-context: {other:?}");
            1
        }
        Err(err) => {
            if as_json {
                println!(
                    "{}",
                    json!({ "status": "stopped", "error": err.to_string() })
                );
            } else {
                eprintln!("fuli-context is not running ({err})");
            }
            1
        }
    }
}

fn cmd_open(endpoint: &str) -> i32 {
    match send_request(endpoint, &IpcRequest::OpenUi) {
        Ok(IpcResponse::UiOpened {
            pid,
            already_running,
        }) => {
            if already_running {
                println!("fuli-ui already running (pid {pid})");
            } else {
                println!("fuli-ui launched (pid {pid})");
            }
            0
        }
        Ok(IpcResponse::Error { code, message }) => {
            eprintln!("Failed to open UI ({code}): {message}");
            1
        }
        Ok(other) => {
            eprintln!("Unexpected response: {other:?}");
            1
        }
        Err(err) => {
            eprintln!("Cannot reach fuli-context: {err}");
            1
        }
    }
}

fn cmd_stop(endpoint: &str) -> i32 {
    match send_request(endpoint, &IpcRequest::Shutdown) {
        Ok(IpcResponse::Ack) => {
            println!("fuli-context stopped");
            0
        }
        Ok(other) => {
            eprintln!("Unexpected response: {other:?}");
            1
        }
        Err(err) => {
            eprintln!("Cannot reach fuli-context: {err}");
            1
        }
    }
}

/// Hook payload a host (Claude Code / Codex) writes to the hook's stdin.
#[derive(Debug, Default, PartialEq)]
struct HostHookInput {
    session_id: Option<String>,
    cwd: Option<String>,
    prompt: Option<String>,
    event: Option<String>,
    last_reply: Option<String>,
    transcript_path: Option<String>,
    model: Option<String>,
    /// The payload came from Cursor (it also runs Claude Code's hooks).
    from_cursor: bool,
}

fn non_empty_str(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Parse the host hook JSON. Returns `None` when stdin is not a host payload.
fn parse_host_hook_input(raw: &str) -> Option<HostHookInput> {
    let v: Value = serde_json::from_str(raw.trim()).ok()?;
    if !v.is_object() {
        return None;
    }
    let from_cursor = v.get("cursor_version").is_some() || v.get("conversation_id").is_some();
    let event = non_empty_str(&v, "hook_event_name").map(|name| match name.as_str() {
        "UserPromptSubmit" | "beforeSubmitPrompt" => "prompt".to_string(),
        "PreCompact" | "preCompact" => "pre_compact".to_string(),
        // Cursor's end-of-turn with the reply is afterAgentResponse; its `stop` has none.
        "Stop" | "SubagentStop" | "afterAgentResponse" => "stop".to_string(),
        other => other.to_string(),
    });
    // Cursor gives workspace roots instead of a cwd.
    let cwd = non_empty_str(&v, "cwd").or_else(|| {
        v.get("workspace_roots")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(Value::as_str)
            .map(str::to_string)
    });
    Some(HostHookInput {
        session_id: non_empty_str(&v, "session_id")
            .or_else(|| non_empty_str(&v, "conversation_id")),
        cwd,
        prompt: non_empty_str(&v, "prompt"),
        event,
        from_cursor,
        last_reply: non_empty_str(&v, "last_assistant_message")
            .or_else(|| from_cursor.then(|| non_empty_str(&v, "text")).flatten()),
        // Cursor's own transcript file is a plain summary; what the model saw is in its
        // local database, keyed by the conversation.
        transcript_path: if from_cursor {
            non_empty_str(&v, "conversation_id")
                .or_else(|| non_empty_str(&v, "session_id"))
                .map(|id| format!("cursor:{id}"))
        } else {
            non_empty_str(&v, "transcript_path")
        },
        // A plain string, or `{ "id": ..., "display_name": ... }`.
        model: non_empty_str(&v, "model").or_else(|| {
            v.get("model")
                .and_then(|m| non_empty_str(m, "id").or_else(|| non_empty_str(m, "display_name")))
        }),
    })
}

fn read_host_hook_stdin() -> Option<HostHookInput> {
    use std::io::{IsTerminal, Read};
    let stdin = io::stdin();
    if stdin.is_terminal() {
        return None;
    }
    let mut raw = String::new();
    stdin
        .lock()
        .take(1024 * 1024)
        .read_to_string(&mut raw)
        .ok()?;
    parse_host_hook_input(&raw)
}

/// Host-native hook stdout. Claude Code / Codex drop JSON stdout that does not
/// follow their hook schema, so the context must go in `additionalContext`.
fn host_hook_output(client: &str, event: &str, packet: &Value) -> Option<Value> {
    if event != "prompt" {
        return None;
    }
    let context = fuli_adapters::hook_context::render_hook_context(packet);
    if context.is_empty() {
        return None;
    }
    if client == "cursor" {
        return Some(json!({ "additional_context": context }));
    }
    Some(json!({
        "hookSpecificOutput": {
            "hookEventName": "UserPromptSubmit",
            "additionalContext": context,
        }
    }))
}

fn cmd_hook(endpoint: &str, args: &[String]) -> i32 {
    let host = read_host_hook_stdin();
    let from_host = host.is_some();
    let host = host.unwrap_or_default();
    let mut client = extract_flag(args, "--client").unwrap_or_else(|| "unknown".into());
    // Cursor also runs Claude Code's hooks. That is a Cursor turn: when Cursor has FULI's
    // own hooks they handle it (stay quiet here), otherwise record it as Cursor.
    if host.from_cursor && client != "cursor" {
        if fuli_adapters::cursor_has_fuli_hooks() {
            return 0;
        }
        client = "cursor".into();
    }
    let event = extract_flag(args, "--event").or(host.event);
    let cwd = extract_flag(args, "--cwd").or(host.cwd).unwrap_or_else(|| {
        std::env::current_dir()
            .map(|p| p.display().to_string())
            .unwrap_or_default()
    });
    let session_id = extract_flag(args, "--session").or(host.session_id);
    let user_prompt = extract_flag(args, "--prompt").or(host.prompt);
    let event_name = event.clone().unwrap_or_else(|| "prompt".into());

    let hook_client = client.clone();
    let t0 = Instant::now();
    match send_request(
        endpoint,
        &IpcRequest::HookPrompt {
            client,
            cwd,
            session_id,
            event,
            user_prompt,
            last_reply: host.last_reply,
            transcript_path: host.transcript_path,
            model: host.model,
        },
    ) {
        Ok(IpcResponse::HookReply {
            elapsed_us,
            summary,
            packet,
        }) => {
            let total_ms = t0.elapsed().as_secs_f64() * 1000.0;
            if from_host {
                // Host mode: stdout is read by the AI client, keep it schema-clean.
                if let Some(out) = packet
                    .as_ref()
                    .and_then(|p| host_hook_output(&hook_client, &event_name, p))
                {
                    println!("{out}");
                }
                return 0;
            }
            println!(
                "{}",
                json!({
                    "ok": true,
                    "summary": summary,
                    "packet": packet,
                    "daemon_us": elapsed_us,
                    "total_ms": round2(total_ms),
                })
            );
            0
        }
        // A hook must never block the user's prompt: in host mode report on stderr, exit 0.
        Ok(IpcResponse::Error { code, message }) => {
            eprintln!("Hook error ({code}): {message}");
            i32::from(!from_host)
        }
        Ok(other) => {
            eprintln!("Unexpected hook response: {other:?}");
            i32::from(!from_host)
        }
        Err(err) => {
            eprintln!("Hook could not reach fuli-context: {err}");
            i32::from(!from_host)
        }
    }
}

fn cmd_report(endpoint: &str, args: &[String]) -> i32 {
    let days: u64 = extract_flag(args, "--days")
        .and_then(|s| s.parse().ok())
        .unwrap_or(7);
    let as_json = has_flag(args, "--json");
    match send_request(
        endpoint,
        &IpcRequest::ToolCall {
            tool: "query_portfolio_summary".into(),
            client: Some("cli".into()),
            session_id: None,
            arguments: json!({ "sinceDays": days }),
        },
    ) {
        Ok(IpcResponse::Json { data, .. }) => {
            if as_json {
                println!("{data}");
            } else {
                println!(
                    "FULI 近 {days} 天复利汇总\n  \
                     活跃项目 (FULI Bot): {}\n  \
                     进行中 / 已完成工作线: {} / {}\n  \
                     复利生效次数: {}\n  \
                     新增确认知识: {}\n  \
                     待拍板建议: {}",
                    data["total_agents"],
                    data["active_workstreams"],
                    data["completed_workstreams"],
                    data["compounding_events_count"],
                    data["new_confirmed_knowledge"],
                    data["pending_proposals_count"],
                );
            }
            0
        }
        Ok(IpcResponse::Error { code, message }) => {
            eprintln!("Report error ({code}): {message}");
            1
        }
        Ok(other) => {
            eprintln!("Unexpected response: {other:?}");
            1
        }
        Err(err) => {
            eprintln!("Cannot reach fuli-context: {err}");
            1
        }
    }
}

fn cmd_dreaming(endpoint: &str) -> i32 {
    match send_request(
        endpoint,
        &IpcRequest::ToolCall {
            tool: "run_dreaming".into(),
            client: Some("cli".into()),
            session_id: None,
            arguments: json!({}),
        },
    ) {
        Ok(IpcResponse::Json { data, .. }) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&data).unwrap_or_else(|_| data.to_string())
            );
            0
        }
        Ok(IpcResponse::Error { code, message }) => {
            eprintln!("Dreaming error ({code}): {message}");
            1
        }
        Ok(other) => {
            eprintln!("Unexpected response: {other:?}");
            1
        }
        Err(err) => {
            eprintln!("Cannot reach fuli-context: {err}");
            1
        }
    }
}

fn cmd_export(endpoint: &str, args: &[String]) -> i32 {
    let out_file = extract_flag(args, "--out");
    match send_request(
        endpoint,
        &IpcRequest::ToolCall {
            tool: "export_portable".into(),
            client: Some("cli".into()),
            session_id: None,
            arguments: json!({}),
        },
    ) {
        Ok(IpcResponse::Json { data, .. }) => {
            let pretty = serde_json::to_string_pretty(&data).unwrap_or_else(|_| data.to_string());
            if let Some(path) = out_file {
                if let Err(err) = fs::write(&path, pretty) {
                    eprintln!("Failed to write {path}: {err}");
                    return 1;
                }
                println!("Exported portable FULI bundle to {path}");
            } else {
                println!("{pretty}");
            }
            0
        }
        Ok(IpcResponse::Error { code, message }) => {
            eprintln!("Export error ({code}): {message}");
            1
        }
        Ok(other) => {
            eprintln!("Unexpected response: {other:?}");
            1
        }
        Err(err) => {
            eprintln!("Cannot reach fuli-context: {err}");
            1
        }
    }
}

fn cmd_import(endpoint: &str, args: &[String]) -> i32 {
    let Some(path) = extract_flag(args, "--file") else {
        eprintln!("Missing required --file <path>");
        return 2;
    };
    let raw = match fs::read_to_string(&path) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("Cannot read {path}: {err}");
            return 1;
        }
    };
    let from_v1 = has_flag(args, "--from-v1");
    let dry_run = has_flag(args, "--dry-run");
    let req = if from_v1 {
        IpcRequest::ToolCall {
            tool: "import_v1_json".into(),
            client: Some("cli".into()),
            session_id: None,
            arguments: json!({
                "rawJson": raw,
                "dryRun": dry_run,
                "intoBot": extract_flag(args, "--into-bot"),
            }),
        }
    } else {
        let bundle: Value = match serde_json::from_str(&raw) {
            Ok(v) => v,
            Err(err) => {
                eprintln!("Invalid JSON in {path}: {err}");
                return 1;
            }
        };
        IpcRequest::ToolCall {
            tool: "import_portable".into(),
            client: Some("cli".into()),
            session_id: None,
            arguments: json!({ "bundle": bundle, "dryRun": dry_run }),
        }
    };

    match send_request(endpoint, &req) {
        Ok(IpcResponse::Json { data, .. }) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&data).unwrap_or_else(|_| data.to_string())
            );
            0
        }
        Ok(IpcResponse::Error { code, message }) => {
            eprintln!("Import error ({code}): {message}");
            1
        }
        Ok(other) => {
            eprintln!("Unexpected response: {other:?}");
            1
        }
        Err(err) => {
            eprintln!("Cannot reach fuli-context: {err}");
            1
        }
    }
}

fn cmd_setup(endpoint: &str, args: &[String]) -> i32 {
    if has_flag(args, "--status") {
        for st in inspect_all_clients() {
            let state = if st.fuli_configured {
                "configured"
            } else if st.config_dir_exists {
                "not_configured"
            } else {
                "not_installed"
            };
            let legacy = if st.legacy_fuli_present {
                "  (v1 fuli present, untouched)"
            } else {
                ""
            };
            println!(
                "{:<12} {:<15} {}{legacy}",
                st.display_name, state, st.config_path
            );
        }
        return 0;
    }

    let raw_client = extract_flag(args, "--client").unwrap_or_else(|| "claude-code".into());
    let Some(client) = ClientKind::parse(&raw_client) else {
        eprintln!(
            "Unsupported client '{raw_client}'. Supported: claude-code, codex, cursor, opencode"
        );
        return 2;
    };
    let apply = has_flag(args, "--apply");
    let remove = has_flag(args, "--remove");
    let cfg_override = extract_flag(args, "--config");
    let explicit_bin = extract_flag(args, "--bin");
    let fuli_bin = resolve_fuli_cli_path(explicit_bin.as_deref());

    // `--selected`: FULI takes part only in projects/conversations switched on. Set before
    // the hooks are written, so no conversation is joined in between.
    if apply && !remove && has_flag(args, "--selected") {
        if let Err(err) = ui_action(
            endpoint,
            "set_hook_scope",
            json!({ "client": client.canonical_name(), "scope": "selected" }),
        ) {
            eprintln!("Setup stopped: FULI must be running to limit it to chosen projects ({err})");
            return 1;
        }
        println!(
            "{}: FULI only joins the projects and conversations you switch on",
            client.canonical_name()
        );
    }

    let res = if remove {
        remove_setup(client, cfg_override.as_deref().map(Path::new), apply)
    } else {
        run_setup(
            client,
            cfg_override.as_deref().map(Path::new),
            &fuli_bin,
            apply,
        )
    };

    match res {
        Ok(plan) => {
            if plan.already_in_desired_state {
                println!(
                    "No change needed for {} in {}",
                    plan.client.canonical_name(),
                    plan.target_path.display()
                );
            } else if plan.applied {
                println!(
                    "{} FULI for {} -> {}",
                    if remove { "Removed" } else { "Configured" },
                    plan.client.canonical_name(),
                    plan.target_path.display()
                );
                if let Some(bak) = plan.backup_path {
                    println!("Backup saved to {}", bak.display());
                }
                if let Some(h) = &plan.hooks_file {
                    println!(
                        "{} {}",
                        if remove {
                            "Removed hooks from"
                        } else {
                            "Hooks ->"
                        },
                        h.path.display()
                    );
                    if let Some(bak) = &h.backup_path {
                        println!("Backup saved to {}", bak.display());
                    }
                    if !h.note.is_empty() {
                        println!("{}", h.note);
                    }
                }
            } else {
                println!(
                    "[DRY-RUN] {} preview for {} -> {} (re-run with --apply to write, backup created automatically):\n\n{}",
                    if remove { "Removal" } else { "Setup" },
                    plan.client.canonical_name(),
                    plan.target_path.display(),
                    plan.updated_content
                );
                for cmd in &plan.commands {
                    println!("[DRY-RUN] will also run: {}", cmd.join(" "));
                }
                if let Some(h) = &plan.hooks_file {
                    println!(
                        "[DRY-RUN] will also {} {}",
                        if remove { "update" } else { "write" },
                        h.path.display()
                    );
                }
            }
            0
        }
        Err(err) => {
            eprintln!("Setup failed: {err}");
            1
        }
    }
}

/// Tools that only read. Hosts use MCP annotations to decide what needs approval
/// (Codex `default_tools_approval_mode = "auto"` rejects un-annotated tools when
/// approvals are off). Writes stay local, additive and versioned, never destructive.
const READ_ONLY_TOOLS: &[&str] = &[
    "list_idle_temp_bots",
    "resolve_context",
    "list_workstreams",
    "search_knowledge",
    "get_knowledge_item",
    "query_portfolio_summary",
    "list_templates",
    "get_settings",
    "run_doctor",
    "explain_last_error",
    "check_outbox",
    "list_agents",
];

/// Writes that end in the same state however often they run.
const IDEMPOTENT_TOOLS: &[&str] = &["apply_template", "update_setting", "create_agent"];

fn annotated_tool_definitions() -> Value {
    let mut tools = mcp_tool_definitions();
    if let Some(list) = tools.as_array_mut() {
        for t in list {
            let read_only = t["name"]
                .as_str()
                .is_some_and(|n| READ_ONLY_TOOLS.contains(&n));
            let idempotent = read_only
                || t["name"]
                    .as_str()
                    .is_some_and(|n| IDEMPOTENT_TOOLS.contains(&n));
            t["annotations"] = json!({
                "readOnlyHint": read_only,
                "destructiveHint": false,
                "idempotentHint": idempotent,
                "openWorldHint": false,
            });
        }
    }
    tools
}

fn mcp_tool_definitions() -> Value {
    json!([
        {
            "name": "resolve_context",
            "description": "Identify the active FULI Bot for cwd, deliver incremental hard rules, preferences, and unread Roundtable inbox questions (zero duplicate injection within session epoch), and list open workstream titles.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "cwd": { "type": "string" },
                    "agentId": { "type": "string" },
                    "sessionId": { "type": "string" },
                    "workKind": { "type": "string" },
                    "userPrompt": { "type": "string" },
                    "forceFull": { "type": "boolean" }
                },
                "required": ["cwd"]
            }
        },
        {
            "name": "list_workstreams",
            "description": "List active, paused, or all workstreams and their latest checkpoint summaries for the active FULI Agent.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "agentId": { "type": "string" },
                    "cwd": { "type": "string" },
                    "status": { "type": "string", "enum": ["open", "all"] },
                    "limit": { "type": "integer" }
                }
            }
        },
        {
            "name": "resume_workstream",
            "description": "Load the structured latest checkpoint (goal, current_state, decisions, next_steps) for an open workstream without raw chat replay.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workstreamId": { "type": "string" },
                    "sessionId": { "type": "string" }
                },
                "required": ["workstreamId"]
            }
        },
        {
            "name": "checkpoint_workstream",
            "description": "Save a structured progress checkpoint and automatically record compounding events for reused rules or knowledge items.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "agentId": { "type": "string" },
                    "cwd": { "type": "string" },
                    "workstreamId": { "type": "string" },
                    "title": { "type": "string" },
                    "status": { "type": "string", "enum": ["active", "paused", "done"] },
                    "goal": { "type": "string" },
                    "currentState": { "type": "string" },
                    "decisions": { "type": "array" },
                    "nextSteps": { "type": "array", "items": { "type": "string" } },
                    "reusedRefs": { "type": "array" }
                },
                "required": ["goal"]
            }
        },
        {
            "name": "search_knowledge",
            "description": "Bilingual (CN/EN) authorized hybrid search across 1-6 focused queries, spanning the agent's primary KB and 1-2 hop human-confirmed linked KBs with strict byte budget and zero unauthorized leaks.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "queries": { "type": "array", "items": { "type": "string" }, "maxItems": 6 },
                    "itemTypes": { "type": "array", "items": { "type": "string", "enum": ["fact", "runbook", "experience", "decision"] } },
                    "cwd": { "type": "string" },
                    "agentId": { "type": "string" },
                    "kbId": { "type": "string" },
                    "limit": { "type": "integer" },
                    "byteBudget": { "type": "integer" },
                    "includeProposals": { "type": "boolean" }
                }
            }
        },
        {
            "name": "get_knowledge_item",
            "description": "Inspect full content, revision history, and linked edges for a specific knowledge item.",
            "inputSchema": {
                "type": "object",
                "properties": { "itemId": { "type": "string" } },
                "required": ["itemId"]
            }
        },
        {
            "name": "propose_knowledge",
            "description": "Record or update a fact, runbook, experience, or decision with version preservation.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "kbId": { "type": "string" },
                    "agentId": { "type": "string" },
                    "cwd": { "type": "string" },
                    "stableKey": { "type": "string" },
                    "itemType": { "type": "string", "enum": ["fact", "runbook", "experience", "decision"] },
                    "lang": { "type": "string" },
                    "title": { "type": "string" },
                    "body": { "type": "string" },
                    "contextSummary": { "type": "string" },
                    "aliases": { "type": "array", "items": { "type": "string" } },
                    "humanExplicit": { "type": "boolean" }
                },
                "required": ["title", "body"]
            }
        },
        {
            "name": "save_rule_or_preference",
            "description": "Save a personal-global or project-specific hard rule or soft preference. Explicit human statements activate cleanly; AI proposals queue for human review.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "scopeKind": { "type": "string", "enum": ["personal_global", "agent"] },
                    "agentId": { "type": "string" },
                    "cwd": { "type": "string" },
                    "constraintClass": { "type": "string", "enum": ["hard_rule", "preference"] },
                    "aspect": { "type": "string", "enum": ["hard_rule", "taste", "personality", "judgment"] },
                    "prefKey": { "type": "string" },
                    "content": { "type": "string" },
                    "rationale": { "type": "string" },
                    "workKinds": { "type": "array", "items": { "type": "string" } },
                    "humanExplicit": { "type": "boolean" }
                },
                "required": ["content"]
            }
        },
        {
            "name": "manage_workflow",
            "description": "List, propose, update, or record runs for FULI Agent reusable Workflows.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "op": { "type": "string", "enum": ["list", "upsert", "record_run"] },
                    "agentId": { "type": "string" },
                    "cwd": { "type": "string" },
                    "workflowId": { "type": "string" },
                    "title": { "type": "string" },
                    "summary": { "type": "string" },
                    "steps": { "type": "array", "items": { "type": "string" } },
                    "passed": { "type": "boolean" }
                },
                "required": ["op"]
            }
        },
        {
            "name": "session_control",
            "description": "Pause capture, disable FULI for this session, restore normal mode, or bump context_epoch on PreCompact.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mode": { "type": "string", "enum": ["normal", "capture_paused", "disabled", "pre_compact"] },
                    "sessionId": { "type": "string" }
                },
                "required": ["mode"]
            }
        },
        {
            "name": "query_portfolio_summary",
            "description": "Global cross-project summary of recent workstreams, compounding events, and confirmed knowledge for daily/weekly reports.",
            "inputSchema": {
                "type": "object",
                "properties": { "sinceDays": { "type": "integer" } }
            }
        },
        {
            "name": "ask_agent",
            "description": "3-tier cross-client Roundtable Q&A: Tier 0 answers in <5ms / 0 tokens from target FULI Bot checkpoints & confirmed KB; Tier 1 optionally runs bounded read-only CLI wake (claude-code/codex/opencode); Tier 2 queues honestly in local inbox piggybacked onto target's next Hook or MCP turn.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "agentId": { "type": "string" },
                    "cwd": { "type": "string" },
                    "toClient": { "type": "string" },
                    "toSessionId": { "type": "string", "description": "Optional target session_id; omit or pass '*' to target any active session on toClient." },
                    "question": { "type": "string" },
                    "allowMemoryFastPath": { "type": "boolean", "description": "Default true: check target Bot memory & checkpoints first (0 tokens)." },
                    "forceWake": { "type": "boolean", "description": "Skip Tier-0 memory fast-path and request live Tier-1 wake / Tier-2 inbox." },
                    "attemptNativeWake": { "type": "boolean" },
                    "wakeTimeoutMs": { "type": "integer" }
                },
                "required": ["toClient", "question"]
            }
        },
        {
            "name": "check_outbox",
            "description": "Read the answers to questions this client asked other clients with ask_agent: each with its answer (or still waiting) and, if a live wake failed, why.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "thisSessionOnly": { "type": "boolean", "description": "Only questions asked from this session (default: every session of this client)." },
                    "limit": { "type": "integer", "description": "1-50, default 10." }
                }
            }
        },
        {
            "name": "check_inbox",
            "description": "Check or reply to pending Roundtable questions addressed to this client session or FULI Bot.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "onlyPending": { "type": "boolean" },
                    "targetClient": { "type": "string" },
                    "targetSessionId": { "type": "string" },
                    "agentId": { "type": "string" },
                    "cwd": { "type": "string" },
                    "replyExchangeId": { "type": "string" },
                    "answer": { "type": "string" }
                }
            }
        },
        {
            "name": "create_agent",
            "description": "Create a FULI Bot (a project with its own knowledge base). Same name returns the existing Bot. Optional template (see list_templates) also sets up an empty workbench and an active workflow.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "description": { "type": "string" },
                    "replyLang": { "type": "string", "enum": ["zh-CN", "en-US"] },
                    "dirPath": { "type": "string", "description": "Local project folder to bind." },
                    "gitRemote": { "type": "string", "description": "Git remote URL to bind." },
                    "template": { "type": "string", "enum": ["coding", "debugging", "writing", "research", "blank"] }
                },
                "required": ["name"]
            }
        },
        {
            "name": "list_templates",
            "description": "List the built-in FULI Bot templates (Coding, Debugging, Writing, Research, Blank) with their workbench slots and workflow steps in Chinese and English.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "apply_template",
            "description": "Give an existing FULI Bot a built-in template: an empty workbench plus an active workflow. Safe to repeat; nothing is duplicated.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "agentId": { "type": "string" },
                    "cwd": { "type": "string", "description": "Used to find the Bot when agentId is omitted." },
                    "template": { "type": "string", "enum": ["coding", "debugging", "writing", "research", "blank"] }
                },
                "required": ["template"]
            }
        },
        {
            "name": "get_settings",
            "description": "Read FULI settings: autonomy level, interface language, link-title fetching, and which AI clients are connected. Also lists which keys update_setting accepts and their allowed values.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "update_setting",
            "description": "Change one FULI setting with the same checks as the desktop app. Keys: autonomy_level (manual|assist|auto_routine), ui_locale (zh-CN|en-US), fetch_link_titles (true|false), concierge_client (auto|claude-code|codex|opencode|cursor: the concierge's fallback client for a project that has never run anywhere; a project's own latest client and a client named in the message come first), concierge_model (model name such as sonnet or gpt-5.5; empty = the client default).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": { "type": "string", "enum": ["autonomy_level", "ui_locale", "fetch_link_titles", "concierge_client", "concierge_model"] },
                    "value": { "type": ["string", "boolean"] }
                },
                "required": ["key", "value"]
            }
        },
        {
            "name": "run_doctor",
            "description": "Health check, same rules as `fuli doctor`: background service, memory budget, database, desktop window, AI client connections, and errors in the last 24 hours.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "explain_last_error",
            "description": "Show the most recent failed FULI calls from the run log, newest first, each with a plain next step.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "limit": { "type": "integer", "minimum": 1, "maximum": 20 },
                    "onlyClient": { "type": "string", "description": "Only errors from this client, e.g. codex." }
                }
            }
        },
        {
            "name": "run_dreaming",
            "description": "Scan confirmed knowledge and rules for duplicates, stale items, conflicts and promotion candidates, and propose links between projects whose knowledge keeps naming each other. Proposed links stay dashed and unused until the person confirms them; nothing else changes.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "sync_local_sessions",
            "description": "Import recent local Claude Code / Codex / OpenCode sessions into FULI so Bots can find and wake them.",
            "inputSchema": {
                "type": "object",
                "properties": { "limit": { "type": "integer", "minimum": 1, "maximum": 100 } }
            }
        },
        {
            "name": "merge_agents",
            "description": "Merge one FULI Bot into another: its folder/repo bindings, workstreams, workflows, sessions, Bot rules and primary-knowledge items move to the target, and the source Bot is archived. Returns an `undo` record; pass it to undo_merge to reverse exactly what moved.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "fromAgentId": { "type": "string", "description": "Bot that goes away." },
                    "intoAgentId": { "type": "string", "description": "Bot that keeps everything." }
                },
                "required": ["fromAgentId", "intoAgentId"]
            }
        },
        {
            "name": "undo_merge",
            "description": "Reverse a merge_agents call using the `undo` record it returned. Rows moved again after the merge stay where they are.",
            "inputSchema": {
                "type": "object",
                "properties": { "undo": { "type": "object" } },
                "required": ["undo"]
            }
        },
        {
            "name": "move_kb_item",
            "description": "Move one knowledge item to another knowledge base (toKbId) or to a FULI Bot's own knowledge base (toAgentId). Returns previous_kb_id; moving back to it is the undo.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "itemId": { "type": "string" },
                    "toKbId": { "type": "string" },
                    "toAgentId": { "type": "string" }
                },
                "required": ["itemId"]
            }
        },
        {
            "name": "list_agents",
            "description": "List every FULI Bot (project) with its id, description and repo/folder links. Use it to find the agentId other tools take.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "bind_agent",
            "description": "Link an existing FULI Bot to a git remote and/or a local folder, so work in that repo (any clone or worktree) or folder is recognised as this Bot. Returns the bindings; pass a binding id to unbind_agent to undo.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "agentId": { "type": "string" },
                    "gitRemote": { "type": "string", "description": "e.g. https://github.com/owner/repo" },
                    "dirPath": { "type": "string", "description": "Absolute folder path." }
                },
                "required": ["agentId"]
            }
        },
        {
            "name": "create_child_bot",
            "description": "Create a FULI Bot under another one (at most two levels). It reads its parent's knowledge and rules and keeps what it learns itself. lifespan: long (kept) or temp (put away once idle, after the person picks what moves up). Name it by the work, e.g. 首屏白屏排查.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "parentId": { "type": "string" },
                    "name": { "type": "string" },
                    "description": { "type": "string" },
                    "lifespan": { "type": "string", "enum": ["long", "temp"] }
                },
                "required": ["parentId", "name"]
            }
        },
        {
            "name": "set_bot_parent",
            "description": "Move a FULI Bot under another one, or to the top level with parentId null. Refuses loops and a third level.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "agentId": { "type": "string" },
                    "parentId": { "type": ["string", "null"] },
                    "lifespan": { "type": "string", "enum": ["long", "temp"] }
                },
                "required": ["agentId"]
            }
        },
        {
            "name": "split_kb_into_child",
            "description": "Turn a knowledge base attached to a FULI Bot (an old sub-project) into a long-lived child Bot that owns it. Items, sources and history stay as they are.",
            "inputSchema": {
                "type": "object",
                "properties": { "agentId": { "type": "string" }, "kbId": { "type": "string" } },
                "required": ["agentId", "kbId"]
            }
        },
        {
            "name": "promote_to_parent",
            "description": "Move knowledge items of a FULI Bot up to its parent's own knowledge base, so the parent and its other children use them too. Returns where each came from (pass to move_kb_item to undo).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "agentId": { "type": "string" },
                    "itemIds": { "type": "array", "items": { "type": "string" } }
                },
                "required": ["agentId", "itemIds"]
            }
        },
        {
            "name": "list_idle_temp_bots",
            "description": "Temporary FULI Bots with nothing new for some days, each with its items, so the person can pick what moves up before it is put away.",
            "inputSchema": {
                "type": "object",
                "properties": { "idleDays": { "type": "integer" } }
            }
        },
        {
            "name": "retire_bot",
            "description": "Put a temporary FULI Bot away: keepItemIds move up to its parent, the rest stay with the archived Bot (nothing is deleted). Returns an undo token for undo_retire_bot.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "agentId": { "type": "string" },
                    "keepItemIds": { "type": "array", "items": { "type": "string" } }
                },
                "required": ["agentId"]
            }
        },
        {
            "name": "undo_retire_bot",
            "description": "Bring back a FULI Bot put away by retire_bot, moving its promoted items back.",
            "inputSchema": {
                "type": "object",
                "properties": { "undo": { "type": "object" } },
                "required": ["undo"]
            }
        },
        {
            "name": "unbind_agent",
            "description": "Remove one repo/folder link from a FULI Bot (the undo of bind_agent).",
            "inputSchema": {
                "type": "object",
                "properties": { "bindingId": { "type": "string" } },
                "required": ["bindingId"]
            }
        },
        {
            "name": "reorder_agents",
            "description": "Set the order of the FULI Bot list. Bots not listed keep their place.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "agentIds": { "type": "array", "items": { "type": "string" } }
                },
                "required": ["agentIds"]
            }
        }
    ])
}

fn ui_action(endpoint: &str, action: &str, payload: Value) -> Result<Value, String> {
    match send_request(
        endpoint,
        &IpcRequest::UiAction {
            action: action.into(),
            payload,
        },
    ) {
        Ok(IpcResponse::Json { data, .. }) => Ok(data),
        Ok(IpcResponse::Error { message, .. }) => Err(message),
        Ok(other) => Err(format!("unexpected reply: {other:?}")),
        Err(err) => Err(format!("cannot reach fuli-context: {err}")),
    }
}

/// Terminal run log: one line per step with a coloured tag, grouped by trace.
/// `30m` / `2h` / `7d` / RFC 3339 -> RFC 3339 lower bound.
fn since_to_rfc3339(raw: &str) -> String {
    let raw = raw.trim();
    let (num, unit) = raw.split_at(raw.len().saturating_sub(1));
    let secs = match (num.parse::<i64>(), unit) {
        (Ok(v), "m") => v * 60,
        (Ok(v), "h") => v * 3600,
        (Ok(v), "d") => v * 86400,
        _ => return raw.to_string(),
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    unix_to_rfc3339(now - secs)
}

fn unix_to_rfc3339(t: i64) -> String {
    // Civil-from-days (Howard Hinnant), UTC.
    let days = t.div_euclid(86400);
    let sod = t.rem_euclid(86400);
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        sod / 3600,
        (sod % 3600) / 60,
        sod % 60
    )
}

fn print_steps(steps: &[Value], with_session: bool, paint: &dyn Fn(&str, &str) -> String) {
    let mut last_trace = "";
    for st in steps {
        let trace = st["trace_id"].as_str().unwrap_or("");
        let tag = st["tag"].as_str().unwrap_or("");
        if trace != last_trace {
            let ms = st["duration_us"].as_f64().unwrap_or(0.0) / 1000.0;
            let who = if with_session {
                format!(
                    "  {} {}",
                    st["client_id"].as_str().unwrap_or(""),
                    st["session_id"]
                        .as_str()
                        .unwrap_or("")
                        .chars()
                        .take(8)
                        .collect::<String>()
                )
            } else {
                String::new()
            };
            println!(
                "\n  {}  {}  {}{}",
                paint(
                    "2",
                    st["created_at"]
                        .as_str()
                        .unwrap_or("")
                        .get(11..19)
                        .unwrap_or("")
                ),
                paint(
                    "2",
                    if st["source"] == "hook" {
                        "Hook"
                    } else {
                        "MCP "
                    }
                ),
                paint("2", &format!("{ms:.2} ms")),
                paint("2", &who)
            );
            last_trace = trace;
        }
        let code = match tag {
            "trigger" => "1;37;44",
            "project" => "1;30;46",
            "rules" | "inbox" | "workstream" => "1;30;43",
            "dedup" | "skip" | "miss" => "1;37;100",
            "search" | "hit" => "1;30;42",
            "write" | "epoch" => "1;37;45",
            "error" => "1;37;41",
            _ => "1;30;47",
        };
        let detail = st["detail"].as_str().unwrap_or("");
        println!(
            "    {} {}{}",
            paint(code, &format!(" {tag:<10} ")),
            st["title"].as_str().unwrap_or(""),
            if detail.is_empty() {
                String::new()
            } else {
                format!("\n                 {}", paint("2", detail))
            }
        );
    }
}

fn cmd_log(endpoint: &str, args: &[String]) -> i32 {
    let as_json = has_flag(args, "--json");
    let color = !as_json && std::io::IsTerminal::is_terminal(&std::io::stdout());
    let paint = |code: &str, text: &str| {
        if color {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_string()
        }
    };
    let sessions = match ui_action(endpoint, "run_sessions", json!({ "limit": 50 })) {
        Ok(v) => v["sessions"].as_array().cloned().unwrap_or_default(),
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    // Search mode: any filter flag switches from "latest session" to a cross-session search.
    let since = extract_flag(args, "--since").map(|v| since_to_rfc3339(&v));
    let filters = json!({
        "text": extract_flag(args, "--text").or_else(|| extract_flag(args, "-q")),
        "client": extract_flag(args, "--client"),
        "tool": extract_flag(args, "--tool"),
        "tag": extract_flag(args, "--tag"),
        "source": extract_flag(args, "--source"),
        "agentId": extract_flag(args, "--project-id"),
        "since": since,
        "errorsOnly": has_flag(args, "--errors"),
        "limit": extract_flag(args, "--limit").and_then(|v| v.parse::<u64>().ok()).unwrap_or(30),
    });
    let searching = [
        "--text",
        "-q",
        "--client",
        "--tool",
        "--tag",
        "--source",
        "--project-id",
        "--since",
        "--errors",
    ]
    .iter()
    .any(|f| has_flag(args, f) || extract_flag(args, f).is_some());
    if has_flag(args, "--facets") {
        return match ui_action(endpoint, "run_log_facets", json!({})) {
            Ok(v) => {
                for (k, label) in [
                    ("clients", "客户端"),
                    ("agents", "项目"),
                    ("tools", "工具"),
                    ("tags", "步骤"),
                    ("sources", "来源"),
                ] {
                    let vals: Vec<String> = v[k]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|f| {
                            format!(
                                "{}({})",
                                f["label"].as_str().or(f["value"].as_str()).unwrap_or(""),
                                f["traces"]
                            )
                        })
                        .collect();
                    println!("{label:<4} {}", vals.join("  "));
                }
                0
            }
            Err(e) => {
                eprintln!("{e}");
                1
            }
        };
    }
    let want = extract_flag(args, "--session");
    if searching {
        let found = match ui_action(endpoint, "run_log_search", filters) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("{e}");
                return 1;
            }
        };
        if as_json {
            println!("{found}");
            return 0;
        }
        let steps = found["steps"].as_array().cloned().unwrap_or_default();
        let shown = {
            let mut ids: Vec<&str> = steps
                .iter()
                .filter_map(|s| s["trace_id"].as_str())
                .collect();
            ids.dedup();
            ids.len()
        };
        println!("找到 {} 次（显示最近 {shown} 次）", found["total_traces"]);
        print_steps(&steps, true, &paint);
        return 0;
    }
    let picked: Vec<&Value> = match &want {
        Some(id) => sessions
            .iter()
            .filter(|s| {
                s["session_id"]
                    .as_str()
                    .is_some_and(|x| x.starts_with(id.as_str()))
            })
            .collect(),
        None if has_flag(args, "--list") => {
            for s in &sessions {
                println!(
                    "{}  {:<12} {:<10} {:>3} 次 · {:>3} 步 · ~{} tok  {}",
                    s["last_at"].as_str().unwrap_or(""),
                    s["client_id"].as_str().unwrap_or(""),
                    s["session_id"]
                        .as_str()
                        .unwrap_or("")
                        .chars()
                        .take(8)
                        .collect::<String>(),
                    s["traces"],
                    s["steps"],
                    s["tokens_est"],
                    s["agent_name"].as_str().unwrap_or("未绑定项目")
                );
            }
            return 0;
        }
        None => sessions.iter().take(1).collect(),
    };
    if picked.is_empty() {
        println!("还没有运行记录。AI 客户端用一次 FULI 之后再来看。");
        return 0;
    }
    for sess in picked {
        let client = sess["client_id"].as_str().unwrap_or("");
        let sid = sess["session_id"].as_str().unwrap_or("");
        let steps = match ui_action(
            endpoint,
            "run_steps",
            json!({ "client": client, "session": sid }),
        ) {
            Ok(v) => v["steps"].as_array().cloned().unwrap_or_default(),
            Err(e) => {
                eprintln!("{e}");
                return 1;
            }
        };
        if as_json {
            println!("{}", json!({ "session": sess, "steps": steps }));
            continue;
        }
        println!(
            "{} {} · {} · {}",
            paint("1", "●"),
            paint("1", client),
            sid,
            sess["agent_name"].as_str().unwrap_or("未绑定项目")
        );
        print_steps(&steps, false, &paint);
        println!();
    }
    0
}

/// Per-call host session id. Codex sends it in `_meta.x-codex-turn-metadata`;
/// other hosts may send a plain `_meta.sessionId`.
fn session_from_meta(req: &Value) -> Option<String> {
    [
        "/params/_meta/x-codex-turn-metadata/session_id",
        "/params/_meta/x-codex-turn-metadata/thread_id",
        "/params/_meta/ai.opencode~1sessionID",
        "/params/_meta/sessionId",
        "/params/_meta/session_id",
    ]
    .iter()
    .find_map(|p| req.pointer(p).and_then(Value::as_str))
    .map(str::trim)
    .filter(|s| !s.is_empty())
    .map(str::to_string)
}

/// Environment variables that carry this host's own session id. Only the host's own
/// variables count: OpenCode started from a Claude Code shell inherits
/// `CLAUDE_CODE_SESSION_ID`, which is not OpenCode's session.
fn session_env_keys(client: &str) -> &'static [&'static str] {
    match client {
        "claude-code" | "claude" => &["CLAUDE_CODE_SESSION_ID"],
        "codex" => &["CODEX_SESSION_ID", "CODEX_THREAD_ID"],
        _ => &[],
    }
}

/// One id per MCP process when the host gives none. Hosts start one MCP process per
/// conversation (or per app run), so each gets its rules once instead of sharing one
/// fixed id whose "already delivered" record never expires.
fn is_declared_tool(name: &str) -> bool {
    mcp_tool_definitions()
        .as_array()
        .is_some_and(|tools| tools.iter().any(|t| t["name"] == name))
}

fn fallback_mcp_session() -> String {
    let started = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("mcp-{}-{started}", std::process::id())
}

fn cmd_mcp(endpoint: &str, args: &[String]) -> i32 {
    let default_client = extract_flag(args, "--client").unwrap_or_else(|| "mcp".into());
    // Hosts expose their real session id to the MCP child process; using it puts Hook and
    // MCP steps of one conversation into the same run-log session.
    let default_session = extract_flag(args, "--session")
        .or_else(|| {
            session_env_keys(&default_client)
                .iter()
                .find_map(|k| std::env::var(k).ok().filter(|v| !v.trim().is_empty()))
        })
        .unwrap_or_else(fallback_mcp_session);
    // Connected for chosen projects only and this is not one: offer no tools at all, so
    // the conversation carries nothing from FULI (not even tool definitions).
    let cwd = std::env::current_dir()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let switched_off = matches!(
        ui_action(
            endpoint,
            "hook_allowed",
            json!({ "client": default_client, "session": default_session, "cwd": cwd }),
        ),
        Ok(v) if v["allowed"] == false
    );
    let stdin = io::stdin();
    let mut stdout = io::stdout().lock();

    for line in stdin.lock().lines() {
        let Ok(raw) = line else { break };
        if raw.trim().is_empty() {
            continue;
        }
        let Ok(req) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        let id = req.get("id").cloned();
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");

        let Some(reply_id) = id else {
            continue;
        };

        let response = match method {
            "initialize" => json!({
                "jsonrpc": "2.0",
                "id": reply_id,
                "result": {
                    "protocolVersion": "2024-11-05",
                    "serverInfo": { "name": "fuli-context", "version": env!("CARGO_PKG_VERSION") },
                    "capabilities": { "tools": {} },
                    "instructions": "FULI pure-local Rust context kernel. Call resolve_context at task start, search_knowledge on demand, and checkpoint_workstream when milestones finish."
                }
            }),
            "ping" => json!({ "jsonrpc": "2.0", "id": reply_id, "result": {} }),
            "tools/list" => json!({
                "jsonrpc": "2.0",
                "id": reply_id,
                "result": {
                    "tools": if switched_off { json!([]) } else { annotated_tool_definitions() }
                }
            }),
            "tools/call" => {
                let tool = req
                    .pointer("/params/name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let arguments = req
                    .pointer("/params/arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));

                let session = session_from_meta(&req).unwrap_or_else(|| default_session.clone());
                // Only tools this server lists. The daemon also serves desktop-only actions
                // (dispatching a writing run, whole-database import) that a model must not
                // reach by guessing their names.
                if !is_declared_tool(&tool) {
                    json!({
                        "jsonrpc": "2.0",
                        "id": reply_id,
                        "error": { "code": -32602, "message": format!("unknown tool: {tool}") }
                    })
                } else {
                    match send_request(
                        endpoint,
                        &IpcRequest::ToolCall {
                            tool,
                            client: Some(default_client.clone()),
                            session_id: Some(session),
                            arguments,
                        },
                    ) {
                        Ok(IpcResponse::Json { data, .. }) => json!({
                            "jsonrpc": "2.0",
                            "id": reply_id,
                            "result": {
                                "content": [{ "type": "text", "text": data.to_string() }]
                            }
                        }),
                        Ok(IpcResponse::Error { code, message }) => json!({
                            "jsonrpc": "2.0",
                            "id": reply_id,
                            "error": { "code": -32001, "message": format!("{code}: {message}") }
                        }),
                        Ok(other) => json!({
                            "jsonrpc": "2.0",
                            "id": reply_id,
                            "error": { "code": -32603, "message": format!("unexpected reply: {other:?}") }
                        }),
                        Err(err) => json!({
                            "jsonrpc": "2.0",
                            "id": reply_id,
                            "error": { "code": -32000, "message": format!("fuli-context unreachable: {err}") }
                        }),
                    }
                }
            }
            _ => json!({
                "jsonrpc": "2.0",
                "id": reply_id,
                "error": { "code": -32601, "message": format!("method not found: {method}") }
            }),
        };

        if writeln!(stdout, "{response}").is_err() || stdout.flush().is_err() {
            break;
        }
    }
    0
}

fn round2(val: f64) -> f64 {
    (val * 100.0).round() / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_cli_flags_and_exposes_exactly_22_clean_mcp_tools() {
        let args = vec![
            "hook".into(),
            "--client".into(),
            "codex".into(),
            "--cwd".into(),
            "t:/workspace/fuli".into(),
        ];
        assert_eq!(extract_flag(&args, "--client").as_deref(), Some("codex"));
        assert_eq!(
            extract_flag(&args, "--cwd").as_deref(),
            Some("t:/workspace/fuli")
        );
        assert_eq!(extract_flag(&args, "--session"), None);

        let tools = mcp_tool_definitions();
        let arr = tools.as_array().unwrap();
        // +7 for FULI Bots under FULI Bots (create_child_bot … undo_retire_bot).
        assert_eq!(arr.len(), 37);
    }

    #[test]
    fn parses_claude_code_hook_stdin() {
        let raw = r#"{"session_id":"abc-123","cwd":"/tmp/p","prompt":"hi","hook_event_name":"UserPromptSubmit"}"#;
        let got = parse_host_hook_input(raw).unwrap();
        assert_eq!(got.session_id.as_deref(), Some("abc-123"));
        assert_eq!(got.cwd.as_deref(), Some("/tmp/p"));
        assert_eq!(got.prompt.as_deref(), Some("hi"));
        assert_eq!(got.event.as_deref(), Some("prompt"));
        let compact = parse_host_hook_input(r#"{"hook_event_name":"PreCompact"}"#).unwrap();
        assert_eq!(compact.event.as_deref(), Some("pre_compact"));
        assert!(parse_host_hook_input("not json").is_none());
        assert!(parse_host_hook_input("[1]").is_none());
    }

    #[test]
    fn host_output_uses_additional_context_and_stays_silent_when_deduped() {
        let packet = json!({
            "hard_rules": [{"content": "回复使用中文"}],
            "pending_inbox": [{"exchange_id": "x1", "from_client": "codex", "question": "接口改了吗？"}]
        });
        let out = host_hook_output("claude-code", "prompt", &packet).unwrap();
        let ctx = out
            .pointer("/hookSpecificOutput/additionalContext")
            .unwrap()
            .as_str()
            .unwrap();
        assert_eq!(
            out.pointer("/hookSpecificOutput/hookEventName").unwrap(),
            "UserPromptSubmit"
        );
        assert!(ctx.contains("回复使用中文"));
        assert!(ctx.contains("replyExchangeId=x1"));
        assert!(host_hook_output("codex", "prompt", &json!({"dedup_skipped_count": 3})).is_none());
        assert!(host_hook_output("claude-code", "pre_compact", &packet).is_none());
    }

    #[test]
    fn reads_codex_session_id_from_tool_call_meta() {
        let req = json!({ "params": { "name": "x", "_meta": {
            "x-codex-turn-metadata": { "session_id": "01a2", "thread_id": "01a2" } } } });
        assert_eq!(session_from_meta(&req).as_deref(), Some("01a2"));
        assert_eq!(
            session_from_meta(&json!({ "params": { "_meta": { "sessionId": "s9" } } })).as_deref(),
            Some("s9")
        );
        assert!(session_from_meta(&json!({ "params": {} })).is_none());
    }

    #[test]
    fn cursor_and_codex_hook_payloads_are_understood() {
        let cursor = super::parse_host_hook_input(
            r#"{"hook_event_name":"afterAgentResponse","conversation_id":"c-1","cursor_version":"3.32",
                "workspace_roots":["/w/demo"],"text":"done","model":"gpt-5"}"#,
        )
        .unwrap();
        assert!(cursor.from_cursor);
        assert_eq!(cursor.event.as_deref(), Some("stop"));
        assert_eq!(cursor.session_id.as_deref(), Some("c-1"));
        assert_eq!(cursor.cwd.as_deref(), Some("/w/demo"));
        assert_eq!(cursor.last_reply.as_deref(), Some("done"));
        assert_eq!(cursor.model.as_deref(), Some("gpt-5"));
        let ctx = json!({ "hard_rules": [{ "content": "说中文" }] });
        assert!(
            super::host_hook_output("cursor", "prompt", &ctx).unwrap()["additional_context"]
                .as_str()
                .unwrap()
                .contains("说中文")
        );

        let codex = super::parse_host_hook_input(
            r#"{"hook_event_name":"UserPromptSubmit","session_id":"t-1","cwd":"/w","prompt":"hi","model":"gpt-6.2-sol","turn_id":"x"}"#,
        )
        .unwrap();
        assert!(!codex.from_cursor);
        assert_eq!(codex.model.as_deref(), Some("gpt-6.2-sol"));
        let opencode = json!({ "params": { "_meta": { "ai.opencode/sessionID": "ses_abc" } } });
        assert_eq!(
            super::session_from_meta(&opencode).as_deref(),
            Some("ses_abc")
        );
    }

    #[test]
    fn session_id_comes_only_from_the_hosts_own_variable() {
        assert_eq!(
            super::session_env_keys("claude-code"),
            ["CLAUDE_CODE_SESSION_ID"]
        );
        assert!(!super::session_env_keys("opencode").contains(&"CLAUDE_CODE_SESSION_ID"));
        assert!(super::session_env_keys("cursor").is_empty());
        // Without a host id each process gets its own, never a shared fixed one.
        assert!(super::is_declared_tool("resolve_context"));
        assert!(!super::is_declared_tool("concierge_dispatch"));
        assert!(!super::is_declared_tool("import_portable"));
        let id = super::fallback_mcp_session();
        assert!(id.starts_with("mcp-") && id != "mcp-default");
    }

    #[test]
    fn every_tool_declares_annotations_and_reads_are_read_only() {
        let tools = annotated_tool_definitions();
        for t in tools.as_array().unwrap() {
            let a = &t["annotations"];
            assert_eq!(a["destructiveHint"], false, "{}", t["name"]);
            let ro = READ_ONLY_TOOLS.contains(&t["name"].as_str().unwrap());
            assert_eq!(a["readOnlyHint"], ro, "{}", t["name"]);
        }
        for name in READ_ONLY_TOOLS {
            assert!(
                tools.as_array().unwrap().iter().any(|t| t["name"] == *name),
                "{name} exists"
            );
        }
    }

    /// Desktop actions whose job an MCP tool with a different name already does.
    const UI_ACTION_TOOL: &[(&str, &str)] = &[
        ("create_kb_item", "propose_knowledge"),
        ("create_rule", "save_rule_or_preference"),
        ("set_autonomy_level", "update_setting"),
        ("set_locale", "update_setting"),
        // The desktop orb routes a prompt to a Bot; AI clients do that with ask_agent.
        ("concierge_preview", "ask_agent"),
        ("concierge_dispatch", "ask_agent"),
    ];

    /// Desktop actions deliberately left without an MCP tool. Adding one here needs a reason.
    const UI_ONLY_ACTIONS: &[(&str, &str)] = &[
        // Human review gates (AGENTS.md: rule conflicts, permission changes and major
        // promotions go to the human). AI proposes via propose_knowledge /
        // save_rule_or_preference / manage_workflow, and `humanExplicit` covers a user's
        // own words; the click that accepts or rejects a proposal stays the user's.
        ("confirm_kb_item", "human review: accept an AI proposal"),
        // Connecting a knowledge source is the person's own login in their browser;
        // Agents search sources through search_knowledge, never set them up.
        (
            "kb_source_login",
            "human login: OAuth in the person's browser",
        ),
        ("kb_source_login_status", "polls the person's own login"),
        ("kb_source_test", "setup wizard: test before saving"),
        (
            "kb_sources_list",
            "setup wizard; search_knowledge already covers sources",
        ),
        // The concierge's "where did I work on X" answer and its 打开 button. Opening
        // launches an app or terminal on the person's screen, so it stays their click.
        (
            "find_sessions_for_prompt",
            "concierge find mode in the desktop window",
        ),
        (
            "open_found_session",
            "opens an app or terminal on the person's screen",
        ),
        // A running client asked the person for permission or a question; only the person
        // answers it from the reply card (an Agent approving its own request defeats the ask).
        (
            "concierge_answer",
            "human approval of a running client's permission request",
        ),
        ("deprecate_kb_item", "human review: retire knowledge"),
        (
            "feedback_kb_item",
            "human signal; AI reports reuse through checkpoint reusedRefs",
        ),
        (
            "promote_kb_to_hard_rule",
            "human review: major promotion to a hard rule",
        ),
        ("approve_rule", "human review: accept a proposed rule"),
        ("disable_rule", "human review: turn a rule off"),
        ("resolve_conflict", "human review: rule conflict"),
        (
            "approve_workflow",
            "human review: accept a proposed workflow",
        ),
        (
            "set_kb_link",
            "permission change: which knowledge bases may cite each other",
        ),
        (
            "toggle_kb_link",
            "permission change: which knowledge bases may cite each other",
        ),
        (
            "concierge_correct_route",
            "the user correcting the orb's own routing guess",
        ),
        // Edits another app's config file and runs its CLI. get_settings and run_doctor
        // report the state; connecting or disconnecting is the user's switch.
        ("setup_client", "edits another app's config"),
        ("remove_client", "edits another app's config"),
        // Run-log viewer for the human watching what AI did; AI reads failures with
        // explain_last_error.
        ("run_sessions", "run-log viewer"),
        ("set_hook_scope", "the person choosing where FULI takes part"),
        ("set_hook_project", "the person choosing where FULI takes part"),
        (
            "set_session_recording",
            "the person switching recording of a session; AI uses session_control",
        ),
        ("run_steps", "run-log viewer"),
        (
            "run_step_body",
            "run-log viewer (full prompts and system prompts stay with the person)",
        ),
        // Dumps the whole database to a file; too large and private for an AI context.
        ("export_to_file", "whole-database backup to disk"),
        // Settings › 检索模型: downloading hundreds of MB, accepting a model license and
        // swapping the search model are the person's own choices about their machine.
        (
            "embedding_models",
            "settings page listing local search models",
        ),
        (
            "embedding_model_download",
            "large download; may need the person's license consent",
        ),
        ("embedding_model_cancel", "pauses the person's own download"),
        (
            "embedding_model_delete",
            "deletes model files from the person's disk",
        ),
        (
            "embedding_model_use",
            "switches the search model and re-embeds everything",
        ),
    ];

    /// Every action name the desktop app sends: the first string literal passed to
    /// `run_action(` / `dispatch_ui_action(` in `crates/fuli-ui/src`.
    fn desktop_ui_actions() -> std::collections::BTreeSet<String> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fuli-ui/src");
        let mut found = std::collections::BTreeSet::new();
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|e| e != "rs") {
                continue;
            }
            let text = fs::read_to_string(&path).unwrap();
            for marker in ["run_action(", "dispatch_ui_action("] {
                for (i, _) in text.match_indices(marker) {
                    if text[..i].ends_with("fn ") {
                        continue;
                    }
                    let rest = &text[i + marker.len()..];
                    let Some(q) = rest.find('"') else { continue };
                    // A `)` before the first quote means the name is a variable
                    // (the generic `run_action` body), not a literal.
                    if rest[..q].contains(')') {
                        continue;
                    }
                    if let Some((name, _)) = rest[q + 1..].split_once('"') {
                        found.insert(name.to_string());
                    }
                }
            }
        }
        found
    }

    #[test]
    fn every_desktop_action_has_an_mcp_tool_or_a_stated_reason() {
        let actions = desktop_ui_actions();
        assert!(actions.len() >= 20, "scanner found too few: {actions:?}");
        let tools: Vec<String> = mcp_tool_definitions()
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect();
        let mut missing = Vec::new();
        for action in &actions {
            let tool = UI_ACTION_TOOL
                .iter()
                .find(|(a, _)| a == action)
                .map_or(action.as_str(), |(_, t)| t);
            let ui_only = UI_ONLY_ACTIONS.iter().any(|(a, _)| a == action);
            if !tools.iter().any(|t| t == tool) && !ui_only {
                missing.push(action.clone());
            }
        }
        assert!(
            missing.is_empty(),
            "desktop actions with no MCP tool: {missing:?}. Add a tool, map it in \
             UI_ACTION_TOOL, or put it on UI_ONLY_ACTIONS with a reason."
        );
        for (a, t) in UI_ACTION_TOOL {
            assert!(tools.iter().any(|x| x == t), "{a} maps to missing tool {t}");
        }
        // Keep the lists honest: no stale entries for actions the app no longer sends.
        for (a, _) in UI_ACTION_TOOL.iter().chain(UI_ONLY_ACTIONS) {
            assert!(
                actions.contains(*a),
                "{a} is listed but the desktop app never sends it"
            );
        }
    }

    #[test]
    fn since_accepts_relative_and_absolute() {
        assert_eq!(unix_to_rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(unix_to_rfc3339(1_795_000_000), "2026-11-18T11:06:40Z");
        assert!(since_to_rfc3339("2h").ends_with('Z'));
        assert_eq!(
            since_to_rfc3339("2026-11-28T00:00:00Z"),
            "2026-11-28T00:00:00Z"
        );
    }
}
