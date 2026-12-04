//! `fuli mcp`: FULI's tools for a client over MCP (newline-delimited JSON-RPC 2.0 on stdio).
//! Written by hand: the protocol surface FULI needs is five methods, and an SDK would cost
//! start-up time and binary size. Every line is answered by [`handle_line`], which knows
//! nothing about pipes or processes, so it is tested against a fake service.

use std::io::{self, BufRead, Write};

use fuli_domain::normalize_client_id;
use fuli_ipc::tools::{SOURCE_MCP, is_known_tool, tool_defs};
use fuli_ipc::{Caller, IpcRequest, IpcResponse, TraceCtx};
use serde_json::{Value, json};

use crate::daemon_link::Daemon;
use crate::strings::Strings;
use fuli_domain::lang::Lang;

/// Versions this server speaks, newest first; the first is offered when the client asks
/// for one not listed.
pub const PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

/// Told to the model once per session. Short: every session of every client pays for it.
pub const INSTRUCTIONS: &str = "FULI is the person's shared memory. Call fuli_start once when a task starts. \
Look things up with fuli_recall before asking the person or guessing. \
Keep what will matter again with fuli_save. Keep the board current with fuli_board. \
fuli_manage with action `help` lists everything else.";

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

/// What the server knows about the client it serves.
#[derive(Debug, Clone)]
pub struct McpSession {
    /// `--client`, which wins over what the client says about itself.
    pub client_flag: Option<String>,
    pub session_flag: Option<String>,
    /// `clientInfo.name` from `initialize`.
    pub client_info_name: Option<String>,
    pub cwd: String,
    pub fuli_internal: bool,
    pub lang: Lang,
}

impl McpSession {
    fn caller(&self) -> Caller {
        let raw = self
            .client_flag
            .as_deref()
            .or(self.client_info_name.as_deref())
            .filter(|c| !c.trim().is_empty())
            .unwrap_or("unknown");
        Caller {
            client: normalize_client_id(raw),
            session_id: self.session_flag.clone(),
            cwd: self.cwd.clone(),
            fuli_internal: self.fuli_internal,
        }
    }
}

/// Serves until stdin ends. Bad input is answered, never fatal.
pub fn serve(
    session: &mut McpSession,
    daemon: &dyn Daemon,
    mut input: impl BufRead,
    mut output: impl Write,
) -> io::Result<()> {
    let mut raw = Vec::new();
    loop {
        raw.clear();
        if input.read_until(b'\n', &mut raw)? == 0 {
            return Ok(());
        }
        let line = String::from_utf8_lossy(&raw);
        if line.trim().is_empty() {
            continue;
        }
        if let Some(reply) = handle_line(session, &line, daemon) {
            output.write_all(reply.as_bytes())?;
            output.write_all(b"\n")?;
            output.flush()?;
        }
    }
}

/// Answers one JSON-RPC line; `None` for notifications and for replies the client sends us.
pub fn handle_line(session: &mut McpSession, line: &str, daemon: &dyn Daemon) -> Option<String> {
    let message: Value = match serde_json::from_str(line.trim()) {
        Ok(v) => v,
        Err(e) => {
            return Some(error(
                Value::Null,
                PARSE_ERROR,
                &format!("parse error: {e}"),
            ));
        }
    };
    let Some(object) = message.as_object() else {
        return Some(error(
            Value::Null,
            INVALID_REQUEST,
            "expected one JSON object",
        ));
    };
    let id = object.get("id").cloned();
    let Some(method) = object.get("method").and_then(Value::as_str) else {
        // A response to something we asked (we never ask), or junk with an id.
        return id
            .filter(|_| !object.contains_key("result") && !object.contains_key("error"))
            .map(|id| error(id, INVALID_REQUEST, "missing method"));
    };
    let id = id?; // Notifications get no answer.
    let params = object.get("params").cloned().unwrap_or(Value::Null);
    let outcome = match method {
        "initialize" => Ok(initialize(session, &params)),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(list_tools()),
        "tools/call" => call_tool(session, &params, daemon),
        other => Err((METHOD_NOT_FOUND, format!("method not found: {other}"))),
    };
    Some(match outcome {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string(),
        Err((code, message)) => error(id, code, &message),
    })
}

fn error(id: Value, code: i64, message: &str) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }).to_string()
}

fn initialize(session: &mut McpSession, params: &Value) -> Value {
    if let Some(name) = params
        .pointer("/clientInfo/name")
        .and_then(Value::as_str)
        .filter(|n| !n.trim().is_empty())
    {
        session.client_info_name = Some(name.to_string());
    }
    let requested = params.get("protocolVersion").and_then(Value::as_str);
    let version = requested
        .filter(|v| PROTOCOL_VERSIONS.contains(v))
        .unwrap_or(PROTOCOL_VERSIONS[0]);
    json!({
        "protocolVersion": version,
        "capabilities": { "tools": {} },
        "serverInfo": { "name": "fuli", "version": env!("CARGO_PKG_VERSION") },
        "instructions": INSTRUCTIONS,
    })
}

