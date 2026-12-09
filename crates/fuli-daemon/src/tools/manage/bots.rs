//! Bots: who does the work, which projects each works on, and each bot's own notes.

use serde_json::{Value, json};

use fuli_domain::{Bot, BotRole};
use fuli_store::BotUpdate;

use super::super::{Env, Outcome, Source, ToolError, ToolResult, args, rows};
use super::{Action, Tier};

pub const ACTIONS: &[Action] = &[
    Action {
        name: "bot.list",
        tier: Tier::Read,
        about: "The bots of a project, or every bot.",
        args: "project (default: this folder's), all (bool), archived (bool)",
        run: list,
    },
    Action {
        name: "bot.get",
        tier: Tier::Read,
        about: "One bot: its duty, projects and what it may do.",
        args: "bot (id or name; default: you)",
        run: get,
    },
    Action {
        name: "bot.create",
        tier: Tier::Write,
        about: "Make a bot, and put it on a project.",
        args: "name, duty, reply_lang, home_client, project, role (lead or member)",
        run: create,
    },
    Action {
        name: "bot.update",
        tier: Tier::Write,
        about: "Change a bot's name, duty, language, what it may do, or what only it handles.",
        args: "bot, name, duty, persona_note, reply_lang, home_client, read_only (bool), can_manage (bool), owns (list of things only this bot handles, like feishu; other bots are told to ask it; empty clears)",
        run: update,
    },
    Action {
        name: "bot.join",
        tier: Tier::Write,
        about: "Put a bot on a project.",
        args: "bot, project, role (lead or member)",
        run: join,
    },
    Action {
        name: "bot.leave",
        tier: Tier::Write,
        about: "Take a bot off a project.",
        args: "bot, project",
        run: leave,
    },
    Action {
        name: "bot.use",
        tier: Tier::Write,
        about: "Make this session the named bot.",
        args: "bot",
        run: use_bot,
    },
    Action {
        name: "bot.archive",
        tier: Tier::Write,
        about: "Retire a bot, or bring it back.",
        args: "bot, archived (bool, default true)",
        run: archive,
    },
    Action {
        name: "bot.delete",
        tier: Tier::Admin,
        about: "Erase a bot and its notes.",
        args: "bot",
        run: delete,
    },
    Action {
        name: "note.list",
        tier: Tier::Read,
        about: "A bot's own notes.",
        args: "bot (default: you)",
        run: notes,
    },
    Action {
        name: "note.delete",
        tier: Tier::Write,
        about: "Erase one of a bot's own notes.",
        args: "id",
        run: delete_note,
    },
];

fn list(env: &Env<'_>, a: &Value) -> ToolResult {
    let store = env.store;
    let project = match args::flag(a, "all") {
        true => None,
        false => args::project(env, a, "project")?,
    };
    let bots = match &project {
        Some(project) => store
            .bots_of_project(&project.id)?
            .iter()
            .map(|(bot, role)| {
                let mut row = rows::bot(bot);
                row["role"] = json!(role);
                row
            })
            .collect::<Vec<_>>(),
        None => store
            .list_bots(args::flag(a, "archived"))?
            .iter()
            .map(rows::bot)
            .collect(),
    };
    Ok(Outcome::of(json!({
        "project": project.map(|p| p.name),
        "bots": bots,
    })))
}

fn get(env: &Env<'_>, a: &Value) -> ToolResult {
    let bot = args::need_bot(env, a, "bot")?;
    Ok(Outcome::of(describe(env, &bot)?))
}

fn describe(env: &Env<'_>, bot: &Bot) -> Result<Value, ToolError> {
    let mut data = rows::bot(bot);
    data["persona_note"] = json!(bot.persona_note);
    data["read_only"] = json!(bot.permissions.read_only);
    data["can_manage"] = json!(bot.permissions.can_manage);
    data["owns"] = json!(bot.permissions.owns);
    data["projects"] = env
        .store
        .projects_of_bot(&bot.id)?
        .iter()
        .map(|(project, role)| json!({ "id": project.id, "name": project.name, "role": role }))
        .collect();
    Ok(data)
}

