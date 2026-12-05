//! The framing text a woken client receives around the message. Every token of it is paid for
//! on every wake, so it says only what the bot cannot work out by itself: who it is, who wants
//! what, where to work, and how its answer gets back.

use fuli_domain::MessageKind;

use crate::clip::{cut_with_marker, one_line_bytes};
use crate::request::WakeRequest;

/// The framing (everything but the message body) never grows past this many bytes, whatever
/// the names and descriptions it is given.
pub const MAX_FRAMING_BYTES: usize = 900;
/// A longer message body is cut here, with a marker saying how much was left out.
pub const MAX_BODY_CHARS: usize = 8_000;

// Per-field byte limits; together with the fixed text they stay under MAX_FRAMING_BYTES
// (checked by a test with every field at its limit).
const NAME_BYTES: usize = 48;
const DUTY_BYTES: usize = 180;
const PROJECT_BYTES: usize = 48;
const DESCRIPTION_BYTES: usize = 120;
const FROM_BYTES: usize = 48;
const MESSAGE_ID_BYTES: usize = 48;
const LANG_BYTES: usize = 24;

/// The full prompt for one wake: framing plus the (possibly cut) message body.
pub fn wake_prompt(req: &WakeRequest) -> String {
    let name = one_line_bytes(&req.bot_name, NAME_BYTES);
    let duty = one_line_bytes(&req.bot_duty, DUTY_BYTES);
    let from = one_line_bytes(&req.message.from, FROM_BYTES);
    let id = one_line_bytes(&req.message.id, MESSAGE_ID_BYTES);
    let lang = one_line_bytes(&req.reply_lang, LANG_BYTES);
    let body = cut_with_marker(req.message.body.trim(), MAX_BODY_CHARS, "message");

    let mut p = format!("You are {name}, a FULI bot.");
    if !duty.is_empty() {
        p.push_str(&format!(" Your duty: {duty}"));
    }
    p.push('\n');
    if let Some(project) = &req.project {
        let pname = one_line_bytes(&project.name, PROJECT_BYTES);
        let desc = one_line_bytes(&project.description, DESCRIPTION_BYTES);
        match (pname.is_empty(), desc.is_empty()) {
            (false, false) => p.push_str(&format!("Project: {pname} - {desc}\n")),
            (false, true) => p.push_str(&format!("Project: {pname}\n")),
            _ => {}
        }
    }
    match req.message.kind {
        MessageKind::Ask => p.push_str(&format!("{from} asks you (message {id}):\n")),
        MessageKind::Notice => {
            p.push_str(&format!("{from} sends you a notice (message {id}):\n"));
        }
    }
    p.push_str("---\n");
    p.push_str(&body);
    p.push_str("\n---\n");
    p.push_str("Work inside your own folder (the current directory).\n");
    match req.message.kind {
        MessageKind::Ask => {
            p.push_str("Your final message is your answer: FULI stores it and passes it back.\n")
        }
        MessageKind::Notice => p.push_str(
            "Act on it if it touches your duty. Your final message is one line saying what you \
             did, or that it needs nothing; FULI stores it.\n",
        ),
    }
    p.push_str(
        "To ask another bot, call the fuli_message tool; to look something up, call fuli_recall.\n",
    );
    if !lang.is_empty() {
        p.push_str(&format!("Reply in {lang}.\n"));
    }
    p
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use fuli_domain::BotPermissions;

    use super::*;
    use crate::request::{WakeMessage, WakeProject};

    fn request(kind: MessageKind, body: &str) -> WakeRequest {
        WakeRequest {
            bot_name: "Scout".into(),
            bot_duty: "keeps the release notes".into(),
            permissions: BotPermissions::default(),
            client_id: "codex".into(),
            client_session_id: None,
            workdir: PathBuf::from("."),
            message: WakeMessage {
                id: "msg-1".into(),
                from: "Builder".into(),
                kind,
                body: body.into(),
            },
            project: Some(WakeProject {
                name: "Sample app".into(),
                description: "a tiny synthetic project".into(),
            }),
            reply_lang: "English".into(),
            extra_env: Vec::new(),
            timeout: Duration::from_secs(60),
            config_home: None,
            stop: None,
        }
    }

    #[test]
    fn an_ask_says_who_asks_what_where_to_work_and_how_to_answer() {
        let p = wake_prompt(&request(MessageKind::Ask, "  What changed in 1.2?  "));
        assert!(p.starts_with("You are Scout, a FULI bot. Your duty: keeps the release notes\n"));
        assert!(p.contains("Project: Sample app - a tiny synthetic project\n"));
        assert!(p.contains("Builder asks you (message msg-1):\n---\nWhat changed in 1.2?\n---\n"));
        assert!(p.contains("inside your own folder"));
        assert!(p.contains("Your final message is your answer"));
        assert!(p.contains("fuli_message") && p.contains("fuli_recall"));
        assert!(p.ends_with("Reply in English.\n"));
    }

    #[test]
    fn a_notice_asks_for_action_and_a_one_line_answer() {
        let p = wake_prompt(&request(MessageKind::Notice, "The API moved to v2."));
        assert!(p.contains("Builder sends you a notice (message msg-1):\n"));
        assert!(p.contains("Act on it if it touches your duty"));
        assert!(p.contains("one line"));
        assert!(!p.contains("asks you"));
    }

    #[test]
    fn missing_project_duty_and_language_leave_no_empty_lines() {
        let mut r = request(MessageKind::Ask, "hi");
        r.project = None;
        r.bot_duty = " ".into();
        r.reply_lang = String::new();
        let p = wake_prompt(&r);
        assert!(p.starts_with("You are Scout, a FULI bot.\nBuilder asks you"));
        assert!(!p.contains("Project:") && !p.contains("Reply in"));
    }

    #[test]
    fn framing_stays_small_even_with_every_field_at_its_limit() {
        for kind in [MessageKind::Ask, MessageKind::Notice] {
            let mut r = request(kind, "");
            let long = "名".repeat(400);
            r.bot_name = long.clone();
            r.bot_duty = long.clone();
            r.message.from = long.clone();
            r.message.id = long.clone();
            r.reply_lang = long.clone();
            r.project = Some(WakeProject {
                name: long.clone(),
                description: long,
            });
            let framing = wake_prompt(&r);
            assert!(
                framing.len() <= MAX_FRAMING_BYTES,
                "{kind}: {} bytes",
                framing.len()
            );
        }
        // The plain case is far below the cap.
        assert!(wake_prompt(&request(MessageKind::Ask, "")).len() < 600);
    }

    #[test]
    fn a_very_long_body_is_cut_with_a_marker() {
        let body = "x".repeat(MAX_BODY_CHARS + 500);
        let p = wake_prompt(&request(MessageKind::Ask, &body));
        assert!(p.contains("[… message cut: 500 more characters]"));
        let framing = wake_prompt(&request(MessageKind::Ask, "")).len();
        assert!(p.len() <= framing + MAX_BODY_CHARS + 60, "{}", p.len());
    }
}
