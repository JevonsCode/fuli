//! Settings, what FULI does in one session, and which clients are on this computer.

use serde_json::{Value, json};

use fuli_domain::SessionControl;

use super::super::{Env, Outcome, Source, ToolError, ToolResult, args};
use super::{Action, Tier};
use crate::settings;

pub const ACTIONS: &[Action] = &[
    Action {
        name: "settings.list",
        tier: Tier::Read,
        about: "Every setting, what it means and its value.",
        args: "(none)",
        run: settings_list,
    },
    Action {
        name: "settings.set",
        tier: Tier::Write,
        about: "Change a setting. Model, tidying on/off and opt-ins, policy, promotion: the person or a bot allowed to manage.",
        args: "key, value (empty: back to the default)",
        run: settings_set,
    },
    Action {
        name: "session.status",
        tier: Tier::Read,
        about: "Whether FULI records this session.",
        args: "(none)",
        run: session_status,
    },
    Action {
        name: "session.pause",
        tier: Tier::Write,
        about: "Stop recording this session; memory still works.",
        args: "(none)",
        run: session_pause,
    },
    Action {
        name: "session.off",
        tier: Tier::Write,
        about: "Switch FULI off in this session: nothing recorded, nothing added.",
        args: "(none)",
        run: session_off,
    },
    Action {
        name: "session.resume",
        tier: Tier::Write,
        about: "Record this session again.",
        args: "(none)",
        run: session_resume,
    },
    Action {
        name: "client.list",
        tier: Tier::Read,
        about: "The clients FULI works with and which are on this computer.",
        args: "(none)",
        run: client_list,
    },
];

fn settings_list(env: &Env<'_>, _a: &Value) -> ToolResult {
    let mut listed = Vec::new();
    for known in settings::KNOWN {
        let stored = settings::text(env.store, known.key)?;
        // A secret is only ever reported as set or not.
        let value = match settings::is_secret(known.key) {
            true if stored.is_empty() => "",
            true => "(set)",
            false if stored.is_empty() => known.default,
            false => stored.as_str(),
        };
        listed.push(json!({
            "key": known.key,
            "value": value,
            "is_default": stored.is_empty(),
            "about": known.about,
        }));
    }
    Ok(Outcome::of(json!({ "settings": listed })))
}

fn settings_set(env: &Env<'_>, a: &Value) -> ToolResult {
    let key = args::required(a, "key")?;
    let known = settings::KNOWN.iter().any(|k| k.key == key)
        || key.starts_with(settings::TIDY_OPT_IN_PREFIX);
    if !known {
        return Err(ToolError::invalid(format!(
            "there is no setting {key}; settings.list shows them"
        )));
    }
    // Where tidying sends the person's conversations, whether it runs at all, and what
    // may take effect without asking them are theirs alone to decide.
    let sends_data_elsewhere =
        key.starts_with("model.") || key.starts_with(settings::TIDY_OPT_IN_PREFIX);
    let decides_what_needs_the_person = [
        settings::TIDY_POLICY,
        settings::TIDY_PROMOTE_AFTER,
        settings::TIDY_ENABLED,
    ]
    .contains(&key);
    let caller_may_manage = env
        .ctx
        .bot
        .as_ref()
        .is_some_and(|b| b.permissions.can_manage);
    if (sends_data_elsewhere || decides_what_needs_the_person)
        && env.source == Source::Bot
        && !caller_may_manage
    {
        return Err(ToolError::not_allowed(
            "the person sets this in the FULI window",
        ));
    }
    let value = args::text(a, "value");
    match value.is_empty() {
        true => env.store.delete_setting(key)?,
        false => env.store.set_setting(key, value)?,
    }
    let shown = match settings::is_secret(key) {
        true if !value.is_empty() => "(set)",
        _ => value,
    };
    Ok(Outcome::noted(
        json!({ "key": key, "value": shown }),
        format!("{key} changed"),
    ))
}

fn session_status(env: &Env<'_>, _a: &Value) -> ToolResult {
    let control = env
        .ctx
        .session
        .as_ref()
        .map_or(SessionControl::Normal, |s| s.control);
    Ok(Outcome::of(json!({
        "session": env.ctx.session_id,
        "recording": control,
        "project": env.ctx.project.as_ref().map(|p| p.name.as_str()),
        "bot": env.ctx.bot.as_ref().map(|b| b.name.as_str()),
    })))
}

fn session_pause(env: &Env<'_>, _a: &Value) -> ToolResult {
    set_control(env, SessionControl::CapturePaused)
}

fn session_off(env: &Env<'_>, _a: &Value) -> ToolResult {
    set_control(env, SessionControl::Disabled)
}

fn session_resume(env: &Env<'_>, _a: &Value) -> ToolResult {
    set_control(env, SessionControl::Normal)
}

fn set_control(env: &Env<'_>, control: SessionControl) -> ToolResult {
    let session_id = env
        .ctx
        .session_id
        .as_deref()
        .ok_or_else(|| ToolError::invalid("this call does not come from a session"))?;
    env.store.touch_session(
        &env.ctx.client,
        session_id,
        &env.ctx.cwd,
        "",
        env.ctx.project_id(),
        env.ctx.bot_id(),
    )?;
    let session = env
        .store
        .set_session_control(&env.ctx.client, session_id, control)?;
    Ok(Outcome::noted(
        json!({ "session": session.session_id, "recording": session.control }),
        format!("session is {}", session.control),
    ))
}

