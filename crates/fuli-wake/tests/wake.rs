//! Waking a bot end to end against a fake client (see `fake_client`). Synthetic data only;
//! every temp folder is named `fuli-wake-test-…` and removed afterwards.

mod fake_client;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use fake_client::{FakeClient, HEARTBEAT, LOGIN_COMMAND};
use fuli_domain::{BotPermissions, MessageKind};
use fuli_wake::{
    LiveEvent, WakeError, WakeMessage, WakeProject, WakeRequest, WakeState, wake, wake_in_client,
};

/// Plays the fake client when this binary was started as one; a no-op otherwise.
#[test]
fn fake_client_entry() {
    fake_client::run_if_asked();
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "fuli-wake-test-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(dir.join("home")).unwrap();
        std::fs::create_dir_all(dir.join("workspace")).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn request(dir: &Path, permissions: BotPermissions) -> WakeRequest {
    WakeRequest {
        bot_name: "Scout".into(),
        bot_duty: "answers questions about the sample app".into(),
        permissions,
        client_id: "fake".into(),
        client_session_id: Some("earlier-session".into()),
        workdir: dir.join("workspace"),
        message: WakeMessage {
            id: "msg-7".into(),
            from: "Builder".into(),
            kind: MessageKind::Ask,
            body: "Which port does the sample app use?".into(),
        },
        project: Some(WakeProject {
            name: "Sample app".into(),
            description: "a synthetic project".into(),
        }),
        reply_lang: "English".into(),
        extra_env: vec![
            ("FULI_TRACE_ID".into(), "trace-test-1".into()),
            ("FULI_PARENT_CALL".into(), "call-test-2".into()),
        ],
        timeout: Duration::from_secs(60),
        config_home: Some(dir.join("home")),
        stop: None,
    }
}

fn run(client: &FakeClient, req: &WakeRequest) -> (fuli_wake::WakeOutcome, Vec<LiveEvent>) {
    let mut events = Vec::new();
    let outcome = wake(req, client, &mut |e| events.push(e.clone())).expect("wake started");
    (outcome, events)
}

#[test]
fn the_answer_session_and_environment_come_back() {
    let tmp = TempDir::new("answer");
    let client = FakeClient::new("answer", tmp.path());
    let req = request(tmp.path(), BotPermissions::default());
    let (outcome, events) = run(&client, &req);

    assert_eq!(outcome.state, WakeState::Finished, "{outcome:?}");
    // The adapter asked for the internal marker and was overruled; when the test process
    // itself carries one, the child gets it switched off.
    let internal = if std::env::var_os(fuli_domain::FULI_INTERNAL_ENV).is_some() {
        "0"
    } else {
        "unset"
    };
    assert_eq!(
        outcome.answer,
        format!("trace=trace-test-1 parent=call-test-2 internal={internal} cwd=workspace")
    );
    assert_eq!(outcome.client_session_id.as_deref(), Some("fake-session-1"));
    assert_eq!(outcome.how_it_ran, "fake-client --headless");
    assert!(events.contains(&LiveEvent::Session("fake-session-1".into())));

    let seen = client.seen();
    assert!(seen.allow_write);
    assert_eq!(seen.session_id.as_deref(), Some("earlier-session"));
    assert_eq!(seen.config_home, req.config_home);
    assert_eq!(seen.cwd, Some(req.workdir.display().to_string()));
    assert!(seen.prompt.starts_with("You are Scout, a FULI bot."));
    assert!(seen.prompt.contains("Which port does the sample app use?"));
}

#[test]
fn a_read_only_bot_launches_without_write_access() {
    let tmp = TempDir::new("read-only");
    let client = FakeClient::new("answer", tmp.path());
    let req = request(
        tmp.path(),
        BotPermissions {
            read_only: true,
            ..Default::default()
        },
    );
    let (outcome, _) = run(&client, &req);
    assert_eq!(outcome.state, WakeState::Finished);
    assert!(!client.seen().allow_write);
}

#[test]
fn asks_are_answered_by_the_allow_list() {
    let tmp = TempDir::new("asks");
    let client = FakeClient::new("asks", tmp.path());
    let req = request(
        tmp.path(),
        BotPermissions {
            wake_tools: vec!["fetch".into(), "mcp__docs__search".into()],
            ..Default::default()
        },
    );
    let (outcome, events) = run(&client, &req);
    assert_eq!(outcome.state, WakeState::Finished, "{outcome:?}");
    // Not listed: refused once. Listed: allowed once, never "always". Questions: cancelled.
    assert_eq!(outcome.answer, "a1 deny|a2 allow|a3 cancel|a4 allow");
    for id in ["a1", "a2", "a3", "a4"] {
        assert!(events.contains(&LiveEvent::AskDone(id.into())), "{id}");
    }
}

#[test]
fn with_no_allow_list_every_ask_is_refused() {
    let tmp = TempDir::new("asks-default");
    let client = FakeClient::new("asks", tmp.path());
    let (outcome, _) = run(&client, &request(tmp.path(), BotPermissions::default()));
    assert_eq!(outcome.answer, "a1 deny|a2 deny|a3 cancel|a4 deny");
}

#[test]
fn a_timeout_stops_the_client_and_its_process() {
    let tmp = TempDir::new("timeout");
    let client = FakeClient::new("hang", tmp.path());
    let mut req = request(tmp.path(), BotPermissions::default());
    req.timeout = Duration::from_secs(4);
    let t0 = Instant::now();
    let (outcome, _) = run(&client, &req);
    assert!(t0.elapsed() < Duration::from_secs(20));
    assert_eq!(outcome.state, WakeState::TimedOut { after_secs: 4 });
    assert_eq!(outcome.client_session_id.as_deref(), Some("fake-session-3"));
    assert!(matches!(
        outcome.problem(),
        Some(WakeError::TimedOut { secs: 4 })
    ));

    // The fake client wrote a heartbeat every 50 ms while alive; it must have stopped.
    let beat = tmp.path().join(HEARTBEAT);
    let before = std::fs::read_to_string(&beat).expect("the fake client started");
    std::thread::sleep(Duration::from_millis(700));
    let after = std::fs::read_to_string(&beat).unwrap();
    assert_eq!(before, after, "the client is still running");
}

#[test]
fn not_logged_in_surfaces_with_the_login_command() {
    let tmp = TempDir::new("login");
    let client = FakeClient::new("login", tmp.path());
    let (outcome, events) = run(&client, &request(tmp.path(), BotPermissions::default()));
    assert_eq!(
        outcome.state,
        WakeState::NeedsLogin {
            login_command: Some(LOGIN_COMMAND.into())
        }
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, LiveEvent::NeedsLogin { .. }))
    );
    let problem = outcome.problem().unwrap().to_string();
    assert!(
        problem.contains(&format!("run `{LOGIN_COMMAND}`")),
        "{problem}"
    );
}

