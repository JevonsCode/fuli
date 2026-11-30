//! Everything an AI client needs to set FULI up and fix it without the desktop window:
//! settings, health check, recent errors explained, and the built-in Bot templates.
//! The desktop app goes through the same functions, so both sides validate alike.

use fuli_adapters::inspect_all_clients;
use fuli_domain::{
    AutonomyLevel, BOT_TEMPLATES, BotTemplate, WorkflowStatus, WorkstreamStatus, find_template,
    rfc3339_hours_ago,
};
use fuli_store::{CheckpointInput, FuliStore, RunLogQuery, StoreError, StoreResult};
use serde_json::{Value, json};

use crate::memory::current_process_memory;

pub const SETTING_AUTONOMY: &str = "autonomy_level";
pub const SETTING_LOCALE: &str = "ui_locale";
pub const SETTING_LINK_TITLES: &str = "fetch_link_titles";
pub const SETTING_CONCIERGE_CLIENT: &str = "concierge_client";
pub const SETTING_CONCIERGE_MODEL: &str = "concierge_model";
/// The concierge's default client for projects that have never run anywhere (a project's own
/// latest session always comes first). `auto` = the first installed CLI.
pub const CONCIERGE_CLIENTS: &[&str] = &[
    "auto",
    "claude-code",
    "codex",
    "opencode",
    "cursor",
    "kiro",
    "pi",
];

pub const SUPPORTED_LOCALES: &[&str] = &["zh-CN", "en-US"];

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

pub fn ui_locale(store: &FuliStore) -> StoreResult<String> {
    Ok(store
        .get_setting(SETTING_LOCALE)?
        // A choice made in Settings wins; until then follow the device language.
        .unwrap_or_else(|| {
            crate::dispatch::default_ui_locale(sys_locale::get_locale().as_deref()).to_string()
        }))
}

/// On unless the user turned it off.
pub fn fetch_link_titles(store: &FuliStore) -> StoreResult<bool> {
    Ok(store.get_setting(SETTING_LINK_TITLES)?.as_deref() != Some("false"))
}

/// The client the concierge starts tasks in; `None` means pick per task.
pub fn concierge_client(store: &FuliStore) -> StoreResult<Option<String>> {
    Ok(store
        .get_setting(SETTING_CONCIERGE_CLIENT)?
        .filter(|c| c != "auto" && CONCIERGE_CLIENTS.contains(&c.as_str())))
}

/// The model the concierge asks for; `None` means the client's own default.
pub fn concierge_model(store: &FuliStore) -> StoreResult<Option<String>> {
    Ok(store
        .get_setting(SETTING_CONCIERGE_MODEL)?
        .and_then(|m| fuli_roundtable::clean_model_name(&m)))
}

/// The one default client: the saved choice, or — the first time — the first installed CLI,
/// remembered so it stays put. `None` when nothing is installed yet.
pub fn default_concierge_client(
    store: &FuliStore,
    installed: impl Fn(&str) -> bool,
) -> StoreResult<Option<String>> {
    if let Some(c) = concierge_client(store)? {
        return Ok(Some(c));
    }
    let never_set = store.get_setting(SETTING_CONCIERGE_CLIENT)?.is_none();
    let found = CONCIERGE_CLIENTS
        .iter()
        .filter(|c| **c != "auto")
        .find(|c| installed(c))
        .map(|c| (*c).to_string());
    if never_set && let Some(ref c) = found {
        store.set_setting(SETTING_CONCIERGE_CLIENT, c)?;
    }
    Ok(found)
}

/// Fill what the request left open. The saved client is only the fallback for a project that
/// has never run anywhere (its own latest session and a client named in the message come
/// first); the model stays the client's own default unless one was saved.
pub fn apply_concierge_defaults(
    store: &FuliStore,
    req: &mut fuli_roundtable::ConciergePreviewRequest,
) -> StoreResult<()> {
    if req.default_client.is_none() {
        req.default_client =
            default_concierge_client(store, fuli_adapters::is_client_cli_available)?;
    }
    if req.model.is_none() {
        req.model = concierge_model(store)?;
    }
    Ok(())
}