fn client_list(_env: &Env<'_>, _a: &Value) -> ToolResult {
    let installed = crate::model_source::installed_clients();
    let clients: Vec<Value> = fuli_clients::capability_table()
        .into_iter()
        .map(|(id, name, can)| {
            json!({
                "id": id,
                "name": name,
                "installed": installed.iter().any(|i| i == id),
                "records_turns": can.hook_prompt && can.hook_stop,
                "tools": can.mcp,
                "can_be_woken": can.streaming || can.acp,
                "can_tidy": can.one_shot_json,
            })
        })
        .collect();
    Ok(Outcome::of(json!({ "clients": clients })))
}

#[cfg(test)]
mod tests {
    use super::super::super::testing::*;
    use crate::hooks::{handle, test_event};
    use fuli_clients::HookEventKind;
    use fuli_ipc::TraceCtx;
    use fuli_ipc::tools::TOOL_MANAGE;
    use serde_json::json;

    #[test]
    fn settings_are_listed_changed_and_a_key_is_never_shown() {
        let app = app("system-settings");
        shop_with_mira(&app);
        let set = |source: &str, key: &str, value: &str| {
            call_as(
                &app,
                source,
                "codex",
                Some("s1"),
                "/work/shop",
                TOOL_MANAGE,
                json!({"action": "settings.set", "args": {"key": key, "value": value}}),
            )
        };
        assert_eq!(
            set("ui", "tidy.policy", "ask_all").unwrap()["value"],
            "ask_all"
        );
        assert_eq!(
            set("mcp", "tidy.max_wait_hours", "6").unwrap()["value"],
            "6",
            "a bot may tune how often tidying runs"
        );
        assert_eq!(
            set("mcp", "model.api_key", "sk-secret-value")
                .unwrap_err()
                .0,
            "not_allowed"
        );
        assert_eq!(set("mcp", "tidy.nonsense", "1").unwrap_err().0, "invalid");
        assert_eq!(
            set("ui", "model.api_key", "sk-secret-value").unwrap()["value"],
            "(set)"
        );

        let listed = window_call(&app, TOOL_MANAGE, json!({"action": "settings.list"})).unwrap();
        let value_of = |key: &str| {
            listed["settings"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["key"] == key)
                .unwrap()["value"]
                .clone()
        };
        assert_eq!(value_of("tidy.policy"), "ask_all");
        assert_eq!(value_of("model.api_key"), "(set)");
        assert_eq!(value_of("tidy.min_new_turns"), "4");
        assert!(!listed.to_string().contains("sk-secret-value"));
        // The log of the change holds no key either.
        let store = app.store();
        for call in store.calls(&Default::default()).unwrap() {
            let body = store.call_body(&call.id).unwrap().unwrap_or_default();
            assert!(!body.contains("sk-secret-value"), "{body}");
        }
    }

    #[test]
    fn what_may_take_effect_without_the_person_is_set_only_by_them_or_a_managing_bot() {
        let app = app("system-policy");
        let (_, bot_id) = shop_with_mira(&app);
        window_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "settings.set", "args": {"key": "tidy.policy", "value": "ask_all"}}),
        )
        .unwrap();
        let bot_sets = |key: &str, value: &str| {
            bot_call(
                &app,
                TOOL_MANAGE,
                json!({"action": "settings.set", "args": {"key": key, "value": value}}),
            )
        };
        for (key, value) in [
            ("tidy.policy", ""),
            ("tidy.policy", "auto_routine"),
            ("tidy.promote_global_after", "1"),
            ("tidy.enabled", "false"),
        ] {
            assert_eq!(bot_sets(key, value).unwrap_err().0, "not_allowed", "{key}");
        }
        assert_eq!(
            crate::settings::text(&app.store(), "tidy.policy").unwrap(),
            "ask_all"
        );

        window_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "bot.update", "args": {"bot": bot_id, "can_manage": true}}),
        )
        .unwrap();
        assert_eq!(
            bot_sets("tidy.promote_global_after", "2").unwrap()["value"],
            "2"
        );
    }

    #[test]
    fn a_paused_session_is_not_recorded_until_it_is_resumed() {
        let app = app("system-session");
        shop_with_mira(&app);
        let type_prompt = |id: &str, text: &str| {
            let event = test_event(
                "codex",
                HookEventKind::PromptSubmit,
                "s1",
                "/work/shop",
                text,
            );
            handle(&app, id, event, &TraceCtx::default(), "");
        };
        let paused = bot_call(&app, TOOL_MANAGE, json!({"action": "session.pause"})).unwrap();
        assert_eq!(paused["recording"], "capture_paused");
        type_prompt("ev-1", "something private");
        bot_call(&app, TOOL_MANAGE, json!({"action": "session.resume"})).unwrap();
        type_prompt("ev-2", "back to work");
        let turns = app.store().episodes_of_session("codex", "s1", 10).unwrap();
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].prompt, "back to work");
        let status = bot_call(&app, TOOL_MANAGE, json!({"action": "session.status"})).unwrap();
        assert_eq!(status["recording"], "normal");
        assert_eq!(status["bot"], "Mira");

        let clients = bot_call(&app, TOOL_MANAGE, json!({"action": "client.list"})).unwrap();
        assert!(
            clients["clients"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["id"] == "claude-code")
        );
    }
}