#[test]
fn a_missing_folder_or_program_is_refused_before_starting() {
    let tmp = TempDir::new("refused");
    let client = FakeClient::new("answer", tmp.path());
    let mut req = request(tmp.path(), BotPermissions::default());
    req.workdir = tmp.path().join("no-such-folder");
    let err = wake(&req, &client, &mut |_| {}).unwrap_err();
    assert!(matches!(err, WakeError::WorkdirMissing { .. }));

    struct Missing;
    impl fuli_clients::ProviderAdapter for Missing {
        fn launch(&self, _: &fuli_clients::LaunchRequest) -> fuli_clients::Launch {
            fuli_clients::Launch {
                program: "fuli-wake-test-no-such-program".into(),
                args: Vec::new(),
                env: Vec::new(),
                display: "missing".into(),
                driver: Box::new(fuli_clients::live_run::PlainText::default()),
                login_command: None,
                fallback: None,
            }
        }
    }
    let req = request(tmp.path(), BotPermissions::default());
    let err = wake(&req, &Missing, &mut |_| {}).unwrap_err();
    assert_eq!(
        err,
        WakeError::NotInstalled {
            client: "fake".into(),
            program: "fuli-wake-test-no-such-program".into()
        }
    );
}

#[test]
fn clients_without_a_wake_are_named_in_the_error() {
    let tmp = TempDir::new("registry");
    let mut req = request(tmp.path(), BotPermissions::default());
    // DSH has no verified way to be woken; nothing is started.
    req.client_id = "dsh".into();
    let err = wake_in_client(&req, &mut |_| {}).unwrap_err();
    assert!(matches!(err, WakeError::CannotWake { .. }), "{err:?}");
    assert!(err.to_string().contains("cannot be woken"));
    req.client_id = "fuli-wake-test-unknown".into();
    let err = wake_in_client(&req, &mut |_| {}).unwrap_err();
    assert!(matches!(err, WakeError::UnknownClient { .. }));
}