pub fn get_settings(store: &FuliStore) -> StoreResult<Value> {
    let clients: Vec<Value> = inspect_all_clients()
        .into_iter()
        .map(|c| {
            json!({
                "client": c.client,
                "name": c.display_name,
                "connected": c.fuli_configured,
                "status": c.connection_label(),
                "cli_ready": c.cli_available,
            })
        })
        .collect();
    Ok(json!({
        SETTING_AUTONOMY: store.get_autonomy_level()?,
        SETTING_LOCALE: ui_locale(store)?,
        SETTING_LINK_TITLES: fetch_link_titles(store)?,
        SETTING_CONCIERGE_CLIENT: concierge_client(store)?.unwrap_or_else(|| "auto".into()),
        SETTING_CONCIERGE_MODEL: concierge_model(store)?.unwrap_or_default(),
        fuli_roundtable::brain::SETTING_CONCIERGE_BRAIN: store
            .get_setting(fuli_roundtable::brain::SETTING_CONCIERGE_BRAIN)?
            .unwrap_or_else(|| "auto".into()),
        "clients": clients,
        "changeable": [
            {
                "key": SETTING_AUTONOMY,
                "values": ["manual", "assist", "auto_routine"],
                "meaning": "AI 提的知识要不要人点头：manual 全部人来确认；assist 给出建议，一键确认；auto_routine 普通事实自动收下（可撤销），红线和冲突仍问人"
            },
            {
                "key": SETTING_LOCALE,
                "values": SUPPORTED_LOCALES,
                "meaning": "桌面窗口的界面语言，下次刷新生效"
            },
            {
                "key": SETTING_LINK_TITLES,
                "values": [true, false],
                "meaning": "在桌面窗口粘贴链接时，是否在后台取一次网页标题"
            },
            {
                "key": SETTING_CONCIERGE_CLIENT,
                "values": CONCIERGE_CLIENTS,
                "meaning": "项目还没在任何客户端里做过时，大管家默认用哪个；项目自己上次用的客户端、消息里点名的客户端都优先于它。auto = 电脑上装的第一个"
            },
            {
                "key": SETTING_CONCIERGE_MODEL,
                "values": "模型名，如 sonnet、opus、gpt-5.5；空字符串 = 用客户端自己的默认模型",
                "meaning": "大管家拉起客户端时指定的模型"
            },
            {
                "key": fuli_roundtable::brain::SETTING_CONCIERGE_BRAIN,
                "values": ["auto", "claude-code", "codex", "opencode", "off"],
                "meaning": "大管家用哪个客户端来想「这句话交给哪个项目、哪个客户端」：它在这个客户端里有一段自己的对话，会记得以前的安排。auto = 电脑上装的第一个；off = 只按规则分"
            }
        ],
        "not_changeable_here": "接入或断开 AI 客户端会改别的软件的配置文件，请让用户在「设置 · AI 客户端」里点开关"
    }))
}

