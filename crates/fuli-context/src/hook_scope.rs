//! Which conversations FULI takes part in.
//!
//! A client can be connected for every conversation (`all`, the default), or only for the
//! projects and conversations the person switched on (`selected`). In `selected` mode a
//! conversation that is not switched on gets nothing from FULI and nothing is recorded:
//! the hook answers empty and the MCP server lists no tools. Old FULI or other tools in
//! the same client keep working as before.
//!
//! Switch a conversation on by sending "fuli 开启记录" (or "fuli on") in it; switch a
//! project on from its card in the FULI window (its child FULI Bots come with it).

use std::collections::BTreeSet;

use fuli_domain::{AgentResolution, SessionControlMode};
use fuli_store::{FuliStore, StoreError, StoreResult};
use serde_json::{Value, json};

pub const SCOPE_ALL: &str = "all";
pub const SCOPE_SELECTED: &str = "selected";
const AGENTS_KEY: &str = "hook_enabled_agents";
const SESSIONS_KEY: &str = "hook_enabled_sessions";

fn scope_key(client: &str) -> String {
    format!("hook_scope.{client}")
}

pub fn client_scope(store: &FuliStore, client: &str) -> StoreResult<String> {
    Ok(store
        .get_setting(&scope_key(client))?
        .filter(|s| s == SCOPE_SELECTED)
        .unwrap_or_else(|| SCOPE_ALL.into()))
}

pub fn set_client_scope(store: &FuliStore, client: &str, scope: &str) -> StoreResult<()> {
    if scope != SCOPE_ALL && scope != SCOPE_SELECTED {
        return Err(StoreError::InvalidInput(format!(
            "scope must be {SCOPE_ALL} or {SCOPE_SELECTED}"
        )));
    }
    store.set_setting(&scope_key(client), scope)
}

fn read_set(store: &FuliStore, key: &str) -> StoreResult<BTreeSet<String>> {
    Ok(store
        .get_setting(key)?
        .and_then(|raw| serde_json::from_str::<BTreeSet<String>>(&raw).ok())
        .unwrap_or_default())
}

fn write_set(store: &FuliStore, key: &str, set: &BTreeSet<String>) -> StoreResult<()> {
    store.set_setting(key, &serde_json::to_string(set)?)
}

fn session_key(client: &str, session: &str) -> String {
    format!("{client}\u{1f}{session}")
}

pub fn enabled_agents(store: &FuliStore) -> StoreResult<BTreeSet<String>> {
    read_set(store, AGENTS_KEY)
}

pub fn set_agent_enabled(store: &FuliStore, agent_id: &str, on: bool) -> StoreResult<()> {
    let mut set = read_set(store, AGENTS_KEY)?;
    if on {
        set.insert(agent_id.to_string());
    } else {
        set.remove(agent_id);
    }
    write_set(store, AGENTS_KEY, &set)
}

pub fn set_session_enabled(
    store: &FuliStore,
    client: &str,
    session: &str,
    on: bool,
) -> StoreResult<()> {
    let mut set = read_set(store, SESSIONS_KEY)?;
    let key = session_key(client, session);
    if on {
        set.insert(key);
    } else {
        set.remove(&key);
    }
    write_set(store, SESSIONS_KEY, &set)
}

/// Whether FULI takes part in this conversation.
pub fn allowed(store: &FuliStore, client: &str, session: Option<&str>, cwd: &str) -> bool {
    if client_scope(store, client).ok().as_deref() != Some(SCOPE_SELECTED) {
        return true;
    }
    if let Some(s) = session
        && read_set(store, SESSIONS_KEY)
            .map(|set| set.contains(&session_key(client, s)))
            .unwrap_or(false)
    {
        return true;
    }
    let agents = match read_set(store, AGENTS_KEY) {
        Ok(a) if !a.is_empty() => a,
        _ => return false,
    };
    let Ok((AgentResolution::Matched { agent, .. }, _)) = store.resolve_agent_by_cwd(cwd) else {
        return false;
    };
    if agents.contains(&agent.id) {
        return true;
    }
    // A switched-on project brings its child FULI Bots.
    store
        .agent_ancestors(&agent.id)
        .map(|up| up.iter().any(|a| agents.contains(&a.id)))
        .unwrap_or(false)
}

