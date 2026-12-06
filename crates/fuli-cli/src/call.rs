//! `fuli call <tool> [json]`: one tool call from the command line, the same call a client
//! makes over MCP, marked as coming from the command line.

use std::io::{self, Write};

use fuli_ipc::tools::{SOURCE_CLI, is_known_tool};
use fuli_ipc::{Caller, IpcRequest, IpcResponse, TraceCtx};
use serde_json::Value;

use crate::daemon_link::Daemon;
use crate::strings::Strings;

pub fn run(
    strings: &Strings,
    tool: &str,
    arguments: Value,
    caller: Caller,
    daemon: &dyn Daemon,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    if !is_known_tool(tool) {
        let _ = writeln!(err, "{}", strings.unknown_tool(tool));
        return 2;
    }
    let request = IpcRequest::Tool {
        tool: tool.to_string(),
        arguments,
        caller,
        trace: TraceCtx::from_env(),
        source: SOURCE_CLI.to_string(),
    };
    let (code, text) = match daemon.send(&request) {
        Ok(IpcResponse::Json { data, .. }) => {
            let pretty = serde_json::to_string_pretty(&data).unwrap_or_else(|_| data.to_string());
            let _ = writeln!(out, "{pretty}");
            return 0;
        }
        Ok(IpcResponse::Error { code, message }) => (1, format!("{code}: {message}")),
        Ok(_) => (1, strings.unexpected_reply()),
        Err(e) if e.kind() == io::ErrorKind::NotConnected => (1, strings.not_running()),
        Err(e) => (1, strings.no_answer(&e.to_string())),
    };
    let _ = writeln!(err, "{text}");
    code
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::daemon_link::testing::FakeDaemon;
    use fuli_domain::lang::Lang;

    fn caller() -> Caller {
        Caller {
            client: "cli".into(),
            session_id: None,
            session_hint: None,
            cwd: "/work/demo".into(),
            fuli_internal: false,
        }
    }

    fn call(daemon: &FakeDaemon, tool: &str) -> (i32, String, String) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run(
            &Strings::new(Lang::En),
            tool,
            json!({"action": "list"}),
            caller(),
            daemon,
            &mut out,
            &mut err,
        );
        (
            code,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    }

    #[test]
    fn an_answer_is_printed_pretty_and_marked_as_from_the_command_line() {
        let daemon = FakeDaemon::answering(|| {
            Ok(IpcResponse::Json {
                elapsed_us: 1,
                data: json!({"rows": []}),
            })
        });
        let (code, out, err) = call(&daemon, "fuli_board");
        assert_eq!((code, err.as_str()), (0, ""));
        assert_eq!(out, "{\n  \"rows\": []\n}\n");
        let IpcRequest::Tool { source, caller, .. } = &daemon.seen.borrow()[0] else {
            panic!()
        };
        assert_eq!(source, SOURCE_CLI);
        assert_eq!(caller.client, "cli");
    }

    #[test]
    fn errors_exit_with_one_and_unknown_tools_with_two() {
        let daemon = FakeDaemon::answering(|| {
            Ok(IpcResponse::Error {
                code: "bad_args".into(),
                message: "action is required".into(),
            })
        });
        assert_eq!(
            call(&daemon, "fuli_board"),
            (1, String::new(), "bad_args: action is required\n".into())
        );
        let down = FakeDaemon::answering(|| Err(io::Error::new(io::ErrorKind::NotConnected, "x")));
        let (code, _, err) = call(&down, "fuli_board");
        assert_eq!(code, 1);
        assert!(err.contains("fuli start"));
        let (code, _, err) = call(&FakeDaemon::untouchable(), "fuli_nope");
        assert_eq!(code, 2);
        assert!(err.contains("fuli_nope"));
    }
}
