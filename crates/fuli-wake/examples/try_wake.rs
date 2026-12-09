//! Wakes a real client twice by hand: a new conversation with one sentence, then the same
//! conversation again by its id. Says whether each worked, in one line each.
//!
//! `cargo run -p fuli-wake --example try_wake -- <client> <folder> [write|tools]`
//!
//! With `write` the bot is woken with write access, which continues the conversation itself
//! where a read-only wake continues a copy of it. With `tools` it is one look-only wake that
//! says whether the woken conversation has FULI's own tools.
//!
//! It spends a little of that client's quota, so it is run by hand, never by the test suite.

use std::path::PathBuf;
use std::time::Duration;

use fuli_domain::{BotPermissions, MessageKind};
use fuli_wake::{WakeError, WakeMessage, WakeOutcome, WakeRequest, wake_in_client};

fn main() {
    let mut args = std::env::args().skip(1);
    let (Some(client), Some(folder)) = (args.next(), args.next()) else {
        eprintln!("usage: try_wake <client> <folder> [write]");
        std::process::exit(2);
    };
    let mode = args.next();
    let read_only = mode.as_deref() != Some("write");
    let word = format!("tea{}", std::process::id());
    let ask = |session: Option<String>, body: String| WakeRequest {
        bot_name: "Mira".into(),
        bot_duty: "Answers FULI's self-checks.".into(),
        permissions: BotPermissions {
            read_only,
            ..BotPermissions::default()
        },
        client_id: client.clone(),
        client_session_id: session,
        workdir: PathBuf::from(&folder),
        message: WakeMessage {
            id: "try-wake".into(),
            from: "FULI".into(),
            kind: MessageKind::Ask,
            body,
        },
        project: None,
        reply_lang: "English".into(),
        extra_env: Vec::new(),
        timeout: Duration::from_secs(180),
        config_home: None,
        stop: None,
    };

    if mode.as_deref() == Some("tools") {
        let run = wake_in_client(
            &ask(
                None,
                concat!(
"Self-check, change nothing. If you have a tool named fuli_start (it may be shown ",
"with a prefix such as mcp__fuli-next__), call it once and then answer with only the ",
"word HASTOOLS. If you have no such tool, answer with only the word NOTOOLS."
)
                    .into(),
            ),
            &mut |_| {},
        );
        report("tools", &run, "HASTOOLS");
        return;
    }

    let first = wake_in_client(
        &ask(
            None,
            format!(
                "Self-check, change nothing. Remember the word {word} and answer with only that word."
            ),
        ),
        &mut |_| {},
    );
    let session = report("new", &first, &word);
    let Some(session) = session else {
        println!("again: skipped, the first run gave no conversation id");
        return;
    };
    let second = wake_in_client(
        &ask(
            Some(session),
            "Which word did I ask you to remember a moment ago? Answer with only that word.".into(),
        ),
        &mut |_| {},
    );
    report("again", &second, &word);
}

/// Prints one line for a run and returns its conversation id.
fn report(label: &str, run: &Result<WakeOutcome, WakeError>, word: &str) -> Option<String> {
    match run {
        Err(err) => {
            println!("{label}: could not start: {err}");
            None
        }
        Ok(outcome) => {
            let answer: String = outcome.answer.chars().take(160).collect();
            println!(
                "{label}: state={:?} ran=`{}` id={} said_the_word={} answer={answer:?}",
                outcome.state,
                outcome.how_it_ran,
                if outcome.client_session_id.is_some() {
                    "yes"
                } else {
                    "no"
                },
                outcome.answer.contains(word),
            );
            outcome.client_session_id.clone()
        }
    }
}