/// The hook gate. "fuli 开启记录" switches a conversation on (and is then handled as usual);
/// "fuli 关闭记录" in a switched-on conversation also takes it off the list.
pub fn admit_hook(
    store: &FuliStore,
    client: &str,
    session: Option<&str>,
    cwd: &str,
    event: &str,
    prompt: Option<&str>,
) -> bool {
    let command = if event == "prompt" {
        prompt.and_then(crate::dispatch::session_command).map(|c| c.0)
    } else {
        None
    };
    let selected = client_scope(store, client).ok().as_deref() == Some(SCOPE_SELECTED);
    if selected
        && let (Some(s), Some(mode)) = (session, command)
    {
        let _ = set_session_enabled(store, client, s, mode == SessionControlMode::Normal);
        if mode == SessionControlMode::Normal {
            return true;
        }
    }
    allowed(store, client, session, cwd) || (selected && command.is_some())
}

/// What the window and `get_settings` show.
pub fn overview(store: &FuliStore) -> StoreResult<Value> {
    let mut scopes = serde_json::Map::new();
    for c in ["claude-code", "codex", "cursor", "opencode"] {
        scopes.insert(c.into(), json!(client_scope(store, c)?));
    }
    Ok(json!({
        "scopes": scopes,
        "agents": enabled_agents(store)?,
        "sessions": read_set(store, SESSIONS_KEY)?
            .into_iter()
            .map(|k| k.replace('\u{1f}', ":"))
            .collect::<Vec<_>>(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fuli_domain::{BindingKind, BindingRole, LIFESPAN_LONG};

    #[test]
    fn selected_mode_only_lets_in_switched_on_projects_and_conversations() {
        let s = FuliStore::open_in_memory().unwrap();
        let act = s.create_agent("活动承接", "", "zh-CN", "").unwrap();
        let half = s
            .create_child_agent(&act.id, "Halfday", "", LIFESPAN_LONG)
            .unwrap();
        let other = s.create_agent("复利", "", "zh-CN", "").unwrap();
        s.bind_agent(&act.id, BindingKind::DirPath, "/w/act", BindingRole::Own, "local")
            .unwrap();
        s.bind_agent(&half.id, BindingKind::DirPath, "/w/half", BindingRole::Own, "local")
            .unwrap();
        s.bind_agent(&other.id, BindingKind::DirPath, "/w/fuli", BindingRole::Own, "local")
            .unwrap();

        // Default: every conversation.
        assert!(allowed(&s, "claude-code", Some("s1"), "/w/fuli"));

        set_client_scope(&s, "claude-code", SCOPE_SELECTED).unwrap();
        assert!(!allowed(&s, "claude-code", Some("s1"), "/w/fuli"));
        // Other clients are not affected.
        assert!(allowed(&s, "opencode", Some("s1"), "/w/fuli"));

        set_agent_enabled(&s, &act.id, true).unwrap();
        assert!(allowed(&s, "claude-code", Some("s2"), "/w/act"));
        assert!(allowed(&s, "claude-code", Some("s3"), "/w/half"), "children come along");
        assert!(!allowed(&s, "claude-code", Some("s1"), "/w/fuli"));

        // One conversation switched on by its own command.
        assert!(admit_hook(&s, "claude-code", Some("s1"), "/w/fuli", "prompt", Some("fuli 开启记录")));
        assert!(allowed(&s, "claude-code", Some("s1"), "/w/fuli"));
        assert!(!allowed(&s, "claude-code", Some("s9"), "/w/fuli"));
        // An ordinary message in a conversation that is off: nothing.
        assert!(!admit_hook(&s, "claude-code", Some("s9"), "/w/fuli", "prompt", Some("hi")));
        // Off again.
        admit_hook(&s, "claude-code", Some("s1"), "/w/fuli", "prompt", Some("fuli off"));
        assert!(!allowed(&s, "claude-code", Some("s1"), "/w/fuli"));
    }
}
