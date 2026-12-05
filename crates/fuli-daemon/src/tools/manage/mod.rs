//! `fuli_manage`: everything that is not daily work, behind one tool so a bot's tool list
//! stays short. `help` lists the actions; the window uses the same actions.

use serde_json::{Value, json};

use super::{Env, Outcome, Source, ToolError, ToolResult, args};
use crate::settings;

mod bots;
mod memory;
mod past;
mod projects;
mod proposals;
mod recap;
mod records;
mod sources;
mod system;

/// Who may run an action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    /// Looks only.
    Read,
    /// Changes something that can be changed back. Refused for a read-only bot.
    Write,
    /// Erases something or touches a secret. The person, or a bot the person allowed to manage.
    Admin,
}

pub struct Action {
    pub name: &'static str,
    pub tier: Tier,
    pub about: &'static str,
    /// The arguments, in a line.
    pub args: &'static str,
    pub run: fn(&Env<'_>, &Value) -> ToolResult,
}

fn all() -> impl Iterator<Item = &'static Action> {
    projects::ACTIONS
        .iter()
        .chain(bots::ACTIONS)
        .chain(proposals::ACTIONS)
        .chain(memory::ACTIONS)
        .chain(past::ACTIONS)
        .chain(recap::ACTIONS)
        .chain(records::ACTIONS)
        .chain(sources::ACTIONS)
        .chain(system::ACTIONS)
}

pub fn run(env: &Env<'_>) -> ToolResult {
    let name = args::required(env.args, "action")?;
    let empty = json!({});
    let action_args = match env.args.get("args") {
        Some(given) if given.is_object() => given,
        _ => &empty,
    };
    if name == "help" {
        return Ok(help(args::given(action_args, "action")));
    }
    let action = all().find(|a| a.name == name).ok_or_else(|| {
        ToolError::invalid(format!(
            "there is no action {name}; call with action `help` to list them"
        ))
    })?;
    allowed(env, action)?;
    let mut outcome = (action.run)(env, action_args)?;
    if action.tier == Tier::Read {
        outcome.worth_logging = false;
    }
    Ok(outcome)
}

fn allowed(env: &Env<'_>, action: &Action) -> Result<(), ToolError> {
    if env.source != Source::Bot {
        return Ok(());
    }
    let permissions = env.ctx.bot.as_ref().map(|b| &b.permissions);
    match action.tier {
        Tier::Read => Ok(()),
        Tier::Write if permissions.is_some_and(|p| p.read_only) => Err(ToolError::not_allowed(
            "this bot is read-only; the person can change that in FULI",
        )),
        Tier::Write => Ok(()),
        Tier::Admin if permissions.is_some_and(|p| p.can_manage) => Ok(()),
        Tier::Admin => Err(ToolError::not_allowed(format!(
            "{} erases data or touches a secret, so the person does it in the FULI window (or allows this bot to manage FULI)",
            action.name
        ))),
    }
}

fn help(about: Option<&str>) -> Outcome {
    let mut outcome = match about.and_then(|name| all().find(|a| a.name == name)) {
        Some(action) => Outcome::of(json!({
            "action": action.name,
            "about": action.about,
            "args": action.args,
            "who": match action.tier {
                Tier::Read | Tier::Write => "anyone",
                Tier::Admin => "the person, or a bot allowed to manage",
            },
        })),
        // One line per action; the arguments come with `help` for one action.
        None => Outcome::of(json!({
            "actions": all()
                .map(|a| format!("{}: {}", a.name, a.about))
                .collect::<Vec<_>>(),
            "more": "help with args.action explains one action's arguments",
        })),
    };
    outcome.worth_logging = false;
    outcome
}

/// A copy of a call's arguments that is safe to log: a secret setting's value and an
/// outside source's token are left out.
pub fn without_secrets(arguments: &Value) -> Value {
    let action_args = arguments.get("args");
    let secret_setting = settings::is_secret(action_args.map_or("", |a| args::text(a, "key")));
    let token = action_args.is_some_and(|a| a.get("token").is_some());
    if !secret_setting && !token {
        return arguments.clone();
    }
    let mut safe = arguments.clone();
    if secret_setting {
        safe["args"]["value"] = json!(fuli_domain::REDACTED);
    }
    if token {
        safe["args"]["token"] = json!(fuli_domain::REDACTED);
    }
    safe
}

#[cfg(test)]
mod tests {
    use super::super::testing::*;
    use super::*;
    use fuli_ipc::tools::TOOL_MANAGE;

    #[test]
    fn help_lists_every_action_once_and_explains_one() {
        let names: Vec<&str> = all().map(|a| a.name).collect();
        let mut unique = names.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), names.len(), "an action name is used twice");
        for action in all() {
            assert!(
                action.name.contains('.') || action.name == "overview",
                "{}",
                action.name
            );
            assert!(!action.about.is_empty(), "{}", action.name);
        }

        let app = app("manage-help");
        let listed = bot_call(&app, TOOL_MANAGE, json!({"action": "help"})).unwrap();
        assert_eq!(listed["actions"].as_array().unwrap().len(), names.len());
        // The list is what a bot reads to find its way; it has to stay cheap.
        assert!(
            listed.to_string().len() < 6000,
            "{}",
            listed.to_string().len()
        );
        let one = bot_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "help", "args": {"action": "project.create"}}),
        )
        .unwrap();
        assert!(one["args"].as_str().unwrap().contains("name"));
        let (code, _) =
            bot_call(&app, TOOL_MANAGE, json!({"action": "project.explode"})).unwrap_err();
        assert_eq!(code, "invalid");
    }

    #[test]
    fn erasing_is_the_persons_unless_a_bot_was_allowed_to_manage() {
        let app = app("manage-tier");
        let (project_id, bot_id) = shop_with_mira(&app);
        let delete = json!({"action": "project.delete", "args": {"project": project_id}});
        let (code, _) = bot_call(&app, TOOL_MANAGE, delete.clone()).unwrap_err();
        assert_eq!(code, "not_allowed");

        window_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "bot.update", "args": {"bot": bot_id, "read_only": true}}),
        )
        .unwrap();
        let rename = json!({"action": "project.update", "args": {"name": "Tea shop"}});
        assert_eq!(
            bot_call(&app, TOOL_MANAGE, rename.clone()).unwrap_err().0,
            "not_allowed"
        );

        window_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "bot.update", "args": {"bot": bot_id, "read_only": false, "can_manage": true}}),
        )
        .unwrap();
        bot_call(&app, TOOL_MANAGE, rename).unwrap();
        bot_call(&app, TOOL_MANAGE, delete).unwrap();
        assert!(app.store().list_projects(true).unwrap().is_empty());
    }

    #[test]
    fn a_secret_settings_value_is_never_logged() {
        let safe = without_secrets(&json!({
            "action": "settings.set",
            "args": {"key": "model.api_key", "value": "sk-very-secret"},
        }));
        assert_eq!(safe["args"]["value"], fuli_domain::REDACTED);
        let plain =
            json!({"action": "settings.set", "args": {"key": "tidy.policy", "value": "ask_all"}});
        assert_eq!(without_secrets(&plain), plain);
        let token = without_secrets(&json!({
            "action": "source.set_token",
            "args": {"source": "团队 Wiki", "token": "made-up-token"},
        }));
        assert_eq!(token["args"]["token"], fuli_domain::REDACTED);
        assert_eq!(token["args"]["source"], "团队 Wiki");
    }
}
