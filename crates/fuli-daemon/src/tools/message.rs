//! `fuli_message`: bots talking to each other. A message waits in the other bot's inbox
//! until that bot next works, unless the sender asks FULI to wake it now.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use fuli_domain::{Message, MessageKind, MessageStatus};
use fuli_store::{MessageInput, Store};

use super::{Env, Outcome, ToolError, ToolResult, args, rows};
use crate::app::App;
use crate::waking::{self, Asked};

const INBOX_LIMIT: usize = 20;
/// How long `wait` holds the call open for an answer.
const WAIT_FOR: Duration = Duration::from_secs(20);
const LOOK_EVERY: Duration = Duration::from_millis(250);

pub fn run(env: &Env<'_>) -> ToolResult {
    match args::required(env.args, "action")? {
        "send" => send(env),
        "inbox" => inbox(env),
        "reply" => reply(env),
        other => Err(ToolError::invalid(format!(
            "`action` is send, inbox, reply or wait, not {other}"
        ))),
    }
}

fn send(env: &Env<'_>) -> ToolResult {
    args::required(env.args, "to")?;
    let to = args::need_bot(env, env.args, "to")?;
    let body = args::required(env.args, "body")?;
    if env.ctx.bot_id() == Some(to.id.as_str()) {
        return Err(ToolError::invalid("a bot cannot message itself"));
    }
    let kind = match args::given(env.args, "kind") {
        Some(raw) => {
            MessageKind::parse(raw).ok_or_else(|| ToolError::invalid("`kind` is ask or notice"))?
        }
        None => MessageKind::Ask,
    };
    let sent = env.store.send_message(&MessageInput {
        project_id: env.ctx.project_id().map(str::to_string),
        kind,
        from_bot: env.ctx.bot_id().map(str::to_string),
        from_client: env.ctx.client.clone(),
        from_session: env.ctx.session_id().to_string(),
        to_bot: to.id.clone(),
        body: body.to_string(),
    })?;
    let mut data = json!({ "id": sent.id, "to": to.name, "status": sent.status });
    if args::flag(env.args, "wake") {
        // Never said to be woken unless a client was really started for it.
        let (woken, note) = match waking::ask(env, &sent, &to)? {
            Asked::Started { client } => (
                true,
                format!(
                    "{} is being woken in {client}. Call wait with this id for its answer.",
                    to.name
                ),
            ),
            Asked::NotStarted(why) => (
                false,
                format!(
                    "{} will read this when it next works. It was not woken: {why}.",
                    to.name
                ),
            ),
        };
        data["woken"] = json!(woken);
        data["note"] = json!(note);
    }
    Ok(Outcome::noted(data, format!("to {}", to.name)))
}

fn inbox(env: &Env<'_>) -> ToolResult {
    let store = env.store;
    let bot = args::need_bot(env, env.args, "bot")?;
    let waiting = store.inbox(&bot.id, true, INBOX_LIMIT)?;
    let fresh: Vec<String> = waiting
        .iter()
        .filter(|m| m.status == MessageStatus::Queued)
        .map(|m| m.id.clone())
        .collect();
    // Reading by the bot itself is delivery; the person looking in the window is not.
    if !env.source.is_person() {
        store.mark_delivered(&fresh)?;
    }
    let messages: Vec<Value> = waiting
        .iter()
        .map(|m| rows::message(m, &sender_name(store, m)))
        .collect();
    Ok(Outcome::noted(
        json!({ "messages": messages }),
        format!("{} open, {} new", waiting.len(), fresh.len()),
    ))
}

fn reply(env: &Env<'_>) -> ToolResult {
    let store = env.store;
    let id = args::required(env.args, "message_id")?;
    let body = args::required(env.args, "body")?;
    let message = store
        .get_message(id)?
        .ok_or_else(|| ToolError::not_found(format!("there is no message {id}")))?;
    if !env.source.is_person() && env.ctx.bot_id() != Some(message.to_bot.as_str()) {
        return Err(ToolError::not_allowed(
            "only the bot a message was sent to can answer it",
        ));
    }
    let answered = store.answer_message(id, body)?;
    Ok(Outcome::noted(
        json!({ "id": answered.id, "status": answered.status }),
        "answered",
    ))
}

