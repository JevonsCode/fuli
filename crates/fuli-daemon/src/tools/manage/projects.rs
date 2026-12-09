//! Projects: what the person works on, and which folders belong to each.
//! FULI never makes a project on its own; these actions run only when someone asks.

use serde_json::{Value, json};

use fuli_domain::{BotRole, DirKind, Project};

use super::super::{Env, Outcome, ToolError, ToolResult, args, rows};
use super::{Action, Tier};

pub const ACTIONS: &[Action] = &[
    Action {
        name: "project.list",
        tier: Tier::Read,
        about: "Every project.",
        args: "archived (bool, include archived ones)",
        run: list,
    },
    Action {
        name: "project.get",
        tier: Tier::Read,
        about: "One project with its folders and bots.",
        args: "project (id or name; default: this folder's project)",
        run: get,
    },
    Action {
        name: "project.create",
        tier: Tier::Write,
        about: "Make a project. Only when the person asked for it.",
        args: "name, about, dir (a folder path) or here (bool: the current folder), bot (name of its lead bot, made if new), duty",
        run: create,
    },
    Action {
        name: "project.update",
        tier: Tier::Write,
        about: "Rename a project or change what it is about.",
        args: "project, name, about",
        run: update,
    },
    Action {
        name: "project.archive",
        tier: Tier::Write,
        about: "Put a project away, or bring it back.",
        args: "project, archived (bool, default true)",
        run: archive,
    },
    Action {
        name: "project.add_dir",
        tier: Tier::Write,
        about: "Add a folder or a Git address to a project.",
        args: "project, dir (path) or git_remote (address) or here (bool)",
        run: add_dir,
    },
    Action {
        name: "project.remove_dir",
        tier: Tier::Write,
        about: "Take a folder or Git address off a project.",
        args: "dir_id (from project.get)",
        run: remove_dir,
    },
    Action {
        name: "project.delete",
        tier: Tier::Admin,
        about: "Erase a project and what belongs only to it.",
        args: "project",
        run: delete,
    },
];

fn list(env: &Env<'_>, a: &Value) -> ToolResult {
    let projects = env.store.list_projects(args::flag(a, "archived"))?;
    Ok(Outcome::of(json!({
        "projects": projects.iter().map(rows::project).collect::<Vec<_>>(),
    })))
}

fn get(env: &Env<'_>, a: &Value) -> ToolResult {
    let project = args::need_project(env, a, "project")?;
    Ok(Outcome::of(describe(env, &project)?))
}

fn describe(env: &Env<'_>, project: &Project) -> Result<Value, ToolError> {
    let dirs = env.store.list_project_dirs(&project.id)?;
    let bots = env.store.bots_of_project(&project.id)?;
    let mut data = rows::project(project);
    data["dirs"] = dirs
        .iter()
        .map(|d| json!({ "id": d.id, "kind": d.kind, "where": d.canonical_key }))
        .collect();
    data["bots"] = bots
        .iter()
        .map(
            |(bot, role)| json!({ "id": bot.id, "name": bot.name, "duty": bot.duty, "role": role }),
        )
        .collect();
    Ok(data)
}

fn create(env: &Env<'_>, a: &Value) -> ToolResult {
    let store = env.store;
    let name = args::required(a, "name")?;
    if store.find_project_by_name(name)?.is_some() {
        return Err(ToolError::invalid(format!(
            "a project named {name} already exists"
        )));
    }
    let project = store.in_transaction(|s| {
        let project = s.create_project(name, args::text(a, "about"))?;
        if let Some(dir) = folder_arg(env, a) {
            s.add_project_dir(&project.id, DirKind::DirPath, &dir, "")?;
            // The repository's address too, so another checkout of it is recognised.
            if let Some(remote) = env.app.git_remote(&dir) {
                s.add_project_dir(&project.id, DirKind::GitRemote, &remote, "")?;
            }
        }
        if let Some(bot_name) = args::given(a, "bot") {
            let bot = match s.find_bot_by_name(bot_name)? {
                Some(bot) => bot,
                None => s.create_bot(bot_name, args::text(a, "duty"), "", None)?,
            };
            s.join_project(&bot.id, &project.id, BotRole::Lead)?;
        }
        Ok(project)
    })?;
    Ok(Outcome::noted(
        describe(env, &project)?,
        format!("project {} made", project.name),
    ))
}