fn list_tools() -> Value {
    let tools: Vec<Value> = tool_defs()
        .into_iter()
        .map(|d| json!({ "name": d.name, "description": d.description, "inputSchema": d.input_schema }))
        .collect();
    json!({ "tools": tools })
}

fn call_tool(
    session: &McpSession,
    params: &Value,
    daemon: &dyn Daemon,
) -> Result<Value, (i64, String)> {
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return Err((INVALID_PARAMS, "missing tool name".into()));
    };
    if !is_known_tool(name) {
        return Err((INVALID_PARAMS, format!("unknown tool: {name}")));
    }
    let arguments = match params.get("arguments") {
        None | Some(Value::Null) => json!({}),
        Some(args) => args.clone(),
    };
    let request = IpcRequest::Tool {
        tool: name.to_string(),
        arguments,
        caller: session.caller(),
        trace: TraceCtx::from_env(),
        source: SOURCE_MCP.to_string(),
    };
    let strings = Strings::new(session.lang);
    Ok(match daemon.send(&request) {
        Ok(IpcResponse::Json { data, .. }) => tool_result(json_text(&data), false),
        Ok(IpcResponse::Error { code, message }) => tool_result(format!("{code}: {message}"), true),
        Ok(_) => tool_result(strings.unexpected_reply(), true),
        Err(e) if e.kind() == io::ErrorKind::NotConnected => {
            tool_result(strings.not_running(), true)
        }
        Err(e) => tool_result(strings.no_answer(&e.to_string()), true),
    })
}

