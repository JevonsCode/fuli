//! A fake client for wake tests. No real client is ever started: the "client" is this test
//! binary started again with a scenario in its environment, so the tests run the same on every
//! platform and go through the real process handling in `fuli_clients::live_run`.
//!
//! Its protocol is a few text lines: `FAKE session <id>`, `FAKE ask <id> <kind> <detail>`,
//! `FAKE answer <text>` on stdout; `<ask id> <choice>` back on stdin.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use fuli_clients::live::{
    Answer, Ask, AskOption, AskSubject, BlockReason, Driver, Launch, LaunchRequest, LiveEvent,
    OptionKind, Out, ProviderAdapter,
};
use fuli_clients::policy::ToolKind;

/// Name of the test that runs the fake client when [`SCENARIO_ENV`] is set.
pub const ENTRY_TEST: &str = "fake_client_entry";
const SCENARIO_ENV: &str = "FULI_WAKE_TEST_SCENARIO";
const DIR_ENV: &str = "FULI_WAKE_TEST_DIR";
pub const LOGIN_COMMAND: &str = "fake-client login";
pub const HEARTBEAT: &str = "heartbeat";

/// Starts this test binary as the fake client and remembers the request it was given.
pub struct FakeClient {
    pub scenario: &'static str,
    pub dir: PathBuf,
    pub seen: Mutex<Option<LaunchRequest>>,
}

impl FakeClient {
    pub fn new(scenario: &'static str, dir: &Path) -> Self {
        Self {
            scenario,
            dir: dir.to_path_buf(),
            seen: Mutex::new(None),
        }
    }

    pub fn seen(&self) -> LaunchRequest {
        self.seen.lock().unwrap().clone().expect("launched")
    }
}

impl ProviderAdapter for FakeClient {
    fn launch(&self, req: &LaunchRequest) -> Launch {
        *self.seen.lock().unwrap() = Some(req.clone());
        Launch {
            program: std::env::current_exe().unwrap().display().to_string(),
            args: [
                ENTRY_TEST,
                "--exact",
                "--nocapture",
                "--test-threads=1",
                "-q",
            ]
            .map(String::from)
            .to_vec(),
            env: vec![
                (SCENARIO_ENV.into(), self.scenario.into()),
                (DIR_ENV.into(), self.dir.display().to_string()),
                // An adapter that marks its child internal must not get its way for a wake.
                (fuli_domain::FULI_INTERNAL_ENV.into(), "1".into()),
            ],
            display: "fake-client --headless".into(),
            driver: Box::new(FakeDriver),
            login_command: Some(LOGIN_COMMAND.into()),
            fallback: None,
        }
    }
}

struct FakeDriver;

impl Driver for FakeDriver {
    fn line(&mut self, line: &str) -> Vec<Out> {
        // The test harness prints its own lines too; only ours count.
        let Some(rest) = line.trim_end().strip_prefix("FAKE ") else {
            return Vec::new();
        };
        let (cmd, arg) = rest.split_once(' ').unwrap_or((rest, ""));
        match cmd {
            "session" => vec![Out::Event(LiveEvent::Session(arg.into()))],
            "answer" => vec![
                Out::Event(LiveEvent::Answer(arg.replace("\\n", "\n"))),
                Out::Finish,
            ],
            "ask" => {
                let mut parts = arg.splitn(3, ' ');
                let id = parts.next().unwrap_or("").to_string();
                let kind = parts.next().unwrap_or("");
                let detail = parts.next().unwrap_or("").to_string();
                vec![Out::Event(LiveEvent::Ask(fake_ask(id, kind, detail)))]
            }
            _ => Vec::new(),
        }
    }

    fn answer(&mut self, ask_id: &str, answer: &Answer) -> Vec<Out> {
        let choice = match answer {
            Answer::Choose(id) => id.clone(),
            Answer::Reply(_) => "reply".into(),
            Answer::Cancel => "cancel".into(),
        };
        vec![
            Out::Write(format!("{ask_id} {choice}")),
            Out::Event(LiveEvent::AskDone(ask_id.into())),
        ]
    }
}

fn fake_ask(id: String, kind: &str, detail: String) -> Ask {
    let (reason, subject) = match kind {
        "execute" => (
            BlockReason::Permission,
            AskSubject::RunCommand { command: detail },
        ),
        "tool" => (
            BlockReason::Permission,
            AskSubject::UseTool { name: detail },
        ),
        "question" => (BlockReason::Question, AskSubject::Question),
        other => (
            BlockReason::Permission,
            AskSubject::Action {
                tool: ToolKind::parse(other),
                title: None,
            },
        ),
    };
    let opt = |id: &str, kind, allow| AskOption {
        id: id.into(),
        kind,
        name: id.into(),
        allow,
    };
    let options = if reason == BlockReason::Question {
        Vec::new()
    } else {
        vec![
            opt("always", OptionKind::AllowAlways, true),
            opt("allow", OptionKind::AllowOnce, true),
            opt("deny", OptionKind::RejectOnce, false),
        ]
    };
    Ask {
        id,
        reason,
        subject,
        detail: None,
        options,
        questions: Vec::new(),
    }
}

/// The fake client's own body. Returns at once in the normal test run; in a child started by
/// [`FakeClient`] it plays its scenario and exits the process.
pub fn run_if_asked() {
    let Ok(scenario) = std::env::var(SCENARIO_ENV) else {
        return;
    };
    let dir = PathBuf::from(std::env::var(DIR_ENV).unwrap_or_default());
    match scenario.as_str() {
        "answer" => {
            say("FAKE session fake-session-1");
            let var = |k: &str| std::env::var(k).unwrap_or_else(|_| "unset".into());
            let cwd = std::env::current_dir().unwrap();
            let leaf = cwd.file_name().unwrap().to_string_lossy();
            say(&format!(
                "FAKE answer   trace={} parent={} internal={} cwd={leaf}   ",
                var("FULI_TRACE_ID"),
                var("FULI_PARENT_CALL"),
                var(fuli_domain::FULI_INTERNAL_ENV),
            ));
        }
        "asks" => {
            say("FAKE session fake-session-2");
            let mut replies = Vec::new();
            for ask in [
                "a1 execute cargo test",
                "a2 fetch",
                "a3 question",
                "a4 tool docs · search",
            ] {
                say(&format!("FAKE ask {ask}"));
                replies.push(read_reply());
            }
            say(&format!("FAKE answer {}", replies.join("|")));
        }
        "hang" => {
            say("FAKE session fake-session-3");
            for i in 0..600u32 {
                let _ = std::fs::write(dir.join(HEARTBEAT), i.to_string());
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        "login" => {
            let mut err = std::io::stderr().lock();
            let _ = writeln!(err, "Error: Not logged in");
            let _ = err.flush();
            std::process::exit(1);
        }
        _ => {}
    }
    std::process::exit(0);
}

/// Writes straight to stdout so the test harness cannot capture it.
fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

fn read_reply() -> String {
    let mut line = String::new();
    let _ = std::io::stdin().lock().read_line(&mut line);
    line.trim().to_string()
}
