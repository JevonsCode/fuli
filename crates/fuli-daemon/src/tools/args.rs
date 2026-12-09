//! Reading a tool call's arguments. Callers are models: they leave fields out, send
//! empty strings, and send a number as text. None of that is an error.

use serde_json::Value;

use fuli_domain::{Bot, Project};

use super::{Env, ToolError};

/// A text argument, trimmed. Missing or not text = empty.
pub fn text<'a>(args: &'a Value, field: &str) -> &'a str {
    args.get(field).and_then(Value::as_str).unwrap_or("").trim()
}

/// A text argument that was actually given.
pub fn given<'a>(args: &'a Value, field: &str) -> Option<&'a str> {
    Some(text(args, field)).filter(|t| !t.is_empty())
}

/// A text argument the call cannot do without.
pub fn required<'a>(args: &'a Value, field: &str) -> Result<&'a str, ToolError> {
    given(args, field).ok_or_else(|| ToolError::invalid(format!("`{field}` is needed")))
}

/// A yes/no argument; also accepts the words a model might send instead.
pub fn flag(args: &Value, field: &str) -> bool {
    match args.get(field) {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => matches!(s.trim(), "true" | "yes" | "1"),
        _ => false,
    }
}

/// A whole number, also when sent as text.
pub fn number(args: &Value, field: &str) -> Option<usize> {
    match args.get(field) {
        Some(Value::Number(n)) => n.as_u64().map(|n| n as usize),
        Some(Value::String(s)) => s.trim().parse().ok(),
        _ => None,
    }
}

/// A list of texts. One text with several lines counts as a list of its lines.
pub fn list(args: &Value, field: &str) -> Vec<String> {
    match args.get(field) {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect(),
        Some(Value::String(s)) => s
            .lines()
            .map(|line| line.trim().trim_start_matches(['-', '*', '•']).trim())
            .filter(|line| !line.is_empty())
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

/// The project a call is about: the one named in `field` (by id or name), else the one
/// the caller works in.
pub fn project(env: &Env<'_>, args: &Value, field: &str) -> Result<Option<Project>, ToolError> {
    let Some(named) = given(args, field) else {
        return Ok(env.ctx.project.clone());
    };
    let found = match env.store.get_project(named)? {
        Some(project) => Some(project),
        None => env.store.find_project_by_name(named)?,
    };
    found
        .map(Some)
        .ok_or_else(|| ToolError::not_found(format!("there is no project named {named}")))
}

/// Like [`project`], for calls that cannot go on without one.
pub fn need_project(env: &Env<'_>, args: &Value, field: &str) -> Result<Project, ToolError> {
    project(env, args, field)?.ok_or_else(|| {
        ToolError::invalid(
            "this folder is in no FULI project; name one with `project`, or ask the person to add this folder to a project",
        )
    })
}

/// The bot a call is about: the one named in `field` (by id or name), else the caller.
pub fn bot(env: &Env<'_>, args: &Value, field: &str) -> Result<Option<Bot>, ToolError> {
    let Some(named) = given(args, field) else {
        return Ok(env.ctx.bot.clone());
    };
    let found = match env.store.get_bot(named)? {
        Some(bot) => Some(bot),
        None => env.store.find_bot_by_name(named)?,
    };
    found
        .map(Some)
        .ok_or_else(|| ToolError::not_found(format!("there is no bot named {named}")))
}

/// Like [`bot`], for calls that cannot go on without one.
pub fn need_bot(env: &Env<'_>, args: &Value, field: &str) -> Result<Bot, ToolError> {
    bot(env, args, field)?.ok_or_else(|| {
        let names: Vec<&str> = env
            .ctx
            .bot_candidates
            .iter()
            .map(|b| b.name.as_str())
            .collect();
        if names.is_empty() {
            ToolError::invalid(
                "no bot works here yet; name one with `bot`, or ask the person to create one",
            )
        } else {
            ToolError::invalid(format!(
                "several bots work here ({}); say which with `bot`",
                names.join(", ")
            ))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn arguments_are_read_the_way_models_send_them() {
        let args = json!({
            "title": "  Cart  ",
            "empty": "",
            "limit": "7",
            "count": 3,
            "all": "yes",
            "steps": "- build\n* test\n\n  ship ",
            "tags": ["a", " ", 4, "b"],
        });
        assert_eq!(text(&args, "title"), "Cart");
        assert_eq!(given(&args, "empty"), None);
        assert!(required(&args, "missing").is_err());
        assert_eq!(number(&args, "limit"), Some(7));
        assert_eq!(number(&args, "count"), Some(3));
        assert!(flag(&args, "all") && !flag(&args, "title"));
        assert_eq!(list(&args, "steps"), ["build", "test", "ship"]);
        assert_eq!(list(&args, "tags"), ["a", "b"]);
    }
}