fn parse_bool(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(b) => Some(*b),
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "on" | "1" | "yes" => Some(true),
            "false" | "off" | "0" | "no" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

/// The one place a setting is validated and written, for both MCP and the desktop app.
pub fn update_setting(store: &FuliStore, key: &str, value: &Value) -> StoreResult<Value> {
    let bad = |allowed: &str| {
        StoreError::InvalidInput(format!(
            "{key} 不接受 {value}，可选值：{allowed}（先调用 get_settings 看当前值）"
        ))
    };
    match key.trim() {
        SETTING_AUTONOMY => {
            let level = match value.as_str().map(str::trim) {
                Some("manual") => AutonomyLevel::Manual,
                Some("assist") => AutonomyLevel::Assist,
                Some("auto_routine") => AutonomyLevel::AutoRoutine,
                _ => return Err(bad("manual / assist / auto_routine")),
            };
            store.set_autonomy_level(level)?;
            Ok(json!({ "key": SETTING_AUTONOMY, "value": level, "saved": true }))
        }
        SETTING_LOCALE => {
            let raw = value.as_str().map(str::trim).unwrap_or("");
            let code = SUPPORTED_LOCALES
                .iter()
                .find(|c| c.eq_ignore_ascii_case(raw))
                .ok_or_else(|| bad(&SUPPORTED_LOCALES.join(" / ")))?;
            store.set_setting(SETTING_LOCALE, code)?;
            Ok(json!({ "key": SETTING_LOCALE, "value": code, "saved": true }))
        }
        SETTING_LINK_TITLES => {
            let on = parse_bool(value).ok_or_else(|| bad("true / false"))?;
            store.set_setting(SETTING_LINK_TITLES, if on { "true" } else { "false" })?;
            Ok(json!({ "key": SETTING_LINK_TITLES, "value": on, "saved": true }))
        }
        SETTING_CONCIERGE_CLIENT => {
            let raw = value.as_str().map(str::trim).unwrap_or("");
            let client = CONCIERGE_CLIENTS
                .iter()
                .find(|c| c.eq_ignore_ascii_case(raw))
                .ok_or_else(|| bad(&CONCIERGE_CLIENTS.join(" / ")))?;
            store.set_setting(SETTING_CONCIERGE_CLIENT, client)?;
            Ok(json!({ "key": SETTING_CONCIERGE_CLIENT, "value": client, "saved": true }))
        }
        fuli_roundtable::brain::SETTING_CONCIERGE_BRAIN => {
            let raw = value.as_str().map(str::trim).unwrap_or("");
            let ok = raw == "auto"
                || raw == "off"
                || fuli_roundtable::brain::BRAIN_CLIENTS.contains(&raw);
            if !ok {
                return Err(bad("auto / claude-code / codex / opencode / off"));
            }
            store.set_setting(fuli_roundtable::brain::SETTING_CONCIERGE_BRAIN, raw)?;
            Ok(
                json!({ "key": fuli_roundtable::brain::SETTING_CONCIERGE_BRAIN, "value": raw, "saved": true }),
            )
        }
        SETTING_CONCIERGE_MODEL => {
            let raw = value.as_str().map(str::trim).unwrap_or("");
            let model = if raw.is_empty() {
                String::new()
            } else {
                fuli_roundtable::clean_model_name(raw)
                    .ok_or_else(|| bad("模型名（字母、数字和 . _ : / -，不以 - 开头）或空字符串"))?
            };
            store.set_setting(SETTING_CONCIERGE_MODEL, &model)?;
            Ok(json!({ "key": SETTING_CONCIERGE_MODEL, "value": model, "saved": true }))
        }
        other => Err(StoreError::InvalidInput(format!(
            "没有叫 {other} 的设置，可改的有：{SETTING_AUTONOMY} / {SETTING_LOCALE} / {SETTING_LINK_TITLES} / {SETTING_CONCIERGE_CLIENT} / {SETTING_CONCIERGE_MODEL} / concierge_brain"
        ))),
    }
}

// ---------------------------------------------------------------------------
// Health check
// ---------------------------------------------------------------------------

fn check(item: &str, ok: bool, detail: String) -> Value {
    json!({ "item": item, "status": if ok { "ok" } else { "warn" }, "detail": detail })
}

/// Same rules as `fuli doctor`, judged from inside the background service. The IPC
/// server adds uptime and the desktop-window line (see [`add_daemon_checks`]).
pub fn doctor_report(store: &FuliStore) -> StoreResult<Value> {
    let mem = current_process_memory();
    let mut checks = vec![
        check(
            "后台服务",
            true,
            format!("fuli-context 运行中（进程 {}）", std::process::id()),
        ),
        check(
            "常驻内存",
            mem.within_resident_budget(),
            format!(
                "私有 {:.1} MiB / 工作集 {:.1} MiB，目标 < {} MiB",
                mem.private_mib(),
                mem.working_set_mib(),
                fuli_ipc::RESIDENT_BUDGET_MIB
            ),
        ),
        check(
            "数据库",
            true,
            store
                .db_path()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "内存数据库（测试用）".into()),
        ),
    ];
    for c in inspect_all_clients() {
        let cli = if c.cli_available {
            "命令行可用"
        } else {
            "没找到命令行，只能用收件箱"
        };
        checks.push(json!({
            "item": format!("AI 客户端 · {}", c.display_name),
            // Not connecting a client is a choice, not a fault: only "warn" counts as a problem.
            "status": if c.fuli_configured { "ok" } else { "off" },
            "detail": format!("{}，{cli}（{}）", c.connection_label(), c.config_path),
        }));
    }
    let errors = store
        .search_run_log(&RunLogQuery {
            tag: Some("error".into()),
            since: Some(rfc3339_hours_ago(24)),
            limit: 1,
            ..Default::default()
        })?
        .total_traces;
    checks.push(check(
        "最近 24 小时出错",
        errors == 0,
        if errors == 0 {
            "没有".into()
        } else {
            format!("{errors} 次，调用 explain_last_error 看原因")
        },
    ));
    Ok(finish_report(checks))
}