/// A JSON string is passed as its own text; anything else as compact JSON.
pub fn json_text(data: &Value) -> String {
    match data {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn tool_result(text: String, is_error: bool) -> Value {
    json!({ "content": [{ "type": "text", "text": text }], "isError": is_error })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon_link::testing::FakeDaemon;

    fn session() -> McpSession {
        McpSession {
            client_flag: None,
            session_flag: Some("s-9".into()),
            client_info_name: None,
            cwd: "/work/demo".into(),
            fuli_internal: false,
            lang: Lang::En,
        }
    }

    fn ask(s: &mut McpSession, daemon: &FakeDaemon, line: Value) -> Value {
        let reply = handle_line(s, &line.to_string(), daemon).expect("a reply");
        serde_json::from_str(&reply).expect("reply is JSON")
    }

    fn silent() -> FakeDaemon {
        FakeDaemon::untouchable()
    }

    #[test]
    fn initialize_negotiates_the_version_and_gives_short_instructions() {
        let daemon = silent();
        let mut s = session();
        let r = ask(
            &mut s,
            &daemon,
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
                "protocolVersion":"2025-03-26","clientInfo":{"name":"Codex","version":"1"}}}),
        );
        assert_eq!(r["id"], 1);
        assert_eq!(r["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(r["result"]["serverInfo"]["name"], "fuli");
        assert_eq!(
            r["result"]["serverInfo"]["version"],
            env!("CARGO_PKG_VERSION")
        );
        assert!(r["result"]["capabilities"]["tools"].is_object());
        let instructions = r["result"]["instructions"].as_str().unwrap();
        assert!(instructions.len() < 400, "{}", instructions.len());
        for tool in [
            "fuli_start",
            "fuli_recall",
            "fuli_save",
            "fuli_board",
            "fuli_manage",
        ] {
            assert!(instructions.contains(tool), "{tool}");
        }
        assert_eq!(s.client_info_name.as_deref(), Some("Codex"));

        let r = ask(
            &mut s,
            &daemon,
            json!({"jsonrpc":"2.0","id":"a","method":"initialize","params":{"protocolVersion":"1999-01-01"}}),
        );
        assert_eq!(r["id"], "a");
        assert_eq!(r["result"]["protocolVersion"], "2025-06-18");
    }

    #[test]
    fn tools_list_has_exactly_the_six_tools_with_schemas() {
        let daemon = silent();
        let r = ask(
            &mut session(),
            &daemon,
            json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        );
        let tools = r["result"]["tools"].as_array().unwrap();
        let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(
            names,
            [
                "fuli_start",
                "fuli_recall",
                "fuli_save",
                "fuli_board",
                "fuli_message",
                "fuli_manage"
            ]
        );
        for tool in tools {
            assert_eq!(tool["inputSchema"]["type"], "object");
            assert!(!tool["description"].as_str().unwrap().is_empty());
        }
    }

    #[test]
    fn a_tool_call_carries_the_caller_and_maps_a_json_answer() {
        let daemon = FakeDaemon::answering(|| {
            Ok(IpcResponse::Json {
                elapsed_us: 3,
                data: json!({"hits": [1, 2]}),
            })
        });
        let mut s = session();
        s.client_info_name = Some("Claude_Code".into());
        let r = ask(
            &mut s,
            &daemon,
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{
                "name":"fuli_recall","arguments":{"query":"pipe name"}}}),
        );
        assert_eq!(r["result"]["isError"], false);
        assert_eq!(r["result"]["content"][0]["type"], "text");
        assert_eq!(r["result"]["content"][0]["text"], r#"{"hits":[1,2]}"#);
        let seen = daemon.seen.borrow();
        let IpcRequest::Tool {
            tool,
            arguments,
            caller,
            source,
            ..
        } = &seen[0]
        else {
            panic!("not a tool call")
        };
        assert_eq!(tool, "fuli_recall");
        assert_eq!(arguments["query"], "pipe name");
        assert_eq!(source, SOURCE_MCP);
        assert_eq!(caller.client, "claude-code", "clientInfo is the fallback");
        assert_eq!(caller.session_id.as_deref(), Some("s-9"));
        assert_eq!(caller.cwd, "/work/demo");

        // The --client flag wins; a string answer is passed as its own text.
        let daemon = FakeDaemon::answering(|| {
            Ok(IpcResponse::Json {
                elapsed_us: 1,
                data: json!("plain words"),
            })
        });
        s.client_flag = Some("cursor-agent".into());
        let r = ask(
            &mut s,
            &daemon,
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"fuli_board"}}),
        );
        assert_eq!(r["result"]["content"][0]["text"], "plain words");
        let IpcRequest::Tool {
            caller, arguments, ..
        } = &daemon.seen.borrow()[0]
        else {
            panic!()
        };
        assert_eq!(caller.client, "cursor");
        assert_eq!(arguments, &json!({}));
    }

    #[test]
    fn service_errors_and_a_stopped_service_are_tool_errors() {
        let daemon = FakeDaemon::answering(|| {
            Ok(IpcResponse::Error {
                code: "not_found".into(),
                message: "no such row".into(),
            })
        });
        let line = json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"fuli_board","arguments":{"action":"list"}}});
        let r = ask(&mut session(), &daemon, line.clone());
        assert_eq!(r["result"]["isError"], true);
        assert_eq!(r["result"]["content"][0]["text"], "not_found: no such row");

        let daemon =
            FakeDaemon::answering(|| Err(io::Error::new(io::ErrorKind::NotConnected, "down")));
        let r = ask(&mut session(), &daemon, line);
        assert_eq!(r["result"]["isError"], true);
        let text = r["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            text.contains("not running") && text.contains("fuli start"),
            "{text}"
        );
    }

    #[test]
    fn unknown_methods_tools_and_bad_json_are_json_rpc_errors() {
        let daemon = silent();
        let mut s = session();
        let r = ask(
            &mut s,
            &daemon,
            json!({"jsonrpc":"2.0","id":6,"method":"resources/list"}),
        );
        assert_eq!(r["error"]["code"], -32601);
        assert_eq!(r["id"], 6);

        let r = ask(
            &mut s,
            &daemon,
            json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"fuli_delete_all"}}),
        );
        assert_eq!(r["error"]["code"], -32602);
        let r = ask(
            &mut s,
            &daemon,
            json!({"jsonrpc":"2.0","id":8,"method":"tools/call","params":{}}),
        );
        assert_eq!(r["error"]["code"], -32602);

        let r: Value =
            serde_json::from_str(&handle_line(&mut s, "{not json", &daemon).unwrap()).unwrap();
        assert_eq!(r["error"]["code"], -32700);
        assert!(r["id"].is_null());
        let r: Value =
            serde_json::from_str(&handle_line(&mut s, "[1,2]", &daemon).unwrap()).unwrap();
        assert_eq!(r["error"]["code"], -32600);

        let r = ask(
            &mut s,
            &daemon,
            json!({"jsonrpc":"2.0","id":9,"method":"ping"}),
        );
        assert_eq!(r["result"], json!({}));
    }

    #[test]
    fn notifications_and_client_replies_get_no_answer() {
        let daemon = silent();
        let mut s = session();
        for line in [
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":1}}),
            json!({"jsonrpc":"2.0","method":"tools/call","params":{"name":"fuli_board"}}),
            json!({"jsonrpc":"2.0","id":1,"result":{}}),
        ] {
            assert_eq!(
                handle_line(&mut s, &line.to_string(), &daemon),
                None,
                "{line}"
            );
        }
    }

    #[test]
    fn the_loop_answers_each_line_and_ends_at_end_of_input() {
        let daemon = silent();
        let mut s = session();
        let input = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n\n\xff\xfe\n{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n".to_vec();
        let mut output = Vec::new();
        serve(&mut s, &daemon, &input[..], &mut output).unwrap();
        let lines: Vec<Value> = String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2, "ping and the unreadable line");
        assert_eq!(lines[0]["result"], json!({}));
        assert_eq!(lines[1]["error"]["code"], -32700);
    }
}
