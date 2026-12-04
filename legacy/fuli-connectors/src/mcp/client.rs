//! Streamable-HTTP MCP client (JSON-RPC over POST; replies as JSON or SSE).
//! Covers what a read-only connector needs: initialize, tools/list, tools/call.

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::connector::{ConnectorError, ConnectorResult};
use crate::http::{HttpRequest, HttpResponse, HttpTransport};

/// Version FULI asks for; the server's answer to `initialize` is what gets sent after.
pub const MCP_PROTOCOL_VERSION: &str = "2025-11-25";

pub struct McpClient {
    http: Arc<dyn HttpTransport>,
    endpoint: String,
    bearer: Option<String>,
    session_id: Option<String>,
    protocol: Option<String>,
    next_id: u64,
    deadline: Instant,
}

impl McpClient {
    pub fn new(
        http: Arc<dyn HttpTransport>,
        endpoint: impl Into<String>,
        bearer: Option<String>,
        deadline: Instant,
    ) -> Self {
        Self {
            http,
            endpoint: endpoint.into(),
            bearer,
            session_id: None,
            protocol: None,
            next_id: 1,
            deadline,
        }
    }

    fn timeout(&self) -> ConnectorResult<Duration> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            Err(ConnectorError::Timeout)
        } else {
            Ok(left)
        }
    }

    fn post(
        &mut self,
        body: &Value,
        method: &str,
        name: Option<&str>,
    ) -> ConnectorResult<HttpResponse> {
        let mut headers = vec![
            ("Content-Type".to_string(), "application/json".to_string()),
            (
                "Accept".to_string(),
                "application/json, text/event-stream".to_string(),
            ),
            ("Mcp-Method".to_string(), method.to_string()),
        ];
        if let Some(n) = name {
            headers.push(("Mcp-Name".to_string(), n.to_string()));
        }
        if let Some(t) = &self.bearer {
            headers.push(("Authorization".to_string(), format!("Bearer {t}")));
        }
        if let Some(s) = &self.session_id {
            headers.push(("Mcp-Session-Id".to_string(), s.clone()));
        }
        if let Some(p) = &self.protocol {
            headers.push(("MCP-Protocol-Version".to_string(), p.clone()));
        }
        let resp = self.http.send(&HttpRequest {
            method: "POST",
            url: self.endpoint.clone(),
            headers,
            body: Some(body.to_string()),
            timeout: self.timeout()?,
        })?;
        if let Some(sid) = resp.header("Mcp-Session-Id") {
            self.session_id = Some(sid.to_string());
        }
        check_status(&resp)?;
        Ok(resp)
    }

    fn rpc(&mut self, method: &str, params: Value, name: Option<&str>) -> ConnectorResult<Value> {
        let id = self.next_id;
        self.next_id += 1;
        let body = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let resp = self.post(&body, method, name)?;
        let msg = parse_rpc_reply(&resp, id)?;
        if let Some(err) = msg.get("error") {
            let text = err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("MCP error")
                .to_string();
            return Err(classify_text_error(&text));
        }
        Ok(msg.get("result").cloned().unwrap_or(Value::Null))
    }

    pub fn initialize(&mut self) -> ConnectorResult<Value> {
        let result = self.rpc(
            "initialize",
            json!({
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": { "name": "fuli", "version": env!("CARGO_PKG_VERSION") }
            }),
            None,
        )?;
        self.protocol = Some(
            result
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(MCP_PROTOCOL_VERSION)
                .to_string(),
        );
        let note = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
        self.post(&note, "notifications/initialized", None)?;
        Ok(result)
    }

    pub fn list_tools(&mut self) -> ConnectorResult<Vec<String>> {
        let mut names = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..10 {
            let params = match &cursor {
                Some(c) => json!({ "cursor": c }),
                None => json!({}),
            };
            let result = self.rpc("tools/list", params, None)?;
            if let Some(tools) = result.get("tools").and_then(Value::as_array) {
                names.extend(
                    tools
                        .iter()
                        .filter_map(|t| t.get("name").and_then(Value::as_str))
                        .map(str::to_string),
                );
            }
            cursor = result
                .get("nextCursor")
                .and_then(Value::as_str)
                .map(str::to_string);
            if cursor.is_none() {
                break;
            }
        }
        Ok(names)
    }

    pub fn call_tool(&mut self, name: &str, arguments: Value) -> ConnectorResult<Value> {
        let result = self.rpc(
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
            Some(name),
        )?;
        if result.get("isError").and_then(Value::as_bool) == Some(true) {
            return Err(classify_text_error(&tool_text(&result)));
        }
        Ok(result)
    }
}