fn finish_report(checks: Vec<Value>) -> Value {
    let warn = checks.iter().filter(|c| c["status"] == "warn").count();
    json!({
        "summary": if warn == 0 { "一切正常".to_string() } else { format!("有 {warn} 项要注意") },
        "checks": checks,
    })
}

/// Lines only the IPC server knows: how long it has run and the desktop window.
pub fn add_daemon_checks(report: &mut Value, uptime_secs: u64, window: String) {
    let mut checks = report["checks"].as_array().cloned().unwrap_or_default();
    if let Some(first) = checks.first_mut() {
        first["detail"] = json!(format!(
            "{}，已运行 {uptime_secs} 秒",
            first["detail"].as_str().unwrap_or("")
        ));
    }
    checks.insert(1, check("桌面窗口", true, window));
    *report = finish_report(checks);
}

// ---------------------------------------------------------------------------
// Recent errors
// ---------------------------------------------------------------------------

/// A plain next step for the common error texts produced by the dispatcher.
fn error_hint(text: &str) -> &'static str {
    let t = text.to_ascii_lowercase();
    if t.contains("is required") {
        "少传了必填参数，按报错里的参数名补上再调一次"
    } else if t.contains("unknown tool") || t.contains("unknown ui action") || t.contains("op:") {
        "工具名或操作名不对，或者 FULI 版本较旧；重新列一遍工具（tools/list）再选"
    } else if t.contains("not found") {
        "要找的东西不存在，可能被删了或 id 写错；先用列表或搜索工具查到正确的 id"
    } else if t.contains("lock poisoned") {
        "后台服务内部卡住了；请用户执行 fuli stop 后重新打开 FULI"
    } else if t.contains("invalid")
        || t.contains("unsupported")
        || t.contains("不接受")
        || t.contains("没有叫")
    {
        "参数值不在允许范围内，按报错里列出的可选值改"
    } else if t.contains("unreachable") || t.contains("cannot reach") {
        "连不上后台服务；请用户打开 FULI，或执行 fuli status 看看"
    } else {
        "看 error 原文；拿不准就调用 run_doctor 做一次体检"
    }
}

pub fn explain_last_errors(
    store: &FuliStore,
    limit: usize,
    client: Option<&str>,
) -> StoreResult<Value> {
    let limit = limit.clamp(1, 20);
    let res = store.search_run_log(&RunLogQuery {
        tag: Some("error".into()),
        client: client.map(ToOwned::to_owned),
        limit,
        ..Default::default()
    })?;
    let errors: Vec<Value> = res
        .steps
        .iter()
        .rev()
        .filter(|s| s.tag == "error")
        .take(limit)
        .map(|s| {
            json!({
                "when": s.created_at,
                "client": s.client_id,
                "tool": s.tool,
                "error": s.title,
                "detail": s.detail,
                "hint": error_hint(&format!("{} {}", s.title, s.detail)),
            })
        })
        .collect();
    Ok(json!({
        "summary": if errors.is_empty() { "最近没有出错记录".to_string() } else { format!("最近 {} 次出错，最新的在前", errors.len()) },
        "errors": errors,
        "total_matching": res.total_traces,
    }))
}

// ---------------------------------------------------------------------------
// Built-in Bot templates
// ---------------------------------------------------------------------------

fn template_json(t: &BotTemplate) -> Value {
    let lang = |c: &fuli_domain::TemplateCopy| {
        json!({
            "name": c.name,
            "workbench": { "title": c.workbench_title, "slots": c.slots },
            "workflow": if c.steps.is_empty() { Value::Null } else { json!({ "title": c.workflow_title, "steps": c.steps }) },
        })
    };
    json!({ "id": t.id, "zh-CN": lang(&t.zh), "en-US": lang(&t.en) })
}

pub fn list_templates() -> Value {
    json!({
        "templates": BOT_TEMPLATES.iter().map(template_json).collect::<Vec<_>>(),
        "default": fuli_domain::DEFAULT_TEMPLATE_ID,
        "note": "模板只搭结构（空工作台 + 流程步骤），不含具体工作；按 Bot 的回复语言选中文或英文。重复套用不会重复创建。",
    })
}

