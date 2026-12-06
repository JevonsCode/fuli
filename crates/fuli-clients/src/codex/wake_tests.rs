//! The Codex app-server driver against a recorded session and hand-written lines.

use std::collections::BTreeMap;

use serde_json::Value;

use super::*;
use crate::live::LiveState;
use crate::live::testkit::replay;
use crate::policy::Refused;
use crate::testutil::TempDir;

const APPROVAL: &str = include_str!("../../tests/fixtures/codex_app_server_approval.txt");

#[test]
fn handshake_starts_a_thread_then_a_turn_with_the_prompt() {
    let mut d = CodexDriver::new(&LaunchRequest {
        prompt: "look".into(),
        cwd: Some("/w".into()),
        attachments: vec!["/tmp/a.png".into(), "/tmp/b.md".into()],
        ..Default::default()
    });
    let Out::Write(init) = &d.start()[0] else {
        panic!()
    };
    assert!(init.contains(r#""method":"initialize""#));
    let outs = d.line(r#"{"id":0,"result":{"userAgent":"x"}}"#);
    let writes: Vec<_> = outs
        .iter()
        .filter_map(|o| match o {
            Out::Write(w) => Some(w.clone()),
            _ => None,
        })
        .collect();
    assert!(writes[0].contains("initialized"));
    let t: Value = serde_json::from_str(&writes[1]).unwrap();
    assert_eq!(t["method"], "thread/start");
    assert_eq!(t["params"]["sandbox"], "read-only");
    assert_eq!(t["params"]["cwd"], "/w");
    let outs = d.line(r#"{"id":1,"result":{"thread":{"id":"th-1"}}}"#);
    let Some(Out::Write(turn)) = outs.iter().find(|o| matches!(o, Out::Write(_))) else {
        panic!()
    };
    let turn: Value = serde_json::from_str(turn).unwrap();
    assert_eq!(turn["method"], "turn/start");
    assert_eq!(turn["params"]["threadId"], "th-1");
    assert_eq!(turn["params"]["input"][0]["text"], "look");
    assert_eq!(
        turn["params"]["input"][1]["type"], "localImage",
        "images go as real attachments"
    );
    assert_eq!(turn["params"]["input"].as_array().unwrap().len(), 2);
}

#[test]
fn read_only_resume_forks_and_write_resume_continues_the_thread() {
    let mut ro = CodexDriver::new(&LaunchRequest {
        prompt: "q".into(),
        session_id: Some("th-9".into()),
        ..Default::default()
    });
    ro.phase = Phase::Thread;
    let Out::Write(w) = ro.thread_request() else {
        panic!()
    };
    assert!(w.contains("thread/fork") && w.contains("th-9") && w.contains(r#""ephemeral":true"#));
    // The app-server refuses an ephemeral fork that does not leave the old turns out.
    assert!(w.contains(r#""excludeTurns":true"#));
    let mut rw = CodexDriver::new(&LaunchRequest {
        prompt: "q".into(),
        session_id: Some("th-9".into()),
        allow_write: true,
        ..Default::default()
    });
    rw.phase = Phase::Thread;
    let Out::Write(w) = rw.thread_request() else {
        panic!()
    };
    assert!(w.contains("thread/resume") && w.contains("workspace-write"));
    assert!(!w.contains("excludeTurns"));
}

#[test]
fn recorded_approval_is_shown_to_the_person_and_their_choice_is_sent() {
    let mut d = CodexDriver::new(&LaunchRequest {
        prompt: "write a file".into(),
        allow_write: true,
        ..Default::default()
    });
    let mut asked = Vec::new();
    let (writes, t) = replay(&mut d, APPROVAL, |a| {
        asked.push(a.clone());
        Answer::Choose("decline".into())
    });
    assert_eq!(asked.len(), 1);
    assert!(
        matches!(&asked[0].subject, AskSubject::RunCommand { command } if command.contains("printf")),
        "{:?}",
        asked[0].subject
    );
    assert_eq!(
        asked[0].detail.as_deref(),
        Some("May I write hello.txt in the workspace?")
    );
    assert!(
        writes
            .iter()
            .any(|w| w == r#"{"id":0,"result":{"decision":"decline"}}"#),
        "{writes:?}"
    );
    assert_eq!(
        t.session_id.as_deref(),
        Some("01a2256c-b81d-7073-b9c2-450794f66b10")
    );
    assert_eq!(t.state, LiveState::Done);
    assert!(t.answer.as_deref().unwrap().contains("declined"));
    assert!(t.steps.iter().any(|s| matches!(
        s,
        Step::Tool {
            tool: ToolKind::Execute,
            ..
        }
    )));
}

#[test]
fn read_only_run_declines_writes_without_asking() {
    let mut d = CodexDriver::new(&LaunchRequest {
        prompt: "write a file".into(),
        ..Default::default()
    });
    let (writes, t) = replay(&mut d, APPROVAL, |_| panic!("must not ask in read-only"));
    assert!(writes.iter().any(|w| w.contains(r#""decision":"decline""#)));
    assert_eq!(t.denied, vec![Refused::RunCommands]);
}

#[test]
fn questions_are_answered_by_question_id() {
    let mut d = CodexDriver::new(&LaunchRequest {
        prompt: "q".into(),
        allow_write: true,
        ..Default::default()
    });
    let outs = d.line(
        r#"{"id":5,"method":"item/tool/requestUserInput","params":{"threadId":"t","turnId":"u","itemId":"i","isBlocking":true,"questions":[{"id":"q1","header":"pick","question":"Which library?","options":[{"label":"serde","description":""}]}]}}"#,
    );
    let Some(Out::Event(LiveEvent::Ask(a))) = outs.first() else {
        panic!()
    };
    assert_eq!(a.reason, BlockReason::Question);
    let back = d.answer(
        &a.id,
        &Answer::Reply(BTreeMap::from([("q1".to_string(), "serde".to_string())])),
    );
    let Out::Write(w) = &back[0] else { panic!() };
    assert_eq!(
        w,
        r#"{"id":5,"result":{"answers":{"q1":{"answers":["serde"]}}}}"#
    );
}

#[test]
fn unknown_server_requests_are_refused_instead_of_hanging() {
    let mut d = CodexDriver::new(&LaunchRequest::default());
    let outs = d.line(r#"{"id":"x","method":"item/tool/call","params":{}}"#);
    assert!(matches!(&outs[0], Out::Write(w) if w.contains("-32601")));
}

#[test]
fn read_only_launch_switches_off_the_persons_mcp_servers_from_the_given_home() {
    let cfg = "[mcp_servers.fuli]\ncommand=\"x\"\n[mcp_servers.fuli.env]\n[mcp_servers.my-tool]\n[mcp_servers.fuli-next]\n[profiles.x]";
    assert_eq!(mcp_names_in(cfg), ["fuli", "my-tool", "fuli-next"]);
    let home = TempDir::new("codex-wake");
    std::fs::create_dir_all(home.path().join(".codex")).unwrap();
    std::fs::write(home.path().join(".codex").join("config.toml"), cfg).unwrap();
    let l = Codex.launch(&LaunchRequest {
        prompt: "q".into(),
        config_home: Some(home.path().to_path_buf()),
        ..Default::default()
    });
    assert_eq!(
        l.args,
        [
            "app-server",
            "--disable",
            "hooks",
            "-c",
            "mcp_servers.fuli.enabled=false",
            "-c",
            "mcp_servers.my-tool.enabled=false"
        ]
    );
    let w = Codex.launch(&LaunchRequest {
        prompt: "q".into(),
        allow_write: true,
        config_home: Some(home.path().to_path_buf()),
        ..Default::default()
    });
    assert_eq!(w.args, ["app-server", "--disable", "hooks"]);
}

#[test]
fn a_login_error_blocks_on_login() {
    let mut d = CodexDriver::new(&LaunchRequest::default());
    let outs = d.line(r#"{"id":0,"error":{"message":"401 Unauthorized"}}"#);
    assert_eq!(
        outs[0],
        Out::Event(LiveEvent::NeedsLogin {
            command: Some("codex login".into())
        })
    );
}
