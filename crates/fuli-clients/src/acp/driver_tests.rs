//! The ACP driver against recorded sessions (OpenCode, Kiro, Cursor on macOS).

use serde_json::Value;

use super::driver::Phase;
use super::*;
use crate::live::testkit::{has_tool_step, replay};
use crate::live::{Answer, AskSubject, BlockReason, Driver, LiveEvent, LiveState, OptionKind, Out};
use crate::policy::{Refused, ToolKind};

const OPENCODE_FIX: &str = include_str!("../../tests/fixtures/opencode_acp_read_only.txt");
const KIRO_FIX: &str = include_str!("../../tests/fixtures/kiro_acp_permission.txt");
const CURSOR_FIX: &str = include_str!("../../tests/fixtures/cursor_acp_auth.txt");

fn driver(allow_write: bool) -> AcpDriver {
    AcpDriver::new(
        AcpPolicy {
            allow_write,
            cwd: "/w".into(),
            login_command: Some("log in".into()),
            ..Default::default()
        },
        "p".into(),
    )
}

#[test]
fn opencode_read_only_rejects_the_recorded_write_through_acp() {
    let mut d = driver(false);
    let (writes, t) = replay(&mut d, OPENCODE_FIX, |_| {
        panic!("read-only never asks for edits")
    });
    let reject = r#"{"id":0,"jsonrpc":"2.0","result":{"outcome":{"optionId":"reject","outcome":"selected"}}}"#;
    let got: Vec<Value> = writes
        .iter()
        .map(|w| serde_json::from_str(w).unwrap())
        .collect();
    assert!(
        got.contains(&serde_json::from_str(reject).unwrap()),
        "{writes:?}"
    );
    assert_eq!(t.denied, vec![Refused::EditFiles]);
    assert_eq!(
        t.session_id.as_deref(),
        Some("ses_dda90a90effeawDZ2yYsONeld4")
    );
    assert!(t.files.iter().any(|f| f.ends_with("note.txt")));
    // It stopped (cancelled) with no text: settles, never "working".
    assert_ne!(t.state, LiveState::Working);
}

#[test]
fn kiro_string_request_ids_are_echoed_and_kind_comes_from_the_earlier_tool_call() {
    let mut d = driver(false);
    let (writes, t) = replay(&mut d, KIRO_FIX, |_| {
        panic!("read-only never asks for edits")
    });
    assert!(
        writes.iter().any(
            |w| w.contains(r#""id":"b725461f-d210-4142-ab42-d714f6e2cd6f""#)
                && w.contains("reject_once")
        ),
        "{writes:?}"
    );
    assert_eq!(t.denied, vec![Refused::EditFiles]);
    assert_eq!(t.state, LiveState::Done);
    assert!(t.answer.as_deref().unwrap_or("").contains("file"));
    assert!(
        t.steps
            .iter()
            .any(|s| matches!(s, crate::live::Step::Tool { .. }))
    );
}

#[test]
fn with_writes_allowed_edits_go_ahead_and_commands_are_asked() {
    let mut d = driver(true);
    let (writes, _) = replay(&mut d, KIRO_FIX, |_| panic!("edits go ahead"));
    assert!(
        writes
            .iter()
            .any(|w| w.contains(r#""optionId":"allow_once""#))
    );

    let mut d = driver(true);
    d.phase = Phase::Prompt;
    let req = r#"{"jsonrpc":"2.0","id":9,"method":"session/request_permission","params":{"sessionId":"s","toolCall":{"toolCallId":"t1","title":"cargo test","kind":"execute","rawInput":{"command":"cargo test"}},"options":[{"optionId":"y","name":"Yes","kind":"allow_once"},{"optionId":"n","name":"No","kind":"reject_once"}]}}"#;
    let outs = d.line(req);
    let Some(Out::Event(LiveEvent::Ask(a))) = outs.first() else {
        panic!("{outs:?}")
    };
    assert_eq!(
        a.subject,
        AskSubject::RunCommand {
            command: "cargo test".into()
        }
    );
    assert_eq!(
        a.options.iter().map(|o| o.kind).collect::<Vec<_>>(),
        [OptionKind::AllowOnce, OptionKind::RejectOnce]
    );
    assert_eq!(a.options[0].name, "Yes");
    let back = d.answer(&a.id, &Answer::Choose("y".into()));
    assert!(
        matches!(&back[0], Out::Write(w) if w.contains(r#""optionId":"y""#) && w.contains(r#""id":9"#))
    );
}

#[test]
fn cursor_without_login_is_blocked_on_login() {
    let mut d = driver(false);
    let (_, t) = replay(&mut d, CURSOR_FIX, |_| Answer::Cancel);
    assert_eq!(
        (t.state, t.blocked_on),
        (LiveState::Blocked, Some(BlockReason::Auth))
    );
    assert_eq!(t.login_command.as_deref(), Some("log in"));
}

#[test]
fn resume_loads_the_session_and_ignores_replayed_history() {
    let mut d = AcpDriver::new(
        AcpPolicy {
            resume: Some("ses_1".into()),
            cwd: "/w".into(),
            ..Default::default()
        },
        "p".into(),
    );
    d.start();
    let outs = d.line(
        r#"{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}"#,
    );
    assert!(matches!(&outs[0], Out::Write(w) if w.contains("session/load") && w.contains("ses_1")));
    let replayed = d.line(
        r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses_1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"old"}}}}"#,
    );
    assert!(replayed.is_empty());
    let outs = d.line(r#"{"jsonrpc":"2.0","id":1,"result":null}"#);
    assert!(outs.iter().any(
        |o| matches!(o, Out::Write(w) if w.contains("session/prompt") && w.contains("ses_1"))
    ));
}

#[test]
fn a_failed_load_starts_a_new_session_and_tool_steps_carry_commands() {
    let mut d = AcpDriver::new(
        AcpPolicy {
            resume: Some("gone".into()),
            cwd: "/w".into(),
            ..Default::default()
        },
        "p".into(),
    );
    d.start();
    d.line(r#"{"jsonrpc":"2.0","id":0,"result":{"agentCapabilities":{"loadSession":true}}}"#);
    let outs = d.line(r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32002,"message":"not found"}}"#);
    assert!(matches!(&outs[0], Out::Write(w) if w.contains("session/new")));
    d.line(r#"{"jsonrpc":"2.0","id":1,"result":{"sessionId":"s2"}}"#);
    let mut t = crate::live::LiveTracker::default();
    for o in d.line(
        r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s2","update":{"sessionUpdate":"tool_call","toolCallId":"c1","title":"Run","kind":"execute","rawInput":{"command":"ls -la"}}}}"#,
    ) {
        if let Out::Event(e) = o {
            t.apply(&e);
        }
    }
    assert!(has_tool_step(&t, ToolKind::Execute, "ls -la"));
    // Unknown agent requests are refused instead of hanging the run.
    let outs = d.line(r#"{"jsonrpc":"2.0","id":"x","method":"fs/read_text_file","params":{}}"#);
    assert!(matches!(&outs[0], Out::Write(w) if w.contains("-32601")));
}