pub fn template_or_err(id: &str) -> StoreResult<&'static BotTemplate> {
    find_template(id).ok_or_else(|| {
        StoreError::InvalidInput(format!(
            "没有叫 {id} 的模板，可选：{}",
            BOT_TEMPLATES
                .iter()
                .map(|t| t.id)
                .collect::<Vec<_>>()
                .join(" / ")
        ))
    })
}

/// Give a Bot the template's workflow (active) and an empty workbench. Idempotent:
/// anything already there under either language's title is kept, not duplicated.
pub fn apply_template(
    store: &FuliStore,
    agent_id: &str,
    template_id: &str,
    client: &str,
    session_id: &str,
) -> StoreResult<Value> {
    let tpl = template_or_err(template_id)?;
    let agent = store
        .get_agent(agent_id)?
        .ok_or_else(|| StoreError::NotFound(format!("agent {agent_id}")))?;
    let copy = tpl.copy(&agent.reply_lang);

    let mut workflow_created = false;
    let workflow = if tpl.has_workflow() {
        let titles = tpl.workflow_titles();
        match store
            .list_workflows(Some(&agent.id))?
            .into_iter()
            .find(|w| titles.contains(&w.title.as_str()))
        {
            Some(existing) => Some(existing),
            None => {
                workflow_created = true;
                let steps: Vec<String> = copy.steps.iter().map(|s| s.to_string()).collect();
                Some(store.upsert_workflow(
                    None,
                    &agent.id,
                    copy.workflow_title,
                    &copy.workflow_summary(),
                    &steps,
                    WorkflowStatus::Active,
                )?)
            }
        }
    } else {
        None
    };

    let titles = tpl.workbench_titles();
    let mut workbench_created = false;
    let workbench = match store
        .list_workstreams(Some(&agent.id), false)?
        .into_iter()
        .find(|w| titles.contains(&w.title.as_str()))
    {
        Some(existing) => existing,
        None => {
            workbench_created = true;
            store
                .checkpoint_workstream(CheckpointInput {
                    workstream_id: None,
                    agent_id: agent.id.clone(),
                    title: Some(copy.workbench_title.to_string()),
                    status: Some(WorkstreamStatus::Active),
                    worktree_path: None,
                    branch_name: None,
                    goal: copy.workbench_title.to_string(),
                    current_state: copy.workbench_state(),
                    decisions: Vec::new(),
                    next_steps: Vec::new(),
                    reused_refs: Vec::new(),
                    source_client: client.to_string(),
                    source_session_id: session_id.to_string(),
                })?
                .0
        }
    };

    Ok(json!({
        "template": tpl.id,
        "agent_id": agent.id,
        "workflow": workflow,
        "workbench": workbench,
        "created": { "workflow": workflow_created, "workbench": workbench_created },
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dispatch::dispatch_tool;
    use fuli_search::IdleUnloadVectorCache;

    fn call(store: &FuliStore, tool: &str, args: Value) -> StoreResult<Value> {
        dispatch_tool(
            store,
            &IdleUnloadVectorCache::new(),
            tool,
            "codex",
            "s1",
            &args,
        )
    }

    #[test]
    fn create_agent_with_template_builds_workflow_and_workbench_once() {
        let store = FuliStore::open_in_memory().unwrap();
        let out = call(
            &store,
            "create_agent",
            json!({ "name": "Shop", "replyLang": "en-US", "template": "coding" }),
        )
        .unwrap();
        let agent_id = out["agent"]["id"].as_str().unwrap().to_string();
        assert_eq!(out["template"]["workflow"]["title"], "Coding workflow");
        assert_eq!(out["template"]["workflow"]["status"], "active");
        assert_eq!(
            out["template"]["workflow"]["steps"],
            json!([
                "Read the requirements",
                "Change the code",
                "Run the tests",
                "Commit"
            ])
        );
        let ws_id = out["template"]["workbench"]["id"].as_str().unwrap();
        let cp = store
            .latest_checkpoint_for_workstream(ws_id)
            .unwrap()
            .unwrap();
        assert!(cp.current_state.contains("Test results: (empty)"));

        // Re-applying keeps the same rows.
        let again = call(
            &store,
            "apply_template",
            json!({ "agentId": agent_id, "template": "coding" }),
        )
        .unwrap();
        assert_eq!(
            again["created"],
            json!({ "workflow": false, "workbench": false })
        );
        assert_eq!(store.list_workflows(Some(&agent_id)).unwrap().len(), 1);
        assert_eq!(
            store
                .list_workstreams(Some(&agent_id), false)
                .unwrap()
                .len(),
            1
        );

        // A second template adds its own pieces next to the first.
        let dbg = call(
            &store,
            "apply_template",
            json!({ "agentId": agent_id, "template": "debugging" }),
        )
        .unwrap();
        assert_eq!(dbg["created"]["workflow"], true);
        assert_eq!(store.list_workflows(Some(&agent_id)).unwrap().len(), 2);
    }

    #[test]
    fn blank_template_has_a_todo_workbench_and_no_workflow() {
        let store = FuliStore::open_in_memory().unwrap();
        let out = call(
            &store,
            "create_agent",
            json!({ "name": "随手记", "template": "blank" }),
        )
        .unwrap();
        assert!(out["template"]["workflow"].is_null());
        assert_eq!(out["template"]["workbench"]["title"], "待办");
        let id = out["agent"]["id"].as_str().unwrap();
        assert!(store.list_workflows(Some(id)).unwrap().is_empty());
    }

    #[test]
    fn unknown_template_is_rejected_before_any_bot_is_created() {
        let store = FuliStore::open_in_memory().unwrap();
        let err = call(
            &store,
            "create_agent",
            json!({ "name": "X", "template": "hr" }),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("coding"), "{err}");
        assert!(store.list_agents(false).unwrap().is_empty());
        // Without a template nothing extra is made (older callers keep their behaviour).
        let out = call(&store, "create_agent", json!({ "name": "Plain" })).unwrap();
        assert!(out.get("template").is_none());
        assert!(
            store
                .list_workstreams(Some(out["agent"]["id"].as_str().unwrap()), false)
                .unwrap()
                .is_empty()
        );
        assert!(call(&store, "apply_template", json!({ "template": "coding" })).is_err());
    }

    #[test]
    fn list_templates_returns_five_bilingual_templates() {
        let store = FuliStore::open_in_memory().unwrap();
        let out = call(&store, "list_templates", json!({})).unwrap();
        let list = out["templates"].as_array().unwrap();
        assert_eq!(list.len(), 5);
        assert_eq!(list[1]["zh-CN"]["name"], "查问题");
        assert_eq!(list[1]["en-US"]["workflow"]["steps"][4], "Regression check");
    }

    #[test]
    fn settings_round_trip_with_the_same_validation_as_the_ui() {
        let store = FuliStore::open_in_memory().unwrap();
        let s = call(&store, "get_settings", json!({})).unwrap();
        assert_eq!(s["autonomy_level"], "manual");
        assert_eq!(s["ui_locale"], "zh-CN");
        assert_eq!(s["fetch_link_titles"], true);
        assert!(s["clients"].is_array());

        call(
            &store,
            "update_setting",
            json!({ "key": "autonomy_level", "value": "auto_routine" }),
        )
        .unwrap();
        call(
            &store,
            "update_setting",
            json!({ "key": "ui_locale", "value": "en-us" }),
        )
        .unwrap();
        call(
            &store,
            "update_setting",
            json!({ "key": "fetch_link_titles", "value": false }),
        )
        .unwrap();
        let s = call(&store, "get_settings", json!({})).unwrap();
        assert_eq!(s["autonomy_level"], "auto_routine");
        assert_eq!(s["ui_locale"], "en-US");
        assert_eq!(s["fetch_link_titles"], false);

        for (k, v) in [
            ("autonomy_level", json!("yolo")),
            ("ui_locale", json!("fr-FR")),
            ("fetch_link_titles", json!("maybe")),
            ("db_path", json!("/tmp/x")),
        ] {
            assert!(
                call(&store, "update_setting", json!({ "key": k, "value": v })).is_err(),
                "{k} rejected"
            );
        }
        // Nothing changed by the rejected writes.
        assert_eq!(
            call(&store, "get_settings", json!({})).unwrap()["autonomy_level"],
            "auto_routine"
        );
        // The desktop app's own actions go through the same check.
        let cache = IdleUnloadVectorCache::new();
        assert!(
            crate::dispatch::handle_ui_action(
                &store,
                &cache,
                "set_autonomy_level",
                &json!({ "level": "yolo" })
            )
            .is_err()
        );
        crate::dispatch::handle_ui_action(
            &store,
            &cache,
            "update_setting",
            &json!({ "key": "fetch_link_titles", "value": true }),
        )
        .unwrap();
        assert!(fetch_link_titles(&store).unwrap());
    }

    #[test]
    fn doctor_and_error_explanations_work_from_the_store() {
        let store = FuliStore::open_in_memory().unwrap();
        let report = call(&store, "run_doctor", json!({})).unwrap();
        let items: Vec<_> = report["checks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["item"].as_str().unwrap().to_string())
            .collect();
        assert!(items.contains(&"常驻内存".to_string()));
        assert!(items.contains(&"最近 24 小时出错".to_string()));

        let mut with_window = report.clone();
        add_daemon_checks(&mut with_window, 42, "未打开".into());
        assert_eq!(with_window["checks"][1]["item"], "桌面窗口");
        assert!(
            with_window["checks"][0]["detail"]
                .as_str()
                .unwrap()
                .contains("42 秒")
        );

        let none = call(&store, "explain_last_error", json!({})).unwrap();
        assert_eq!(none["summary"], "最近没有出错记录");

        // A failed AI call lands in the run log; explain_last_error reads it back.
        let args = json!({});
        let err = call(&store, "resume_workstream", args.clone())
            .unwrap_err()
            .to_string();
        crate::run_trace::record_tool(
            &store,
            "codex",
            "s1",
            "resume_workstream",
            &args,
            Err(&err),
            10,
        );
        let out = call(&store, "explain_last_error", json!({ "limit": 3 })).unwrap();
        let first = &out["errors"][0];
        assert_eq!(first["tool"], "resume_workstream");
        assert!(
            first["hint"].as_str().unwrap().contains("必填参数"),
            "{first}"
        );
        let report = call(&store, "run_doctor", json!({})).unwrap();
        let errors_line = report["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["item"] == "最近 24 小时出错")
            .unwrap();
        assert_eq!(errors_line["status"], "warn");
        assert_ne!(report["summary"], "一切正常");
    }

    #[test]
    fn concierge_client_and_model_fill_only_what_the_request_left_open() {
        let store = FuliStore::open_in_memory().unwrap();
        let req = |client: Option<&str>| fuli_roundtable::ConciergePreviewRequest {
            prompt: "看看进度".into(),
            override_client: client.map(Into::into),
            ..Default::default()
        };
        // First run: the first installed CLI becomes the default and is remembered.
        let only_codex = |c: &str| c == "codex";
        assert_eq!(
            default_concierge_client(&store, only_codex)
                .unwrap()
                .as_deref(),
            Some("codex")
        );
        assert_eq!(
            default_concierge_client(&store, |_| false)
                .unwrap()
                .as_deref(),
            Some("codex"),
            "stays put once detected"
        );

        update_setting(&store, SETTING_CONCIERGE_CLIENT, &json!("opencode")).unwrap();
        update_setting(&store, SETTING_CONCIERGE_MODEL, &json!("gpt-5.5")).unwrap();
        let mut r = req(None);
        apply_concierge_defaults(&store, &mut r).unwrap();
        // Only a fallback: it never overrides the project's own latest client.
        assert_eq!(r.override_client, None);
        assert_eq!(r.default_client.as_deref(), Some("opencode"));
        assert_eq!(r.model.as_deref(), Some("gpt-5.5"));
        // A client picked for this one request is kept as is.
        let mut r = req(Some("claude-code"));
        apply_concierge_defaults(&store, &mut r).unwrap();
        assert_eq!(r.override_client.as_deref(), Some("claude-code"));

        assert!(update_setting(&store, SETTING_CONCIERGE_CLIENT, &json!("cursor")).is_ok());
        assert!(update_setting(&store, SETTING_CONCIERGE_CLIENT, &json!("vim")).is_err());
        assert!(update_setting(&store, SETTING_CONCIERGE_MODEL, &json!("--yolo")).is_err());
        // Empty model = back to the client default; auto = pick per task.
        update_setting(&store, SETTING_CONCIERGE_MODEL, &json!("")).unwrap();
        update_setting(&store, SETTING_CONCIERGE_CLIENT, &json!("auto")).unwrap();
        let s = get_settings(&store).unwrap();
        assert_eq!(s[SETTING_CONCIERGE_CLIENT], "auto");
        assert_eq!(s[SETTING_CONCIERGE_MODEL], "");
    }
}