fn create(env: &Env<'_>, a: &Value) -> ToolResult {
    let store = env.store;
    let name = args::required(a, "name")?;
    if store.find_bot_by_name(name)?.is_some() {
        return Err(ToolError::invalid(format!(
            "a bot named {name} already exists"
        )));
    }
    let project = args::project(env, a, "project")?;
    let role = role_arg(a)?;
    let bot = store.in_transaction(|s| {
        let bot = s.create_bot(
            name,
            args::text(a, "duty"),
            args::text(a, "reply_lang"),
            args::given(a, "home_client"),
        )?;
        if let Some(project) = &project {
            // The first bot on a project leads it unless the caller said otherwise.
            let first = s.bots_of_project(&project.id)?.is_empty();
            let role = role.unwrap_or(match first {
                true => BotRole::Lead,
                false => BotRole::Member,
            });
            s.join_project(&bot.id, &project.id, role)?;
        }
        Ok(bot)
    })?;
    Ok(Outcome::noted(
        describe(env, &bot)?,
        format!("bot {} made", bot.name),
    ))
}

fn update(env: &Env<'_>, a: &Value) -> ToolResult {
    let bot = args::need_bot(env, a, "bot")?;
    // What only this bot handles sends other bots' work its way, so it is a right too.
    let changes_rights = ["read_only", "can_manage", "owns"]
        .iter()
        .any(|field| a.get(*field).is_some());
    let caller_may_manage = env
        .ctx
        .bot
        .as_ref()
        .is_some_and(|b| b.permissions.can_manage);
    if changes_rights && env.source == Source::Bot && !caller_may_manage {
        // Otherwise a bot could hand itself the right to erase things.
        return Err(ToolError::not_allowed(
            "what a bot may do is changed by the person in the FULI window",
        ));
    }
    let permissions = changes_rights.then(|| {
        let mut permissions = bot.permissions.clone();
        if a.get("read_only").is_some() {
            permissions.read_only = args::flag(a, "read_only");
        }
        if a.get("can_manage").is_some() {
            permissions.can_manage = args::flag(a, "can_manage");
        }
        if a.get("owns").is_some() {
            permissions.owns = owned_things(a);
        }
        permissions
    });
    let text = |field: &str| {
        a.get(field)
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string())
    };
    let updated = env.store.update_bot(
        &bot.id,
        &BotUpdate {
            name: args::given(a, "name").map(str::to_string),
            duty: text("duty"),
            persona_note: text("persona_note"),
            reply_lang: text("reply_lang"),
            home_client: text("home_client").map(|c| Some(c).filter(|c| !c.is_empty())),
            permissions,
        },
    )?;
    Ok(Outcome::noted(describe(env, &updated)?, "bot updated"))
}

/// The things named in `owns`: a list, or one text with commas or lines between them.
/// Each is kept once, as written.
fn owned_things(a: &Value) -> Vec<String> {
    let given: Vec<String> = match a.get("owns") {
        Some(Value::String(text)) => text
            .split([',', '，', '、', '\n'])
            .map(str::to_string)
            .collect(),
        _ => args::list(a, "owns"),
    };
    let mut things: Vec<String> = Vec::new();
    for thing in given.iter().map(|t| t.trim()).filter(|t| !t.is_empty()) {
        if !things.iter().any(|kept| kept.eq_ignore_ascii_case(thing)) {
            things.push(thing.to_string());
        }
    }
    things
}

fn join(env: &Env<'_>, a: &Value) -> ToolResult {
    let bot = args::need_bot(env, a, "bot")?;
    let project = args::need_project(env, a, "project")?;
    let joined = env.store.join_project(
        &bot.id,
        &project.id,
        role_arg(a)?.unwrap_or(BotRole::Member),
    )?;
    Ok(Outcome::noted(
        json!({ "bot": bot.name, "project": project.name, "role": joined.role }),
        format!("{} on {}", bot.name, project.name),
    ))
}

fn leave(env: &Env<'_>, a: &Value) -> ToolResult {
    let bot = args::need_bot(env, a, "bot")?;
    let project = args::need_project(env, a, "project")?;
    env.store.leave_project(&bot.id, &project.id)?;
    Ok(Outcome::noted(
        json!({ "bot": bot.name, "project": project.name, "left": true }),
        format!("{} off {}", bot.name, project.name),
    ))
}

fn use_bot(env: &Env<'_>, a: &Value) -> ToolResult {
    args::required(a, "bot")?;
    let bot = args::need_bot(env, a, "bot")?;
    let session_id = env.ctx.session_id.as_deref().ok_or_else(|| {
        ToolError::invalid("this call does not come from a session, so there is nothing to switch")
    })?;
    env.store.touch_session(
        &env.ctx.client,
        session_id,
        &env.ctx.cwd,
        "",
        env.ctx.project_id(),
        None,
    )?;
    env.store
        .set_session_bot(&env.ctx.client, session_id, Some(&bot.id))?;
    Ok(Outcome::noted(
        json!({ "you": bot.name, "duty": bot.duty }),
        format!("session is now {}", bot.name),
    ))
}

