//! Finding a past session in the person's AI clients, and opening it again.

use serde_json::{Value, json};

use super::super::{Env, Outcome, ToolError, ToolResult, args};
use super::{Action, Tier};
use crate::past_sessions;

pub const ACTIONS: &[Action] = &[
    Action {
        name: past_sessions::ACTION_FIND,
        tier: Tier::Read,
        about: "Past sessions in the person's clients that worked on something.",
        args: "query (what it was about), limit",
        run: find,
    },
    Action {
        name: "session.reopen",
        tier: Tier::Write,
        about: "Open a found session again in its client. The person only.",
        args: "client, session_id (both from session.find)",
        run: reopen,
    },
];

/// The search itself ran before the database was taken; this hands its answer over.
fn find(env: &Env<'_>, _a: &Value) -> ToolResult {
    match env.past {
        Some(Ok(found)) => {
            let count = found["matches"].as_array().map_or(0, Vec::len);
            Ok(Outcome::noted(found.clone(), format!("{count} found")))
        }
        Some(Err(why)) => Err(ToolError::invalid(why.clone())),
        None => Err(ToolError::new("internal", "the search did not run")),
    }
}

fn reopen(env: &Env<'_>, a: &Value) -> ToolResult {
    if !env.source.is_person() {
        return Err(ToolError::not_allowed(
            "opening a window on the person's screen is theirs to ask for; give them the client and session id instead",
        ));
    }
    let opened = past_sessions::reopen(
        env.app,
        args::required(a, "client")?,
        args::required(a, "session_id")?,
    )
    .map_err(ToolError::invalid)?;
    Ok(Outcome::noted(json!({ "opened": true }), opened))
}