/// Holds the call open until the message is answered, looking at short intervals and
/// letting go of the database in between so other requests are never held up.
pub fn wait(app: &App, arguments: &Value) -> Result<Value, ToolError> {
    let id = args::required(arguments, "message_id")?;
    let deadline = Instant::now() + WAIT_FOR;
    loop {
        let message = app
            .store()
            .get_message(id)?
            .ok_or_else(|| ToolError::not_found(format!("there is no message {id}")))?;
        match message.status {
            MessageStatus::Answered => {
                return Ok(json!({ "status": "answered", "reply": message.reply }));
            }
            MessageStatus::Failed => {
                return Ok(json!({ "status": "failed", "reason": message.fail_reason }));
            }
            MessageStatus::Queued | MessageStatus::Delivered => {}
        }
        if Instant::now() >= deadline || app.is_shutting_down() {
            return Ok(json!({
                "status": message.status,
                "note": "No answer yet. Go on with other work and look again later.",
            }));
        }
        std::thread::sleep(LOOK_EVERY);
    }
}

pub(crate) fn sender_name(store: &Store, message: &Message) -> String {
    message
        .from_bot
        .as_deref()
        .and_then(|id| store.get_bot(id).ok().flatten())
        .map(|bot| bot.name)
        .unwrap_or_else(|| message.from_client.clone())
}

#[cfg(test)]
mod tests {
    use super::super::testing::*;
    use fuli_domain::BotRole;
    use fuli_ipc::tools::TOOL_MESSAGE;
    use serde_json::json;

    #[test]
    fn a_question_reaches_the_other_bots_inbox_and_its_answer_comes_back() {
        let app = app("message");
        let (project_id, _) = shop_with_mira(&app);
        {
            let store = app.store();
            let otto = store.create_bot("Otto", "reviews", "en", None).unwrap();
            store
                .join_project(&otto.id, &project_id, BotRole::Member)
                .unwrap();
            // Otto works in Cursor, session o1.
            store
                .touch_session("cursor", "o1", "/work/shop", "", Some(&project_id), None)
                .unwrap();
            store
                .set_session_bot("cursor", "o1", Some(&otto.id))
                .unwrap();
        }
        let as_otto = |tool_args| {
            call_as(
                &app,
                "mcp",
                "cursor",
                Some("o1"),
                "/work/shop",
                TOOL_MESSAGE,
                tool_args,
            )
        };

        let sent = bot_call(
            &app,
            TOOL_MESSAGE,
            json!({"action": "send", "to": "Otto", "body": "Did the API review pass?", "wake": true}),
        )
        .unwrap();
        assert_eq!(sent["status"], "queued");
        assert_eq!(sent["woken"], false, "a test service wakes nobody");
        let id = sent["id"].as_str().unwrap().to_string();

        let (code, _) = bot_call(
            &app,
            TOOL_MESSAGE,
            json!({"action": "reply", "message_id": id, "body": "yes"}),
        )
        .unwrap_err();
        assert_eq!(
            code, "not_allowed",
            "the sender cannot answer its own question"
        );

        let inbox = as_otto(json!({"action": "inbox"})).unwrap();
        assert_eq!(inbox["messages"][0]["from"], "Mira");
        assert_eq!(inbox["messages"][0]["body"], "Did the API review pass?");
        as_otto(json!({"action": "reply", "message_id": id, "body": "Passed, one nit on naming."}))
            .unwrap();

        let answer = bot_call(
            &app,
            TOOL_MESSAGE,
            json!({"action": "wait", "message_id": id}),
        )
        .unwrap();
        assert_eq!(answer["status"], "answered");
        assert_eq!(answer["reply"], "Passed, one nit on naming.");
        assert!(
            as_otto(json!({"action": "inbox"})).unwrap()["messages"]
                .as_array()
                .unwrap()
                .is_empty()
        );

        let (code, _) = bot_call(
            &app,
            TOOL_MESSAGE,
            json!({"action": "send", "to": "Mira", "body": "hi"}),
        )
        .unwrap_err();
        assert_eq!(code, "invalid");
        let (code, _) = bot_call(
            &app,
            TOOL_MESSAGE,
            json!({"action": "send", "to": "Nobody", "body": "hi"}),
        )
        .unwrap_err();
        assert_eq!(code, "not_found");
    }
}