fn archive(env: &Env<'_>, a: &Value) -> ToolResult {
    let bot = args::need_bot(env, a, "bot")?;
    let archived = a.get("archived").is_none() || args::flag(a, "archived");
    env.store.set_bot_archived(&bot.id, archived)?;
    Ok(Outcome::noted(
        json!({ "id": bot.id, "archived": archived }),
        match archived {
            true => "bot retired",
            false => "bot brought back",
        },
    ))
}

fn delete(env: &Env<'_>, a: &Value) -> ToolResult {
    args::required(a, "bot")?;
    let bot = args::need_bot(env, a, "bot")?;
    env.store.delete_bot(&bot.id)?;
    Ok(Outcome::noted(
        json!({ "deleted": bot.id }),
        format!("bot {} erased", bot.name),
    ))
}

fn notes(env: &Env<'_>, a: &Value) -> ToolResult {
    let bot = args::need_bot(env, a, "bot")?;
    if env.source == Source::Bot && env.ctx.bot_id() != Some(bot.id.as_str()) {
        return Err(ToolError::not_allowed("a bot's notes are its own"));
    }
    let notes = env.store.list_bot_memory(&bot.id, false)?;
    Ok(Outcome::of(json!({
        "bot": bot.name,
        "notes": notes
            .iter()
            .map(|n| json!({
                "id": n.id,
                "title": n.title,
                "body": rows::preview(&n.body),
                "pinned": n.pinned,
                "updated_at": n.updated_at,
            }))
            .collect::<Vec<_>>(),
    })))
}

fn delete_note(env: &Env<'_>, a: &Value) -> ToolResult {
    let id = args::required(a, "id")?;
    let note = env
        .store
        .get_bot_memory(id)?
        .ok_or_else(|| ToolError::not_found(format!("there is no note {id}")))?;
    if env.source == Source::Bot && env.ctx.bot_id() != Some(note.bot_id.as_str()) {
        return Err(ToolError::not_allowed("a bot's notes are its own"));
    }
    env.store.delete_bot_memory(id)?;
    Ok(Outcome::noted(json!({ "deleted": id }), "note erased"))
}

fn role_arg(a: &Value) -> Result<Option<BotRole>, ToolError> {
    match args::given(a, "role") {
        None => Ok(None),
        Some(raw) => BotRole::parse(raw)
            .map(Some)
            .ok_or_else(|| ToolError::invalid("`role` is lead or member")),
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::testing::*;
    use fuli_ipc::tools::TOOL_MANAGE;
    use serde_json::json;

    #[test]
    fn bots_are_made_joined_and_switched_and_cannot_grant_themselves_rights() {
        let app = app("bots");
        shop_with_mira(&app);
        let otto = bot_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "bot.create", "args": {"name": "Otto", "duty": "reviews"}}),
        )
        .unwrap();
        assert_eq!(
            otto["projects"][0]["role"], "member",
            "the project already has a lead"
        );

        let listed = bot_call(&app, TOOL_MANAGE, json!({"action": "bot.list"})).unwrap();
        assert_eq!(listed["bots"].as_array().unwrap().len(), 2);

        let (code, _) = bot_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "bot.update", "args": {"can_manage": true}}),
        )
        .unwrap_err();
        assert_eq!(code, "not_allowed");
        let renamed = bot_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "bot.update", "args": {"duty": "builds and ships"}}),
        )
        .unwrap();
        assert_eq!(renamed["name"], "Mira");
        assert_eq!(renamed["duty"], "builds and ships");

        let switched = bot_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "bot.use", "args": {"bot": "Otto"}}),
        )
        .unwrap();
        assert_eq!(switched["you"], "Otto");
        let me = bot_call(&app, TOOL_MANAGE, json!({"action": "bot.get"})).unwrap();
        assert_eq!(me["name"], "Otto");

        // Otto cannot read Mira's notes; the person can.
        let (code, _) = bot_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "note.list", "args": {"bot": "Mira"}}),
        )
        .unwrap_err();
        assert_eq!(code, "not_allowed");
        window_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "note.list", "args": {"bot": "Mira"}}),
        )
        .unwrap();

        bot_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "bot.leave", "args": {"bot": "Otto", "project": "Shop"}}),
        )
        .unwrap();
        let left = window_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "bot.list", "args": {"project": "Shop"}}),
        )
        .unwrap();
        assert_eq!(left["bots"].as_array().unwrap().len(), 1);
    }
}