/// Concatenated `text` content blocks of a tool result.
pub fn tool_text(result: &Value) -> String {
    result
        .get("content")
        .and_then(Value::as_array)
        .map(|blocks| {
            blocks
                .iter()
                .filter_map(|b| b.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

fn check_status(resp: &HttpResponse) -> ConnectorResult<()> {
    match resp.status {
        200..=299 => Ok(()),
        401 | 403 => {
            // Keep the discovery hint (RFC 9728) so the OAuth flow can follow it.
            let hint = resp.header("WWW-Authenticate").unwrap_or("").to_string();
            Err(ConnectorError::Auth(hint))
        }
        429 => Err(ConnectorError::RateLimited {
            retry_after: resp
                .header("Retry-After")
                .and_then(|v| v.trim().parse::<u64>().ok())
                .map(Duration::from_secs),
        }),
        404 => Err(ConnectorError::Other("会话过期或地址不对".into())),
        500..=599 => Err(ConnectorError::Offline(format!(
            "服务暂时不可用 ({})",
            resp.status
        ))),
        s => Err(ConnectorError::Other(format!("意外的响应 ({s})"))),
    }
}

fn classify_text_error(text: &str) -> ConnectorError {
    let l = text.to_lowercase();
    if [
        "unauthorized",
        "invalid_token",
        "token expired",
        "401",
        "permission denied",
        "未授权",
        "登录",
    ]
    .iter()
    .any(|k| l.contains(k))
    {
        ConnectorError::Auth(String::new())
    } else if l.contains("rate limit") || l.contains("429") || l.contains("too many") {
        ConnectorError::RateLimited { retry_after: None }
    } else {
        ConnectorError::Other(text.chars().take(200).collect())
    }
}

/// The JSON-RPC message answering `id`, from a JSON body or an SSE stream.
fn parse_rpc_reply(resp: &HttpResponse, id: u64) -> ConnectorResult<Value> {
    let is_sse = resp
        .header("Content-Type")
        .is_some_and(|c| c.contains("text/event-stream"));
    let candidates: Vec<Value> = if is_sse {
        sse_data(&resp.body)
            .iter()
            .filter_map(|d| serde_json::from_str(d).ok())
            .collect()
    } else {
        match serde_json::from_str::<Value>(&resp.body) {
            Ok(Value::Array(batch)) => batch,
            Ok(v) => vec![v],
            Err(_) => vec![],
        }
    };
    candidates
        .into_iter()
        .find(|m| m.get("id").and_then(Value::as_u64) == Some(id))
        .ok_or_else(|| ConnectorError::Other("MCP 服务没有返回结果".into()))
}

/// `data:` payloads of each SSE event (multi-line data joined with `\n`).
pub(crate) fn sse_data(body: &str) -> Vec<String> {
    let mut events = Vec::new();
    let mut cur: Vec<&str> = Vec::new();
    for line in body.lines() {
        if line.is_empty() {
            if !cur.is_empty() {
                events.push(cur.join("\n"));
                cur.clear();
            }
        } else if let Some(d) = line.strip_prefix("data:") {
            cur.push(d.strip_prefix(' ').unwrap_or(d));
        }
    }
    if !cur.is_empty() {
        events.push(cur.join("\n"));
    }
    events
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::mock::ScriptedTransport;

    fn client(t: Arc<ScriptedTransport>) -> McpClient {
        McpClient::new(
            t,
            "https://mcp.example.com/mcp",
            Some("tok".into()),
            Instant::now() + Duration::from_secs(5),
        )
    }

    #[test]
    fn handshake_keeps_session_and_negotiated_version_then_reads_sse() {
        let t = Arc::new(ScriptedTransport::default());
        t.push_json(
            200,
            json!({"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2026-07-28","capabilities":{}}}),
            &[("Mcp-Session-Id", "s-1")],
        );
        t.push_raw(202, "", &[]);
        t.push_raw(
            200,
            "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"tools\":[{\"name\":\"search-doc\"}],\"nextCursor\":\"c2\"}}\n\n",
            &[("Content-Type", "text/event-stream")],
        );
        t.push_json(
            200,
            json!({"jsonrpc":"2.0","id":3,"result":{"tools":[{"name":"fetch-doc"}]}}),
            &[],
        );
        let mut c = client(t.clone());
        c.initialize().unwrap();
        assert_eq!(c.list_tools().unwrap(), vec!["search-doc", "fetch-doc"]);
        let seen = t.seen.lock().unwrap();
        assert_eq!(seen[0].header("Authorization"), Some("Bearer tok"));
        assert_eq!(seen[0].header("MCP-Protocol-Version"), None);
        assert_eq!(seen[1].header("Mcp-Session-Id"), Some("s-1"));
        assert_eq!(seen[2].header("MCP-Protocol-Version"), Some("2026-07-28"));
        assert_eq!(seen[2].header("Mcp-Method"), Some("tools/list"));
        assert!(
            seen[3]
                .body
                .as_deref()
                .unwrap()
                .contains("\"cursor\":\"c2\"")
        );
    }

    #[test]
    fn statuses_and_tool_errors_map_to_plain_failures() {
        let t = Arc::new(ScriptedTransport::default());
        t.push_raw(
            401,
            "",
            &[(
                "WWW-Authenticate",
                "Bearer resource_metadata=\"https://x/.well-known/oauth-protected-resource\"",
            )],
        );
        let err = client(t.clone()).initialize().unwrap_err();
        assert!(matches!(err, ConnectorError::Auth(ref h) if h.contains("resource_metadata")));

        t.push_raw(429, "", &[("Retry-After", "7")]);
        let err = client(t.clone()).initialize().unwrap_err();
        assert_eq!(
            err,
            ConnectorError::RateLimited {
                retry_after: Some(Duration::from_secs(7))
            }
        );

        t.push_json(
            200,
            json!({"jsonrpc":"2.0","id":1,"result":{"isError":true,"content":[{"type":"text","text":"user token expired"}]}}),
            &[],
        );
        let err = client(t).call_tool("search-doc", json!({})).unwrap_err();
        assert!(matches!(err, ConnectorError::Auth(_)));
    }

    #[test]
    fn expired_deadline_is_a_timeout_without_a_request() {
        let t = Arc::new(ScriptedTransport::default());
        let mut c = McpClient::new(t.clone(), "https://x/mcp", None, Instant::now());
        assert_eq!(c.initialize().unwrap_err(), ConnectorError::Timeout);
        assert!(t.seen.lock().unwrap().is_empty());
    }
}
