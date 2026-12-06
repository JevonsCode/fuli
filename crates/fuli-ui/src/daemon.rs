//! The one place the window talks to the background service. Everything the window shows
//! or changes is a tool call over the pipe, the same calls a bot makes; the window never
//! opens the database. Calls block, so pages run them on the background executor
//! (see `ui.rs`).

use std::sync::Arc;

use fuli_ipc::tools::{SOURCE_UI, TOOL_BOARD, TOOL_MANAGE, TOOL_RECALL, TOOL_SAVE};
use fuli_ipc::{Caller, IpcRequest, IpcResponse, TraceCtx, send_request};
use fuli_ui_kit::Locale;
use serde_json::{Value, json};

/// Why a call did not work: the service's code and message, or `unreachable` when the
/// pipe could not be used at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiError {
    pub code: String,
    pub message: String,
}

const UNREACHABLE: &str = "unreachable";

impl UiError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }

    pub fn unreachable(message: impl Into<String>) -> Self {
        Self::new(UNREACHABLE, message)
    }

    /// The service is not there: the whole window shows the calm offline state.
    pub fn is_unreachable(&self) -> bool {
        self.code == UNREACHABLE
    }

    /// A plain sentence for the person, with the service's own words after it.
    pub fn plain(&self, l: Locale) -> String {
        let sentence = match self.code.as_str() {
            "invalid" => l.s("error.invalid"),
            "not_found" => l.s("error.not_found"),
            "not_allowed" => l.s("error.not_allowed"),
            "internal" => l.s("error.internal"),
            UNREACHABLE => l.s("error.unreachable"),
            _ => l.s("error.other"),
        };
        match self.message.trim() {
            "" => sentence.to_string(),
            said => l.f(
                "error.with_detail",
                &[("sentence", &sentence), ("detail", &said)],
            ),
        }
    }
}

/// Something that answers tool calls. The pipe in the real window; a fake in tests.
pub trait Service: Send + Sync + 'static {
    fn call(&self, tool: &str, arguments: Value) -> Result<Value, UiError>;
    /// Tells the service the window is going away.
    fn closing(&self);
}

/// The background service over its local pipe.
pub struct Pipe {
    endpoint: String,
}

impl Pipe {
    pub fn new(endpoint: impl Into<String>) -> Self {
        Self {
            endpoint: endpoint.into(),
        }
    }
}

impl Service for Pipe {
    fn call(&self, tool: &str, arguments: Value) -> Result<Value, UiError> {
        let request = IpcRequest::Tool {
            tool: tool.to_string(),
            arguments,
            caller: Caller {
                client: "ui".into(),
                session_id: None,
                session_hint: None,
                cwd: String::new(),
                fuli_internal: false,
            },
            trace: TraceCtx::default(),
            source: SOURCE_UI.into(),
        };
        match send_request(&self.endpoint, &request) {
            Ok(IpcResponse::Json { data, .. }) => Ok(data),
            Ok(IpcResponse::Error { code, message }) => Err(UiError::new(code, message)),
            Ok(other) => Err(UiError::new(
                "internal",
                format!("unexpected answer {other:?}"),
            )),
            Err(err) => Err(UiError::unreachable(err.to_string())),
        }
    }

    fn closing(&self) {
        // Best effort: the window closes either way.
        let _ = send_request(
            &self.endpoint,
            &IpcRequest::NotifyUiClosing { grace_secs: 0 },
        );
    }
}

/// A cheap handle on the service with one typed helper per kind of call.
#[derive(Clone)]
pub struct Daemon(Arc<dyn Service>);

impl Daemon {
    pub fn new(service: impl Service) -> Self {
        Self(Arc::new(service))
    }

    pub fn closing(&self) {
        self.0.closing();
    }

    /// `fuli_manage` with one action.
    pub fn manage(&self, action: &str, args: Value) -> Result<Value, UiError> {
        self.0
            .call(TOOL_MANAGE, json!({ "action": action, "args": args }))
    }

    /// Every project's open work (and finished work when asked).
    pub fn board(&self, include_done: bool) -> Result<Value, UiError> {
        self.0.call(
            TOOL_BOARD,
            json!({ "action": "list", "all_projects": true, "full": true, "include_done": include_done, "limit": 200 }),
        )
    }

    /// One piece of memory in full.
    pub fn read_one(&self, id: &str, kind: Option<&str>) -> Result<Value, UiError> {
        let mut args = json!({ "id": id });
        if let Some(kind) = kind {
            args["kinds"] = json!([kind]);
        }
        self.0.call(TOOL_RECALL, args)
    }

    /// A search over knowledge with the window's reach (every project unless one is named).
    pub fn search_knowledge(&self, query: &str, project: Option<&str>) -> Result<Value, UiError> {
        let mut args = json!({ "query": query, "kinds": ["knowledge"], "limit": 30 });
        if let Some(project) = project {
            args["project"] = json!(project);
        }
        self.0.call(TOOL_RECALL, args)
    }

    /// Keeps something new. From the window it takes effect at once.
    pub fn save(&self, args: Value) -> Result<Value, UiError> {
        self.0.call(TOOL_SAVE, args)
    }
}

/// A list inside an answer, empty when it is missing.
pub fn list<'a>(data: &'a Value, field: &str) -> &'a [Value] {
    data.get(field)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

/// A text field of an answer, empty when it is missing or not text.
pub fn text<'a>(data: &'a Value, field: &str) -> &'a str {
    data.get(field).and_then(Value::as_str).unwrap_or("").trim()
}

/// A count field of an answer, 0 when missing.
pub fn count(data: &Value, field: &str) -> u64 {
    data.get(field).and_then(Value::as_u64).unwrap_or(0)
}

/// A yes/no field of an answer, false when missing.
pub fn flag(data: &Value, field: &str) -> bool {
    data.get(field).and_then(Value::as_bool).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_error_code_becomes_a_plain_sentence_with_the_services_words_after_it() {
        for l in Locale::ALL {
            let mut seen = Vec::new();
            for code in [
                "invalid",
                "not_found",
                "not_allowed",
                "internal",
                UNREACHABLE,
                "strange",
            ] {
                let plain = UiError::new(code, "").plain(l);
                assert!(!plain.contains(code), "{plain} shows the code {code}");
                assert!(!plain.is_empty());
                seen.push(plain);
            }
            seen.dedup();
            assert_eq!(seen.len(), 6, "every code has its own sentence");
            let with = UiError::new("not_found", "there is no bot named Ada").plain(l);
            assert!(with.contains("there is no bot named Ada"));
            assert!(with.starts_with(&UiError::new("not_found", "").plain(l)));
        }
    }

    #[test]
    fn a_missing_pipe_is_unreachable_and_nothing_else_is() {
        let pipe = Pipe::new(format!("fuli-ui-test-none-{}", std::process::id()));
        let err = pipe
            .call(TOOL_MANAGE, json!({"action": "overview"}))
            .unwrap_err();
        assert!(err.is_unreachable());
        assert!(!UiError::new("internal", "x").is_unreachable());
    }

    #[test]
    fn answer_fields_read_safely_when_missing() {
        let data = json!({"rows": [1, 2], "name": " Shop ", "n": 3, "on": true});
        assert_eq!(list(&data, "rows").len(), 2);
        assert!(list(&data, "nope").is_empty());
        assert_eq!(text(&data, "name"), "Shop");
        assert_eq!(text(&data, "n"), "");
        assert_eq!(count(&data, "n"), 3);
        assert!(flag(&data, "on") && !flag(&data, "nope"));
    }
}