fn update(env: &Env<'_>, a: &Value) -> ToolResult {
    let project = args::need_project(env, a, "project")?;
    let updated = env.store.update_project(
        &project.id,
        args::given(a, "name"),
        a.get("about").and_then(Value::as_str),
    )?;
    Ok(Outcome::noted(rows::project(&updated), "project updated"))
}

fn archive(env: &Env<'_>, a: &Value) -> ToolResult {
    let project = args::need_project(env, a, "project")?;
    let archived = a.get("archived").is_none() || args::flag(a, "archived");
    env.store.set_project_archived(&project.id, archived)?;
    Ok(Outcome::noted(
        json!({ "id": project.id, "archived": archived }),
        match archived {
            true => "project put away",
            false => "project brought back",
        },
    ))
}

fn add_dir(env: &Env<'_>, a: &Value) -> ToolResult {
    let project = args::need_project(env, a, "project")?;
    let added = match (args::given(a, "git_remote"), folder_arg(env, a)) {
        (Some(remote), _) => {
            env.store
                .add_project_dir(&project.id, DirKind::GitRemote, remote, "")?
        }
        (None, Some(dir)) => env
            .store
            .add_project_dir(&project.id, DirKind::DirPath, &dir, "")?,
        (None, None) => {
            return Err(ToolError::invalid("give `dir`, `git_remote`, or `here`"));
        }
    };
    Ok(Outcome::noted(
        json!({ "id": added.id, "kind": added.kind, "where": added.canonical_key }),
        format!("added to {}", project.name),
    ))
}

fn remove_dir(env: &Env<'_>, a: &Value) -> ToolResult {
    env.store.remove_project_dir(args::required(a, "dir_id")?)?;
    Ok(Outcome::noted(
        json!({ "removed": true }),
        "folder taken off",
    ))
}

fn delete(env: &Env<'_>, a: &Value) -> ToolResult {
    // No default here: erasing must name what it erases.
    args::required(a, "project")?;
    let project = args::need_project(env, a, "project")?;
    env.store.delete_project(&project.id)?;
    Ok(Outcome::noted(
        json!({ "deleted": project.id }),
        format!("project {} erased", project.name),
    ))
}

/// The folder an action names: `dir`, or the caller's own folder when `here` is set.
fn folder_arg(env: &Env<'_>, a: &Value) -> Option<String> {
    args::given(a, "dir").map(str::to_string).or_else(|| {
        (args::flag(a, "here") && !env.ctx.cwd.trim().is_empty()).then(|| env.ctx.cwd.clone())
    })
}

#[cfg(test)]
mod tests {
    use super::super::super::testing::*;
    use fuli_ipc::tools::TOOL_MANAGE;
    use serde_json::json;

    #[test]
    fn a_project_is_made_with_its_folder_and_lead_bot_then_found_from_that_folder() {
        let app = app("projects");
        let made = call_as(
            &app,
            "mcp",
            "codex",
            Some("s1"),
            "/work/blog",
            TOOL_MANAGE,
            json!({"action": "project.create", "args": {"name": "Blog", "about": "writes posts", "here": true, "bot": "Pia", "duty": "writes"}}),
        )
        .unwrap();
        assert_eq!(made["dirs"][0]["where"], "/work/blog");
        assert_eq!(made["bots"][0]["name"], "Pia");
        assert_eq!(made["bots"][0]["role"], "lead");

        let seen = call_as(
            &app,
            "mcp",
            "codex",
            Some("s2"),
            "/work/blog/posts",
            TOOL_MANAGE,
            json!({"action": "project.get"}),
        )
        .unwrap();
        assert_eq!(seen["name"], "Blog");

        let (code, _) = bot_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "project.create", "args": {"name": "blog"}}),
        )
        .unwrap_err();
        assert_eq!(code, "invalid", "names are unique whatever their case");

        window_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "project.archive", "args": {"project": "Blog"}}),
        )
        .unwrap();
        assert!(
            window_call(&app, TOOL_MANAGE, json!({"action": "project.list"})).unwrap()["projects"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            window_call(
                &app,
                TOOL_MANAGE,
                json!({"action": "project.list", "args": {"archived": true}})
            )
            .unwrap()["projects"][0]["archived"],
            true
        );
        let (code, _) =
            window_call(&app, TOOL_MANAGE, json!({"action": "project.delete"})).unwrap_err();
        assert_eq!(code, "invalid", "erasing needs the project named");
    }
}
