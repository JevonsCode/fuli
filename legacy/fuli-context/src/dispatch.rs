use std::fs;

use fuli_adapters::{
    ClientKind, inspect_all_clients, remove_setup, resolve_fuli_cli_path, run_setup,
};
use fuli_delivery::{
    compute_entry_delivery, compute_entry_delivery_opts, handle_pre_compact, record_search_delivery,
};
use fuli_domain::{
    AgentResolution, AutonomyLevel, BindingKind, BindingRole, ConstraintClass, DecisionRecord,
    HumanFeedback, KbItemStatus, KbItemType, KbLinkType, LinkAuthority, PreferenceAspect,
    ReusedRef, RuleApplicability, RuleAuthority, RuleScope, RuleStatus, SessionControlMode,
    WorkflowStatus, WorkstreamStatus, now_rfc3339,
};
use fuli_dreaming::run_layer1_scan;
use fuli_roundtable::{
    AskAgentInput, AskAgentPlan, ConciergeDispatchMode, ConciergePreviewRequest, ConciergeTask,
    ask_agent_routed, build_bot_session_ledgers, check_inbox, check_inbox_for_turn,
    hydrate_persisted_concierge_tasks, prepare_ask_agent, preview_concierge_route,
    record_concierge_route_correction, reply_inbox, sync_local_sessions_into_store,
};
use fuli_search::{IdleUnloadVectorCache, SearchOptions, search_knowledge_federated};
use fuli_store::{
    CheckpointInput, FuliStore, MergeUndo, PortableExportBundle, StoreError, StoreResult,
    UpsertKbItemInput, UpsertRuleInput,
};
use serde_json::{Value, json};

use crate::ai_control;

pub fn handle_hook_event(
    store: &FuliStore,
    client: &str,
    event: &str,
    cwd: &str,
    session_id: Option<&str>,
    user_prompt: Option<&str>,
) -> StoreResult<(String, Value)> {
    let sess = session_id.unwrap_or("default");
    match event {
        "pre_compact" | "compact" => {
            let epoch = handle_pre_compact(store, client, sess)?;
            let summary =
                format!("FULI 已更新上下文纪元 (epoch={epoch})，下轮对话将自动重新注入生效规矩。");
            Ok((
                summary,
                json!({ "event": "pre_compact", "client": client, "session_id": sess, "context_epoch": epoch }),
            ))
        }
        "stop" => {
            let matched_agent_id = match store.resolve_agent_by_cwd(cwd).ok().map(|r| r.0) {
                Some(AgentResolution::Matched { agent, .. }) => Some(agent.id),
                _ => None,
            };
            let pending_inbox =
                check_inbox_for_turn(store, client, sess, matched_agent_id.as_deref(), 10)?;
            let summary = if pending_inbox.is_empty() {
                format!("FULI 已记录 {client} 本轮结束状态。")
            } else {
                format!("FULI 圆桌收件箱有 {} 条待回复问询。", pending_inbox.len())
            };
            Ok((
                summary,
                json!({ "event": "stop", "pending_inbox": pending_inbox }),
            ))
        }
        _ => {
            // A built-in command turn delivers nothing, so nothing counts as already sent.
            if let Some((mode, notice)) = user_prompt.and_then(session_command) {
                let agent = match store.resolve_agent_by_cwd(cwd).map(|r| r.0) {
                    Ok(AgentResolution::Matched { agent, .. }) => Some(agent),
                    _ => None,
                };
                store.upsert_session(
                    client,
                    sess,
                    agent.as_ref().map(|a| a.id.as_str()),
                    None,
                    cwd,
                    None,
                )?;
                store.set_session_control_mode(client, sess, mode)?;
                let resolution = match agent {
                    Some(a) => json!({ "status": "matched", "agent": a }),
                    None => json!({ "status": "unmatched" }),
                };
                return Ok((
                    notice.to_string(),
                    json!({
                        "client_id": client,
                        "session_id": sess,
                        "control_mode": mode.as_str(),
                        "agent_resolution": resolution,
                        "session_command": true,
                        "session_notice": notice,
                    }),
                ));
            }
            let packet = compute_entry_delivery(
                store,
                client,
                sess,
                cwd,
                None,
                None,
                user_prompt,
                "hook_prompt",
            )?;
            let summary = format_hook_summary(&packet);
            Ok((summary, serde_json::to_value(&packet)?))
        }
    }
}

/// Built-in commands typed as the whole message, in any client: turn FULI's record of this
/// session off, pause it, or turn it back on.
pub fn session_command(prompt: &str) -> Option<(SessionControlMode, &'static str)> {
    let t: String = prompt
        .trim()
        .trim_start_matches('/')
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("");
    let rest = t.strip_prefix("fuli")?;
    let rest = rest.trim_start_matches([':', '：', '-', '_']);
    match rest {
        "off" | "close" | "关闭" | "关闭记录" | "停止记录" | "不要记录" | "别记录" | "关掉记录" => Some((
            SessionControlMode::Disabled,
            "FULI 已关闭这个会话的记录：之后不再记下这里说的话，也不再给它带项目上下文。想恢复就发「fuli 恢复记录」。",
        )),
        "pause" | "暂停" | "暂停记录" => Some((
            SessionControlMode::CapturePaused,
            "FULI 已暂停记录这个会话：项目上下文照常带上，但这里说的话不再记下。想恢复就发「fuli 恢复记录」。",
        )),
        "on" | "resume" | "恢复" | "恢复记录" | "打开记录" | "开始记录" | "继续记录" | "开启"
        | "开启记录" | "打开" => Some((
            SessionControlMode::Normal,
            "FULI 已在这个会话里开启：之后会带上项目上下文，并记下这里做的事。想关掉就发「fuli 关闭记录」。",
        )),
        _ => None,
    }
}

fn format_hook_summary(packet: &fuli_delivery::EntryContextPacket) -> String {
    let agent_part = match &packet.agent_resolution {
        AgentResolution::Matched { agent, .. } => format!("FULI Bot: {}", agent.name),
        AgentResolution::Ambiguous { candidates, .. } => {
            format!("待确认项目 ({} 个候选)", candidates.len())
        }
        AgentResolution::Unmatched => "未绑定项目".to_string(),
    };
    let mut parts = vec![agent_part];
    if !packet.hard_rules.is_empty() {
        parts.push(format!("下发红线 {} 条", packet.hard_rules.len()));
    }
    if !packet.preferences.is_empty() {
        parts.push(format!("下发偏好 {} 条", packet.preferences.len()));
    }
    if packet.dedup_skipped_count > 0 {
        parts.push(format!("已去重跳过 {} 条", packet.dedup_skipped_count));
    }
    if !packet.rule_conflicts.is_empty() {
        parts.push(format!("发现规则冲突 {} 处", packet.rule_conflicts.len()));
    }
    if !packet.open_workstreams.is_empty() {
        parts.push(format!("进行中工作线 {} 条", packet.open_workstreams.len()));
    }
    if !packet.pending_inbox.is_empty() {
        parts.push(format!("圆桌待回复 {} 条", packet.pending_inbox.len()));
    }
    if let Some(ref hint) = packet.remember_hint {
        parts.push(hint.clone());
    }
    parts.join(" · ")
}

/// Dispatch every MCP tool (see `fuli-cli` `mcp_tool_definitions`) against the local SQLite kernel and pluggable modules.
pub fn dispatch_tool(
    store: &FuliStore,
    vector_cache: &IdleUnloadVectorCache,
    tool: &str,
    default_client: &str,
    default_session: &str,
    args: &Value,
) -> StoreResult<Value> {
    let client = str_arg(args, &["client", "clientId"]).unwrap_or(default_client);
    let session_id = str_arg(args, &["sessionId", "session_id"]).unwrap_or(default_session);

    match tool {
        "resolve_context" => {
            let cwd = str_arg(args, &["cwd", "projectPath"]).unwrap_or(".");
            let agent_id = str_arg(args, &["agentId", "agent_id"]);
            let work_kind = str_arg(args, &["workKind", "work_kind"]);
            let user_prompt = str_arg(args, &["userPrompt", "user_prompt"]);
            let force_full = args
                .get("forceFull")
                .or_else(|| args.get("force_full"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let packet = compute_entry_delivery_opts(
                store,
                client,
                session_id,
                cwd,
                agent_id,
                work_kind,
                user_prompt,
                "mcp_resolve_context",
                force_full,
            )?;
            Ok(serde_json::to_value(packet)?)
        }

        "list_workstreams" => {
            let agent_id = read_scope_agent(store, client, args)?;
            let only_open = str_arg(args, &["status"]).is_none_or(|s| s != "all");
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(20)
                .min(50) as usize;
            let list = store.list_workstreams(agent_id.as_deref(), only_open)?;
            let mut items = Vec::with_capacity(list.len().min(limit));
            for ws in list.into_iter().take(limit) {
                let cp = store.latest_checkpoint_for_workstream(&ws.id)?;
                items.push(json!({
                    "workstream": ws,
                    "latest_checkpoint": cp,
                }));
            }
            Ok(json!({ "workstreams": items }))
        }

        "resume_workstream" => {
            let ws_id = str_arg(args, &["workstreamId", "workstream_id"])
                .ok_or_else(|| StoreError::InvalidInput("workstreamId is required".into()))?;
            let ws = store
                .get_workstream(ws_id)?
                .ok_or_else(|| StoreError::NotFound(format!("workstream {ws_id}")))?;
            let cp = store.latest_checkpoint_for_workstream(ws_id)?;
            store.upsert_session(
                client,
                session_id,
                Some(&ws.agent_id),
                Some(&ws.id),
                &ws.worktree_path,
                Some(&ws.title),
            )?;
            Ok(json!({
                "workstream": ws,
                "checkpoint": cp,
            }))
        }

        "checkpoint_workstream" => {
            // Respect session privacy switch: capture_paused / disabled sessions do NOT write!
            if let Some(sess) = store.get_session(client, session_id)?
                && sess.control_mode != SessionControlMode::Normal
            {
                return Ok(json!({
                    "saved": false,
                    "reason": format!("session_{}", sess.control_mode.as_str()),
                }));
            }

            let agent_id = resolve_agent_id_arg(store, args)?;
            let goal = str_arg(args, &["goal"])
                .ok_or_else(|| StoreError::InvalidInput("goal is required".into()))?
                .to_string();
            let current_state = str_arg(args, &["currentState", "current_state"])
                .unwrap_or("")
                .to_string();
            let decisions: Vec<DecisionRecord> = args
                .get("decisions")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            let next_steps: Vec<String> = args
                .get("nextSteps")
                .or_else(|| args.get("next_steps"))
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            let reused_refs: Vec<ReusedRef> = args
                .get("reusedRefs")
                .or_else(|| args.get("reused_refs"))
                .or_else(|| args.get("reliedRefs"))
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();

            let (ws, cp) = store.checkpoint_workstream(CheckpointInput {
                workstream_id: str_arg(args, &["workstreamId", "workstream_id"])
                    .map(ToOwned::to_owned),
                agent_id: agent_id.clone(),
                title: str_arg(args, &["title"]).map(ToOwned::to_owned),
                status: str_arg(args, &["status"]).and_then(WorkstreamStatus::parse),
                worktree_path: str_arg(args, &["worktreePath", "worktree_path", "cwd"])
                    .map(ToOwned::to_owned),
                branch_name: str_arg(args, &["branchName", "branch_name"]).map(ToOwned::to_owned),
                goal,
                current_state,
                decisions,
                next_steps,
                reused_refs,
                source_client: client.to_string(),
                source_session_id: session_id.to_string(),
            })?;
            store.upsert_session(
                client,
                session_id,
                Some(&agent_id),
                Some(&ws.id),
                str_arg(args, &["cwd"]).unwrap_or(""),
                Some(&ws.title),
            )?;
            Ok(json!({ "saved": true, "workstream": ws, "checkpoint": cp }))
        }

        "search_knowledge" => {
            let single_q = str_arg(args, &["query"]).unwrap_or("").to_string();
            let queries: Vec<String> = args
                .get("queries")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            if single_q.trim().is_empty() && queries.is_empty() {
                return Err(StoreError::InvalidInput(
                    "query or queries is required".into(),
                ));
            }
            let item_types: Vec<KbItemType> = args
                .get("itemTypes")
                .or_else(|| args.get("item_types"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().and_then(KbItemType::parse))
                        .collect()
                })
                .unwrap_or_default();
            let agent_id = read_scope_agent(store, client, args)?;
            let kb_id = str_arg(args, &["kbId", "kb_id"]).map(ToOwned::to_owned);
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .map(|v| v as usize);
            let byte_budget = args
                .get("byteBudget")
                .or_else(|| args.get("byte_budget"))
                .or_else(|| args.get("budgetBytes"))
                .and_then(Value::as_u64)
                .map(|v| v as usize);
            let include_proposals = args
                .get("includeProposals")
                .or_else(|| args.get("include_proposals"))
                .and_then(Value::as_bool)
                .unwrap_or(false);

            let started = std::time::Instant::now();
            let recall_query = if queries.is_empty() {
                single_q.clone()
            } else {
                queries.join(" ")
            };
            let federation = crate::kb_sources::federation();
            let result = search_knowledge_federated(
                store,
                &SearchOptions {
                    query: single_q,
                    queries,
                    agent_id: agent_id.clone(),
                    kb_id,
                    item_types,
                    limit,
                    byte_budget,
                    include_proposals,
                    query_vector: None,
                },
                None,
                Some(vector_cache),
                Some(&federation),
            )?;
            if client != "fuli-ui" {
                // Statistics must never fail the Agent's search.
                let _ = store.record_recall_request(&fuli_store::RecallRequestInput {
                    client_id: client.to_string(),
                    session_id: session_id.to_string(),
                    agent_id,
                    query: recall_query,
                    hits: result.hits.iter().map(|h| (h.id.clone(), h.rev)).collect(),
                    top_score: result.hits.first().map(|h| h.score),
                    latency_us: started.elapsed().as_micros() as i64,
                    used_embeddings: result.embed_model.is_some(),
                    embed_model: result.embed_model.clone().unwrap_or_default(),
                });
            }
            // Only curated items enter the delivery ledger; source hits are references.
            let pairs: Vec<(String, i64)> = result
                .hits
                .iter()
                .filter(|h| h.source.is_none())
                .map(|h| (h.id.clone(), h.rev))
                .collect();
            if client != "fuli-ui" && !pairs.is_empty() {
                let _ = record_search_delivery(
                    store,
                    client,
                    session_id,
                    &result.query,
                    &pairs,
                    result.budget.used_bytes,
                );
            }
            Ok(serde_json::to_value(result)?)
        }

        "get_knowledge_item" => {
            let item_id = str_arg(args, &["itemId", "item_id", "id"])
                .ok_or_else(|| StoreError::InvalidInput("itemId is required".into()))?;
            let item = store
                .get_kb_item(item_id)?
                .ok_or_else(|| StoreError::NotFound(format!("kb_item {item_id}")))?;
            let versions = store.list_kb_item_versions(item_id)?;
            let edges = store.list_edges_for_item(item_id)?;
            Ok(json!({
                "item": item,
                "versions": versions,
                "edges": edges,
            }))
        }

        "propose_knowledge" => {
            let kb_id = if let Some(k) = str_arg(args, &["kbId", "kb_id"]) {
                k.to_string()
            } else {
                let agent_id = resolve_agent_id_arg(store, args)?;
                store
                    .primary_kb_for_agent(&agent_id)?
                    .ok_or_else(|| StoreError::NotFound("primary kb for agent".into()))?
                    .id
            };
            let title = str_arg(args, &["title"])
                .ok_or_else(|| StoreError::InvalidInput("title is required".into()))?
                .to_string();
            let body = str_arg(args, &["body", "content"])
                .ok_or_else(|| StoreError::InvalidInput("body is required".into()))?
                .to_string();
            let item_type = str_arg(args, &["itemType", "item_type"])
                .and_then(KbItemType::parse)
                .unwrap_or(KbItemType::Fact);
            let explicit_human = args
                .get("humanExplicit")
                .or_else(|| args.get("human_explicit"))
                .or_else(|| args.get("userExplicit"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let autonomy = store.get_autonomy_level()?;
            let status = if explicit_human
                || (autonomy == AutonomyLevel::AutoRoutine && item_type == KbItemType::Fact)
            {
                KbItemStatus::Confirmed
            } else {
                KbItemStatus::Proposal
            };
            let aliases: Vec<String> = args
                .get("aliases")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();

            if store.get_kb(&kb_id)?.is_some_and(|kb| kb.read_only) {
                return Err(StoreError::InvalidInput(
                    "这个知识库来自外部来源，只能读，不能往里写".into(),
                ));
            }
            let item = store.upsert_kb_item(UpsertKbItemInput {
                id: str_arg(args, &["id"]).map(ToOwned::to_owned),
                kb_id,
                stable_key: str_arg(args, &["stableKey", "stable_key"]).map(ToOwned::to_owned),
                item_type,
                status,
                lang: str_arg(args, &["lang"]).unwrap_or("zh-CN").to_string(),
                translation_of_id: str_arg(args, &["translationOfId", "translation_of_id"])
                    .map(ToOwned::to_owned),
                title,
                body,
                context_summary: str_arg(args, &["contextSummary", "context_summary"])
                    .unwrap_or("")
                    .to_string(),
                aliases,
                evidence: args.get("evidence").cloned().unwrap_or_else(|| json!({})),
                change_reason: str_arg(args, &["changeReason", "change_reason"])
                    .unwrap_or("mcp propose_knowledge")
                    .to_string(),
                changed_by: client.to_string(),
            })?;
            Ok(json!({ "item": item }))
        }

        "save_rule_or_preference" => {
            let scope_kind = str_arg(args, &["scopeKind", "scope_kind", "scope"])
                .and_then(RuleScope::parse)
                .unwrap_or(RuleScope::Agent);
            let scope_id = if scope_kind == RuleScope::Agent {
                resolve_agent_id_arg(store, args)?
            } else {
                String::new()
            };
            let constraint_class = str_arg(args, &["constraintClass", "constraint_class", "class"])
                .and_then(ConstraintClass::parse)
                .unwrap_or(ConstraintClass::Preference);
            let aspect = str_arg(args, &["aspect"])
                .and_then(PreferenceAspect::parse)
                .unwrap_or(if constraint_class == ConstraintClass::HardRule {
                    PreferenceAspect::HardRule
                } else {
                    PreferenceAspect::Taste
                });
            let content = str_arg(args, &["content"])
                .ok_or_else(|| StoreError::InvalidInput("content is required".into()))?
                .to_string();
            // Two rules conflict only when they share a key. Without one, each rule gets
            // its own, so unrelated rules are never put up against each other.
            let pref_key = str_arg(args, &["prefKey", "pref_key", "key"])
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| keyless_rule_key(&content));
            let explicit_human = args
                .get("humanExplicit")
                .or_else(|| args.get("human_explicit"))
                .or_else(|| args.get("userExplicit"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let (authority, status) = if explicit_human {
                (RuleAuthority::HumanExplicit, RuleStatus::Active)
            } else {
                (RuleAuthority::AiProposal, RuleStatus::Pending)
            };
            let work_kinds: Vec<String> = args
                .get("workKinds")
                .or_else(|| args.get("work_kinds"))
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();

            let rule = store.upsert_rule_or_pref(UpsertRuleInput {
                id: str_arg(args, &["id"]).map(ToOwned::to_owned),
                scope_kind,
                scope_id,
                constraint_class,
                aspect,
                pref_key,
                authority,
                status,
                content,
                rationale: str_arg(args, &["rationale"]).unwrap_or("").to_string(),
                applicability: RuleApplicability { work_kinds },
            })?;
            Ok(json!({ "rule": rule }))
        }

        "manage_workflow" => {
            let op = str_arg(args, &["op", "action"]).unwrap_or("list");
            match op {
                "list" => {
                    let aid = read_scope_agent(store, client, args)?;
                    let wfs = store.list_workflows(aid.as_deref())?;
                    Ok(json!({ "workflows": wfs }))
                }
                "upsert" | "propose" | "create" => {
                    let agent_id = resolve_agent_id_arg(store, args)?;
                    let title = str_arg(args, &["title"])
                        .ok_or_else(|| StoreError::InvalidInput("title is required".into()))?;
                    let summary = str_arg(args, &["summary"]).unwrap_or("");
                    let steps: Vec<String> = args
                        .get("steps")
                        .and_then(|v| serde_json::from_value(v.clone()).ok())
                        .unwrap_or_default();
                    let status = str_arg(args, &["status"])
                        .and_then(WorkflowStatus::parse)
                        .unwrap_or(WorkflowStatus::Proposed);
                    let wf = store.upsert_workflow(
                        str_arg(args, &["id"]),
                        &agent_id,
                        title,
                        summary,
                        &steps,
                        status,
                    )?;
                    Ok(json!({ "workflow": wf }))
                }
                "record_run" => {
                    let wf_id = str_arg(args, &["workflowId", "workflow_id", "id"])
                        .ok_or_else(|| StoreError::InvalidInput("workflowId is required".into()))?;
                    let passed = args.get("passed").and_then(Value::as_bool).unwrap_or(true);
                    let wf = store.record_workflow_run(wf_id, passed)?;
                    Ok(json!({ "workflow": wf }))
                }
                other => Err(StoreError::InvalidInput(format!(
                    "unknown manage_workflow op: {other}"
                ))),
            }
        }

        "session_control" => {
            let mode_raw = str_arg(args, &["mode", "action"]).unwrap_or("normal");
            if mode_raw == "pre_compact" {
                let epoch = handle_pre_compact(store, client, session_id)?;
                return Ok(json!({ "context_epoch": epoch }));
            }
            let mode = SessionControlMode::parse(mode_raw).ok_or_else(|| {
                StoreError::InvalidInput(format!("invalid control mode: {mode_raw}"))
            })?;
            let sess = store.set_session_control_mode(client, session_id, mode)?;
            Ok(json!({ "session": sess }))
        }

        "query_portfolio_summary" => {
            let days = args
                .get("sinceDays")
                .or_else(|| args.get("since_days"))
                .and_then(Value::as_u64)
                .unwrap_or(7) as u32;
            let summary = store.query_portfolio_summary(days)?;
            Ok(serde_json::to_value(summary)?)
        }

        "ask_agent" => {
            let input = parse_ask_agent_input(store, client, session_id, args)?;
            let outcome = ask_agent_routed(store, Some(vector_cache), &input)?;
            Ok(serde_json::to_value(outcome)?)
        }

        "check_outbox" => {
            let canonical = fuli_adapters::ClientKind::parse(client)
                .map(|k| k.canonical_name().to_string())
                .unwrap_or_else(|| client.to_string());
            let this_session_only = args
                .get("thisSessionOnly")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(10)
                .clamp(1, 50) as usize;
            let asked = store.list_roundtable_asked_by(
                &canonical,
                this_session_only.then_some(session_id),
                limit,
            )?;
            let answered = asked.iter().filter(|e| e.answer.is_some()).count();
            Ok(json!({
                "asked": asked,
                "answered": answered,
                "waiting": asked.len() - answered,
            }))
        }

        "check_inbox" => {
            if let Some(reply_id) = str_arg(args, &["replyExchangeId", "reply_exchange_id"]) {
                let answer = str_arg(args, &["answer"])
                    .ok_or_else(|| StoreError::InvalidInput("answer is required".into()))?;
                reply_inbox(store, reply_id, answer)?;
                return Ok(json!({ "replied": true, "exchange_id": reply_id }));
            }
            let only_pending = args
                .get("onlyPending")
                .or_else(|| args.get("only_pending"))
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let explicit_client = str_arg(args, &["targetClient", "target_client"]);
            let explicit_session = str_arg(args, &["targetSessionId", "target_session_id"]);
            let agent_id = match str_arg(args, &["agentId", "agent_id"]) {
                Some(id) => Some(id.to_string()),
                None => str_arg(args, &["cwd", "projectPath"]).and_then(|cwd| {
                    match store.resolve_agent_by_cwd(cwd).ok()?.0 {
                        AgentResolution::Matched { agent, .. } => Some(agent.id),
                        _ => None,
                    }
                }),
            };
            let items = if only_pending && explicit_client.is_none() && explicit_session.is_none() {
                check_inbox_for_turn(store, client, session_id, agent_id.as_deref(), 20)?
            } else {
                let target_client = explicit_client.or(Some(client));
                let target_session = if explicit_client.is_some() {
                    explicit_session
                } else {
                    explicit_session.or(Some(session_id))
                };
                check_inbox(store, target_client, target_session, only_pending)?
            };
            Ok(json!({ "exchanges": items }))
        }

        // Utility CLI/management tools
        "register_agent" | "create_agent" => {
            let name = str_arg(args, &["name"])
                .ok_or_else(|| StoreError::InvalidInput("name is required".into()))?;
            // Check the template first so a typo never leaves a half-made Bot behind.
            let template = str_arg(args, &["template", "templateId", "template_id"])
                .map(ai_control::template_or_err)
                .transpose()?;
            let description = str_arg(args, &["description"]).unwrap_or("");
            let reply_lang = str_arg(args, &["replyLang", "reply_lang"]).unwrap_or("zh-CN");
            let persona_note = str_arg(args, &["personaNote", "persona_note"]).unwrap_or("");
            let agent = store.create_agent(name, description, reply_lang, persona_note)?;
            if let Some(remote) = str_arg(args, &["gitRemote", "git_remote"]) {
                store.bind_agent(
                    &agent.id,
                    BindingKind::GitRemote,
                    remote,
                    BindingRole::Own,
                    "origin",
                )?;
            }
            if let Some(dir) = str_arg(args, &["dirPath", "dir_path", "cwd"]) {
                store.bind_agent(
                    &agent.id,
                    BindingKind::DirPath,
                    dir,
                    BindingRole::Own,
                    "local",
                )?;
            }
            let primary_kb = store.primary_kb_for_agent(&agent.id)?;
            let mut out = json!({ "agent": agent, "primary_kb": primary_kb });
            if let Some(tpl) = template {
                out["template"] =
                    ai_control::apply_template(store, &agent.id, tpl.id, client, session_id)?;
            }
            Ok(out)
        }

        "list_templates" => Ok(ai_control::list_templates()),

        "apply_template" => {
            let template = str_arg(args, &["template", "templateId", "template_id"])
                .ok_or_else(|| StoreError::InvalidInput("template is required".into()))?;
            // No fallback to the temporary project: a template belongs on a real Bot.
            let agent_id = match str_arg(args, &["agentId", "agent_id"]) {
                Some(id) => id.to_string(),
                None => str_arg(args, &["cwd", "projectPath"])
                    .and_then(|cwd| match store.resolve_agent_by_cwd(cwd).ok()?.0 {
                        AgentResolution::Matched { agent, .. } => Some(agent.id),
                        _ => None,
                    })
                    .ok_or_else(|| {
                        StoreError::InvalidInput(
                            "agentId is required (or a cwd that belongs to a FULI Bot)".into(),
                        )
                    })?,
            };
            ai_control::apply_template(store, &agent_id, template, client, session_id)
        }

        "get_settings" => ai_control::get_settings(store),

        "update_setting" => {
            let key = str_arg(args, &["key"])
                .ok_or_else(|| StoreError::InvalidInput("key is required".into()))?;
            let value = args
                .get("value")
                .ok_or_else(|| StoreError::InvalidInput("value is required".into()))?;
            ai_control::update_setting(store, key, value)
        }

        // The IPC server adds uptime and the desktop-window line on top.
        "run_doctor" => ai_control::doctor_report(store),

        "explain_last_error" => {
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(3) as usize;
            ai_control::explain_last_errors(
                store,
                limit,
                str_arg(args, &["onlyClient", "only_client"]),
            )
        }

        "run_dreaming" => {
            let proposed = store.suggest_kb_links()?;
            let mut report = serde_json::to_value(run_layer1_scan(store)?)?;
            report["links_proposed"] = json!(proposed
                .iter()
                .map(|l| format!("{} → {}（{} 条提到）", l.from_agent, l.to_agent, l.mentions))
                .collect::<Vec<_>>());
            Ok(report)
        }

        "export_portable" => {
            let bundle = store.export_portable_bundle()?;
            Ok(serde_json::to_value(bundle)?)
        }

        "import_portable" => {
            let dry_run = args
                .get("dryRun")
                .or_else(|| args.get("dry_run"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let raw = args
                .get("bundle")
                .ok_or_else(|| StoreError::InvalidInput("bundle is required".into()))?;
            let bundle: PortableExportBundle = serde_json::from_value(raw.clone())?;
            let summary = store.import_portable_bundle(&bundle, dry_run)?;
            Ok(serde_json::to_value(summary)?)
        }

        "import_v1_json" => {
            let dry_run = args
                .get("dryRun")
                .or_else(|| args.get("dry_run"))
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let raw_json = str_arg(args, &["rawJson", "raw_json"])
                .ok_or_else(|| StoreError::InvalidInput("rawJson is required".into()))?;
            let into = str_arg(args, &["intoBot", "into_bot"]);
            let summary = store.import_v1_export_json_into(raw_json, dry_run, into)?;
            Ok(serde_json::to_value(summary)?)
        }

        "concierge_preview" => {
            let mut req = parse_concierge_preview_request(args)?;
            ai_control::apply_concierge_defaults(store, &mut req)?;
            let preview = preview_concierge_route(store, Some(vector_cache), &req)?;
            Ok(serde_json::to_value(preview)?)
        }

        "sync_local_sessions" => {
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(40)
                .clamp(1, 100) as usize;
            let summary = sync_local_sessions_into_store(store, limit)?;
            Ok(serde_json::to_value(summary)?)
        }

        // Arranging Bots: merge (undoable), move one knowledge item, reorder the list.
        "merge_agents" => {
            let from = str_arg(args, &["fromAgentId", "from_agent_id", "from"])
                .ok_or_else(|| StoreError::InvalidInput("fromAgentId is required".into()))?;
            let into = str_arg(args, &["intoAgentId", "into_agent_id", "into"])
                .ok_or_else(|| StoreError::InvalidInput("intoAgentId is required".into()))?;
            let undo = store.merge_agents(from, into)?;
            Ok(json!({ "merged": true, "undo": undo }))
        }
        "undo_merge" => {
            let raw = args
                .get("undo")
                .ok_or_else(|| StoreError::InvalidInput("undo is required".into()))?;
            let record: MergeUndo = serde_json::from_value(raw.clone())?;
            store.undo_merge(&record)?;
            Ok(json!({ "undone": true, "agent_id": record.from_agent_id }))
        }
        "move_kb_item" => {
            let item_id = str_arg(args, &["itemId", "item_id", "id"])
                .ok_or_else(|| StoreError::InvalidInput("itemId is required".into()))?;
            let to_kb_id = match str_arg(args, &["toKbId", "to_kb_id"]) {
                Some(kb) => kb.to_string(),
                None => {
                    let agent = str_arg(args, &["toAgentId", "to_agent_id"]).ok_or_else(|| {
                        StoreError::InvalidInput("toKbId or toAgentId is required".into())
                    })?;
                    store
                        .primary_kb_for_agent(agent)?
                        .ok_or_else(|| StoreError::NotFound(format!("primary kb of {agent}")))?
                        .id
                }
            };
            let previous = store.move_kb_item(item_id, &to_kb_id)?;
            Ok(json!({ "item_id": item_id, "kb_id": to_kb_id, "previous_kb_id": previous }))
        }
        "list_agents" => {
            let mut out = Vec::new();
            for a in store.list_agents(false)? {
                let bindings = store.list_agent_bindings(&a.id)?;
                out.push(json!({
                    "id": a.id,
                    "name": a.name,
                    "description": a.description,
                    "bindings": bindings,
                }));
            }
            Ok(json!({ "agents": out }))
        }
        // Link an existing Bot to a repo or folder (imported Bots start with none).
        "create_child_bot" => {
            let parent = str_arg(args, &["parentId", "parent_id"])
                .ok_or_else(|| StoreError::InvalidInput("parentId is required".into()))?;
            let name = str_arg(args, &["name"])
                .ok_or_else(|| StoreError::InvalidInput("name is required".into()))?;
            let lifespan = str_arg(args, &["lifespan"]).unwrap_or(fuli_domain::LIFESPAN_LONG);
            let agent = store.create_child_agent(
                parent,
                name,
                str_arg(args, &["description"]).unwrap_or(""),
                lifespan,
            )?;
            Ok(json!({ "agent": agent }))
        }
        "set_bot_parent" => {
            let aid = str_arg(args, &["agentId", "agent_id"])
                .ok_or_else(|| StoreError::InvalidInput("agentId is required".into()))?;
            if args.get("parentId").is_some() || args.get("parent_id").is_some() {
                store.set_agent_parent(aid, str_arg(args, &["parentId", "parent_id"]))?;
            }
            if let Some(l) = str_arg(args, &["lifespan"]) {
                store.set_agent_lifespan(aid, l)?;
            }
            Ok(json!({ "agent": store.get_agent(aid)? }))
        }
        "split_kb_into_child" => {
            let aid = str_arg(args, &["agentId", "agent_id"])
                .ok_or_else(|| StoreError::InvalidInput("agentId is required".into()))?;
            let kb = str_arg(args, &["kbId", "kb_id"])
                .ok_or_else(|| StoreError::InvalidInput("kbId is required".into()))?;
            Ok(json!({ "agent": store.split_kb_into_child(aid, kb)? }))
        }
        "promote_to_parent" => {
            let aid = str_arg(args, &["agentId", "agent_id"])
                .ok_or_else(|| StoreError::InvalidInput("agentId is required".into()))?;
            let mut moved = Vec::new();
            for id in string_list(args, &["itemIds", "item_ids"]) {
                let from = store.promote_kb_item_to_parent(aid, &id)?;
                moved.push(json!({ "itemId": id, "fromKbId": from }));
            }
            Ok(json!({ "moved": moved }))
        }
        "list_idle_temp_bots" => {
            let days = args
                .get("idleDays")
                .and_then(Value::as_i64)
                .unwrap_or(fuli_store::family::TEMP_IDLE_DAYS);
            let mut bots = Vec::new();
            for a in store.idle_temp_agents(days)? {
                let items = match store.primary_kb_for_agent(&a.id)? {
                    Some(kb) => store
                        .list_kb_items(Some(&kb.id), None)?
                        .into_iter()
                        .map(|i| json!({ "id": i.id, "title": i.title, "status": i.status }))
                        .collect(),
                    None => Vec::new(),
                };
                bots.push(json!({ "agent": a, "items": items }));
            }
            Ok(json!({ "bots": bots }))
        }
        "retire_bot" => {
            let aid = str_arg(args, &["agentId", "agent_id"])
                .ok_or_else(|| StoreError::InvalidInput("agentId is required".into()))?;
            let keep = string_list(args, &["keepItemIds", "keep_item_ids"]);
            let out = store.retire_agent(aid, &keep)?;
            Ok(json!({ "undo": out }))
        }
        "undo_retire_bot" => {
            let undo: fuli_store::family::RetireOutcome =
                serde_json::from_value(args.get("undo").cloned().unwrap_or(Value::Null))
                    .map_err(|e| StoreError::InvalidInput(format!("undo: {e}")))?;
            store.undo_retire_agent(&undo)?;
            Ok(json!({ "restored": undo.agent_id }))
        }
        "bind_agent" => {
            let agent_id = str_arg(args, &["agentId", "agent_id"])
                .ok_or_else(|| StoreError::InvalidInput("agentId is required".into()))?;
            store
                .get_agent(agent_id)?
                .ok_or_else(|| StoreError::NotFound(format!("agent {agent_id}")))?;
            let mut added = Vec::new();
            if let Some(remote) = str_arg(args, &["gitRemote", "git_remote"]) {
                added.push(store.bind_agent(
                    agent_id,
                    BindingKind::GitRemote,
                    remote,
                    BindingRole::Own,
                    "origin",
                )?);
            }
            if let Some(dir) = str_arg(args, &["dirPath", "dir_path"]) {
                added.push(store.bind_agent(
                    agent_id,
                    BindingKind::DirPath,
                    dir,
                    BindingRole::Own,
                    "local",
                )?);
            }
            if added.is_empty() {
                return Err(StoreError::InvalidInput(
                    "gitRemote or dirPath is required".into(),
                ));
            }
            Ok(json!({ "bindings": added }))
        }
        "unbind_agent" => {
            let id = str_arg(args, &["bindingId", "binding_id", "id"])
                .ok_or_else(|| StoreError::InvalidInput("bindingId is required".into()))?;
            Ok(json!({ "removed": store.unbind_agent(id)? }))
        }
        "reorder_agents" => {
            let ids: Vec<String> = args
                .get("agentIds")
                .or_else(|| args.get("agent_ids"))
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .ok_or_else(|| StoreError::InvalidInput("agentIds is required".into()))?;
            store.reorder_agents(&ids)?;
            Ok(json!({ "agent_ids": ids }))
        }

        other => Err(StoreError::InvalidInput(format!("unknown tool: {other}"))),
    }
}

/// Build the complete live data snapshot consumed by `fuli-ui` over local IPC.
pub fn build_dashboard_snapshot(
    store: &FuliStore,
    vector_cache: &IdleUnloadVectorCache,
    concierge_tasks: &[ConciergeTask],
) -> StoreResult<Value> {
    let portfolio = store.query_portfolio_summary(7)?;
    let agents = store.list_agents(false)?;
    let mut agent_cards = Vec::with_capacity(agents.len());
    for a in &agents {
        let bindings = store.list_agent_bindings(&a.id)?;
        let mounts = store.list_agent_mounts(&a.id)?;
        let auth_kbs = store.authorized_kbs_for_agent(&a.id)?;
        agent_cards.push(json!({
            "agent": a,
            "bindings": bindings,
            "mounts": mounts,
            "authorized_kbs": auth_kbs,
        }));
    }

    let kbs = store.list_kbs()?;
    let kb_links = store.list_kb_links()?;
    let kb_items = store.list_kb_items(None, None)?;
    let rules = store.list_all_rules()?;
    let rule_conflicts = store.list_all_rule_conflicts()?;
    let pending = store.list_pending_items()?;
    let workstreams = store.list_workstreams(None, false)?;
    let workflows = store.list_workflows(None)?;
    let sessions = store.list_sessions(30)?;
    let deliveries = store.list_recent_deliveries(40)?;
    let tokens_saved = store.total_tokens_saved_by_dedup()?;
    let roundtable = store.list_roundtable_exchanges(None, None, false, 30)?;
    let bot_session_ledgers = build_bot_session_ledgers(store)?;
    let merged_concierge_tasks = hydrate_persisted_concierge_tasks(store, concierge_tasks, 25)?;
    let dreaming = run_layer1_scan(store)?;
    let autonomy_level = store.get_autonomy_level()?;
    let ui_locale = ai_control::ui_locale(store)?;
    let fetch_link_titles = ai_control::fetch_link_titles(store)?;
    let concierge_client = ai_control::concierge_client(store)?.unwrap_or_else(|| "auto".into());
    let concierge_model = ai_control::concierge_model(store)?.unwrap_or_default();
    let concierge_brain = store
        .get_setting(fuli_roundtable::brain::SETTING_CONCIERGE_BRAIN)?
        .unwrap_or_else(|| "auto".into());
    let idle_temp_bots: Vec<String> = store
        .idle_temp_agents(fuli_store::family::TEMP_IDLE_DAYS)?
        .into_iter()
        .map(|a| a.id)
        .collect();
    let clients = inspect_all_clients();
    let vector_stats = vector_cache.stats();
    let recall_stats = store.recall_stats_overview()?;

    Ok(json!({
        "portfolio": portfolio,
        "agents": agent_cards,
        "knowledge_bases": kbs,
        "kb_links": kb_links,
        "kb_items": kb_items,
        "rules": rules,
        "rule_conflicts": rule_conflicts,
        "pending": pending,
        "workstreams": workstreams,
        "workflows": workflows,
        "sessions": sessions,
        "deliveries": deliveries,
        "tokens_saved": tokens_saved,
        "roundtable": roundtable,
        "bot_session_ledgers": bot_session_ledgers,
        "concierge_tasks": merged_concierge_tasks,
        "concierge_clients": fuli_roundtable::providers::client_options(fuli_roundtable::providers::is_installed),
        "dreaming": dreaming,
        "autonomy_level": autonomy_level,
        "ui_locale": ui_locale,
        "fetch_link_titles": fetch_link_titles,
        "concierge_client": concierge_client,
        "concierge_model": concierge_model,
        "concierge_brain": concierge_brain,
        "hook_scope": crate::hook_scope::overview(store)?,
        "idle_temp_bots": idle_temp_bots,
        "clients": clients,
        "vector_cache": vector_stats,
        "recall_stats": recall_stats,
    }))
}

/// Handle 1-click UI actions sent from `fuli-ui` over IPC.
pub fn handle_ui_action(
    store: &FuliStore,
    vector_cache: &IdleUnloadVectorCache,
    action: &str,
    payload: &Value,
) -> StoreResult<Value> {
    if let Some(result) = crate::kb_sources::handle(store, action, payload) {
        return result;
    }
    if let Some(result) = crate::session_finder::handle(store, action, payload) {
        return result;
    }
    #[cfg(feature = "local-embed")]
    if let Some(result) = crate::models::handle(store, vector_cache, action, payload) {
        return result;
    }
    match action {
        "run_sessions" => {
            let limit = payload.get("limit").and_then(Value::as_u64).unwrap_or(30) as usize;
            Ok(json!({ "sessions": store.list_run_sessions(limit.min(200))? }))
        }
        "run_log_search" => {
            let q: fuli_store::RunLogQuery =
                serde_json::from_value(payload.clone()).unwrap_or_default();
            let q = fuli_store::RunLogQuery {
                limit: if q.limit == 0 { 100 } else { q.limit },
                ..q
            };
            Ok(serde_json::to_value(store.search_run_log(&q)?)?)
        }
        "hook_allowed" => {
            let client = str_arg(payload, &["client"]).unwrap_or("mcp");
            let cwd = str_arg(payload, &["cwd"]).unwrap_or("");
            Ok(json!({
                "allowed": crate::hook_scope::allowed(store, client, str_arg(payload, &["session"]), cwd)
            }))
        }
        "hook_scope" => crate::hook_scope::overview(store),
        "set_hook_scope" => {
            let client = str_arg(payload, &["client"])
                .ok_or_else(|| StoreError::InvalidInput("client is required".into()))?;
            let scope = str_arg(payload, &["scope"]).unwrap_or(crate::hook_scope::SCOPE_ALL);
            crate::hook_scope::set_client_scope(store, client, scope)?;
            crate::hook_scope::overview(store)
        }
        "set_hook_project" => {
            let aid = str_arg(payload, &["agentId", "agent_id"])
                .ok_or_else(|| StoreError::InvalidInput("agentId is required".into()))?;
            let on = payload.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            crate::hook_scope::set_agent_enabled(store, aid, on)?;
            crate::hook_scope::overview(store)
        }
        "set_session_recording" => {
            let client = str_arg(payload, &["client", "clientId"])
                .ok_or_else(|| StoreError::InvalidInput("client is required".into()))?;
            let session = str_arg(payload, &["session", "sessionId"])
                .ok_or_else(|| StoreError::InvalidInput("session is required".into()))?;
            let mode = str_arg(payload, &["mode"]).unwrap_or("normal");
            let mode = SessionControlMode::parse(mode)
                .ok_or_else(|| StoreError::InvalidInput(format!("invalid mode: {mode}")))?;
            let sess = store.set_session_control_mode(client, session, mode)?;
            Ok(json!({ "session": sess }))
        }
        "run_log_facets" => Ok(serde_json::to_value(store.run_log_facets()?)?),
        "run_steps" => {
            let client = str_arg(payload, &["client", "clientId"])
                .ok_or_else(|| StoreError::InvalidInput("client is required".into()))?;
            let session = str_arg(payload, &["session", "sessionId"])
                .ok_or_else(|| StoreError::InvalidInput("session is required".into()))?;
            let limit = payload.get("limit").and_then(Value::as_u64).unwrap_or(400) as usize;
            Ok(json!({ "steps": store.list_run_steps(client, session, limit.min(2000))? }))
        }
        "run_step_body" => {
            let id = str_arg(payload, &["id"])
                .ok_or_else(|| StoreError::InvalidInput("id is required".into()))?;
            let step = store
                .get_run_step(id)?
                .ok_or_else(|| StoreError::InvalidInput("这一步的记录已经被清理了".into()))?;
            if step.tag == "context" {
                // Read the host's session file now; it is never copied into FULI.
                return match crate::transcript::read_turn_context(&step.detail) {
                    Ok(ctx) => Ok(json!({ "context": ctx })),
                    Err(err) => Ok(json!({
                        "body": format!("打不开会话文件 {}：{err}", step.detail)
                    })),
                };
            }
            Ok(json!({ "body": store.get_run_step_body(id)?.unwrap_or_default() }))
        }
        "confirm_kb_item" => {
            let id = str_arg(payload, &["id"])
                .ok_or_else(|| StoreError::InvalidInput("id is required".into()))?;
            let item = store.set_kb_item_status(
                id,
                KbItemStatus::Confirmed,
                "用户在工作台一键确认",
                "human",
            )?;
            Ok(json!({ "item": item }))
        }
        "deprecate_kb_item" => {
            let id = str_arg(payload, &["id"])
                .ok_or_else(|| StoreError::InvalidInput("id is required".into()))?;
            let item = store.set_kb_item_status(
                id,
                KbItemStatus::Deprecated,
                "用户在工作台一键废弃",
                "human",
            )?;
            Ok(json!({ "item": item }))
        }
        "feedback_kb_item" => {
            let id = str_arg(payload, &["id"])
                .ok_or_else(|| StoreError::InvalidInput("id is required".into()))?;
            let fb = str_arg(payload, &["feedback"])
                .and_then(HumanFeedback::parse)
                .unwrap_or(HumanFeedback::Helpful);
            let item = store.apply_kb_feedback(id, fb)?;
            Ok(json!({ "item": item }))
        }
        "promote_kb_to_hard_rule" => {
            let id = str_arg(payload, &["id"])
                .ok_or_else(|| StoreError::InvalidInput("id is required".into()))?;
            let item = store
                .get_kb_item(id)?
                .ok_or_else(|| StoreError::NotFound(format!("kb_item {id}")))?;
            let scope_id = str_arg(payload, &["agent_id"]).unwrap_or("");
            let scope_kind = if scope_id.is_empty() {
                RuleScope::PersonalGlobal
            } else {
                RuleScope::Agent
            };
            let pref_key = item
                .stable_key
                .clone()
                .unwrap_or_else(|| format!("kb.{}", item.id.chars().take(8).collect::<String>()));
            let rule = store.upsert_rule_or_pref(UpsertRuleInput {
                id: None,
                scope_kind,
                scope_id: scope_id.to_string(),
                constraint_class: ConstraintClass::HardRule,
                aspect: PreferenceAspect::HardRule,
                pref_key,
                authority: RuleAuthority::HumanConfirmed,
                status: RuleStatus::Active,
                content: format!("{}：{}", item.title, item.body),
                rationale: "由已确认知识条目一键升格为红线规矩".into(),
                applicability: RuleApplicability::default(),
            })?;
            Ok(json!({ "rule": rule }))
        }
        "approve_rule" => {
            let id = str_arg(payload, &["id"])
                .ok_or_else(|| StoreError::InvalidInput("id is required".into()))?;
            let promote = payload
                .get("promote_to_hard")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let rule = store.approve_rule(id, promote)?;
            Ok(json!({ "rule": rule }))
        }
        "disable_rule" => {
            let id = str_arg(payload, &["id"])
                .ok_or_else(|| StoreError::InvalidInput("id is required".into()))?;
            let rule = store.disable_rule(id)?;
            Ok(json!({ "rule": rule }))
        }
        "resolve_conflict" => {
            let winner_id = str_arg(payload, &["winner_id"])
                .ok_or_else(|| StoreError::InvalidInput("winner_id is required".into()))?;
            let loser_ids: Vec<String> = payload
                .get("loser_ids")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            store.resolve_rule_conflict(winner_id, &loser_ids)?;
            Ok(json!({ "resolved": true }))
        }
        "approve_workflow" => {
            let id = str_arg(payload, &["id"])
                .ok_or_else(|| StoreError::InvalidInput("id is required".into()))?;
            let wf = store
                .get_workflow(id)?
                .ok_or_else(|| StoreError::NotFound(format!("workflow {id}")))?;
            let updated = store.upsert_workflow(
                Some(&wf.id),
                &wf.agent_id,
                &wf.title,
                &wf.summary,
                &wf.steps,
                WorkflowStatus::Active,
            )?;
            Ok(json!({ "workflow": updated }))
        }
        // The graph page confirms or revokes a specific link type with its own note.
        "set_kb_link" => {
            let from_kb_id = str_arg(payload, &["from_kb_id"])
                .ok_or_else(|| StoreError::InvalidInput("from_kb_id is required".into()))?;
            let to_kb_id = str_arg(payload, &["to_kb_id"])
                .ok_or_else(|| StoreError::InvalidInput("to_kb_id is required".into()))?;
            let relation = str_arg(payload, &["relation_type"]).unwrap_or("cites");
            let relation = KbLinkType::parse(relation).ok_or_else(|| {
                StoreError::InvalidInput(format!("unknown relation_type {relation}"))
            })?;
            let authority = str_arg(payload, &["authority"]).unwrap_or("human_confirmed");
            let authority = LinkAuthority::parse(authority).ok_or_else(|| {
                StoreError::InvalidInput(format!("unknown authority {authority}"))
            })?;
            let rationale = str_arg(payload, &["rationale"]).unwrap_or("");
            let link =
                store.upsert_kb_link(from_kb_id, to_kb_id, relation, authority, 0.9, rationale)?;
            Ok(json!({ "link": link }))
        }
        "toggle_kb_link" => {
            let from_kb_id = str_arg(payload, &["from_kb_id"])
                .ok_or_else(|| StoreError::InvalidInput("from_kb_id is required".into()))?;
            let to_kb_id = str_arg(payload, &["to_kb_id"])
                .ok_or_else(|| StoreError::InvalidInput("to_kb_id is required".into()))?;
            let enable = payload
                .get("enable")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let authority = if enable {
                LinkAuthority::HumanConfirmed
            } else {
                LinkAuthority::Revoked
            };
            let link = store.upsert_kb_link(
                from_kb_id,
                to_kb_id,
                KbLinkType::Cites,
                authority,
                0.9,
                "用户在知识库页切换授权",
            )?;
            Ok(json!({ "link": link }))
        }
        // Settings share one validator with the `update_setting` MCP tool.
        "set_autonomy_level" => ai_control::update_setting(
            store,
            ai_control::SETTING_AUTONOMY,
            payload.get("level").unwrap_or(&Value::Null),
        ),
        "set_locale" => ai_control::update_setting(
            store,
            ai_control::SETTING_LOCALE,
            payload.get("locale").unwrap_or(&Value::Null),
        ),
        "update_setting" => dispatch_tool(
            store,
            vector_cache,
            "update_setting",
            "fuli-ui",
            "ui",
            payload,
        ),
        "setup_client" | "remove_client" => client_setup_action(action, payload),
        "export_to_file" => {
            let bundle = store.export_portable_bundle()?;
            let base_dir = store
                .db_path()
                .and_then(|p| p.parent())
                .map(ToOwned::to_owned)
                .unwrap_or_else(std::env::temp_dir);
            let export_dir = base_dir.join("exports");
            fs::create_dir_all(&export_dir)?;
            let stamp = now_rfc3339().replace(':', "-");
            let out_path = export_dir.join(format!("fuli-export-{stamp}.json"));
            let pretty = serde_json::to_string_pretty(&bundle)?;
            fs::write(&out_path, pretty)?;
            Ok(json!({
                "path": out_path.display().to_string(),
                "agents": bundle.agents.len(),
                "items": bundle.kb_items.len(),
                "rules": bundle.rules_and_prefs.len(),
            }))
        }
        "run_dreaming" => {
            let proposed = store.suggest_kb_links()?;
            let mut report = serde_json::to_value(run_layer1_scan(store)?)?;
            report["links_proposed"] = json!(proposed
                .iter()
                .map(|l| format!("{} → {}（{} 条提到）", l.from_agent, l.to_agent, l.mentions))
                .collect::<Vec<_>>());
            Ok(report)
        }
        "search_knowledge" => dispatch_tool(
            store,
            vector_cache,
            "search_knowledge",
            "fuli-ui",
            "ui",
            payload,
        ),
        "get_knowledge_item" => dispatch_tool(
            store,
            vector_cache,
            "get_knowledge_item",
            "fuli-ui",
            "ui",
            payload,
        ),
        "create_agent" => dispatch_tool(
            store,
            vector_cache,
            "register_agent",
            "fuli-ui",
            "ui",
            payload,
        ),
        "create_kb_item" => dispatch_tool(
            store,
            vector_cache,
            "propose_knowledge",
            "fuli-ui",
            "ui",
            payload,
        ),
        "create_rule" => dispatch_tool(
            store,
            vector_cache,
            "save_rule_or_preference",
            "fuli-ui",
            "ui",
            payload,
        ),
        "ask_agent" => dispatch_tool(store, vector_cache, "ask_agent", "fuli-ui", "ui", payload),
        "merge_agents"
        | "undo_merge"
        | "move_kb_item"
        | "reorder_agents"
        | "bind_agent"
        | "unbind_agent"
        | "create_child_bot"
        | "set_bot_parent"
        | "split_kb_into_child"
        | "promote_to_parent"
        | "list_idle_temp_bots"
        | "retire_bot"
        | "undo_retire_bot" => dispatch_tool(store, vector_cache, action, "fuli-ui", "ui", payload),
        "concierge_preview" => {
            let mut req = parse_concierge_preview_request(payload)?;
            ai_control::apply_concierge_defaults(store, &mut req)?;
            let preview = preview_concierge_route(store, Some(vector_cache), &req)?;
            let brain = crate::server::brain_client(store, &req, &preview);
            let mut out = serde_json::to_value(preview)?;
            // The concierge reads the message itself: the UI shows that, not a guess.
            out["brain_client"] = json!(brain);
            Ok(out)
        }
        "concierge_correct_route" => {
            let prompt = str_arg(payload, &["prompt"])
                .ok_or_else(|| StoreError::InvalidInput("prompt is required".into()))?;
            let agent_id = str_arg(payload, &["agent_id", "agentId"])
                .ok_or_else(|| StoreError::InvalidInput("agent_id is required".into()))?;
            let learned = record_concierge_route_correction(store, prompt, agent_id)?;
            Ok(json!({ "saved": true, "learned_terms": learned, "agent_id": agent_id }))
        }
        "sync_local_sessions" => {
            let limit = payload
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(40)
                .clamp(1, 100) as usize;
            let summary = sync_local_sessions_into_store(store, limit)?;
            Ok(serde_json::to_value(summary)?)
        }
        "reply_roundtable" => {
            let id = str_arg(payload, &["id"])
                .ok_or_else(|| StoreError::InvalidInput("id is required".into()))?;
            let answer = str_arg(payload, &["answer"])
                .ok_or_else(|| StoreError::InvalidInput("answer is required".into()))?;
            reply_inbox(store, id, answer)?;
            Ok(json!({ "replied": true }))
        }
        other => Err(StoreError::InvalidInput(format!(
            "unknown UI action: {other}"
        ))),
    }
}

/// Parse Concierge route preview/dispatch payload from `fuli-ui` or `fuli ask`.
pub fn parse_concierge_preview_request(payload: &Value) -> StoreResult<ConciergePreviewRequest> {
    let prompt = str_arg(payload, &["prompt", "question"])
        .ok_or_else(|| StoreError::InvalidInput("prompt is required".into()))?
        .to_string();
    let override_agent_id = str_arg(
        payload,
        &[
            "override_agent_id",
            "overrideAgentId",
            "agent_id",
            "agentId",
        ],
    )
    .map(ToOwned::to_owned);
    let override_client = str_arg(
        payload,
        &["override_client", "overrideClient", "client", "toClient"],
    )
    .map(ToOwned::to_owned);
    let override_session_id = str_arg(
        payload,
        &[
            "override_session_id",
            "overrideSessionId",
            "session_id",
            "toSessionId",
        ],
    )
    .map(ToOwned::to_owned);
    let override_mode = str_arg(payload, &["override_mode", "overrideMode", "mode"])
        .and_then(ConciergeDispatchMode::parse);
    let allow_write = payload
        .get("allow_write")
        .or_else(|| payload.get("allowWrite"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok(ConciergePreviewRequest {
        prompt,
        override_agent_id,
        override_client,
        override_session_id,
        override_mode,
        allow_write,
        model: str_arg(payload, &["model"]).and_then(fuli_roundtable::clean_model_name),
        default_client: None,
        session_choice: str_arg(payload, &["session_choice", "sessionChoice"])
            .and_then(fuli_roundtable::SessionChoice::parse),
        attachments: payload
            .get("attachments")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            // Only real files are passed on to a CLI.
            .filter(|p| std::path::Path::new(p).is_file())
            .map(ToOwned::to_owned)
            .collect(),
        thread: payload
            .get("thread")
            .filter(|t| t.is_object())
            .and_then(|t| serde_json::from_value(t.clone()).ok()),
    })
}

/// Parse MCP/UI arguments into `AskAgentInput` and produce a lock-free `AskAgentPlan`.
pub fn prepare_ask_agent_request(
    store: &FuliStore,
    vector_cache: &IdleUnloadVectorCache,
    default_client: &str,
    default_session: &str,
    args: &Value,
) -> StoreResult<AskAgentPlan> {
    let client = str_arg(args, &["client", "clientId"]).unwrap_or(default_client);
    let session_id = str_arg(args, &["sessionId", "session_id"]).unwrap_or(default_session);
    let input = parse_ask_agent_input(store, client, session_id, args)?;
    prepare_ask_agent(store, Some(vector_cache), &input)
}

fn parse_ask_agent_input(
    store: &FuliStore,
    client: &str,
    session_id: &str,
    args: &Value,
) -> StoreResult<AskAgentInput> {
    let to_client = str_arg(args, &["toClient", "to_client"])
        .ok_or_else(|| StoreError::InvalidInput("toClient is required".into()))?
        .to_string();
    let to_session_id = str_arg(args, &["toSessionId", "to_session_id"])
        .unwrap_or("*")
        .to_string();
    let question = str_arg(args, &["question"])
        .ok_or_else(|| StoreError::InvalidInput("question is required".into()))?
        .to_string();
    let force_wake = args
        .get("forceWake")
        .or_else(|| args.get("force_wake"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let allow_memory_fast_path = if force_wake {
        false
    } else {
        args.get("allowMemoryFastPath")
            .or_else(|| args.get("allow_memory_fast_path"))
            .and_then(Value::as_bool)
            .unwrap_or(true)
    };
    let attempt_native_wake = args
        .get("attemptNativeWake")
        .or_else(|| args.get("attempt_native_wake"))
        .and_then(Value::as_bool)
        .unwrap_or(force_wake);
    let wake_timeout_ms = args
        .get("wakeTimeoutMs")
        .or_else(|| args.get("wake_timeout_ms"))
        .and_then(Value::as_u64);
    let cwd = str_arg(args, &["cwd", "projectPath"]).map(ToOwned::to_owned);
    let allow_fresh_session = args
        .get("allowFreshSession")
        .or_else(|| args.get("allow_fresh_session"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let allow_write = args
        .get("allowWrite")
        .or_else(|| args.get("allow_write"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let agent_id = match str_arg(args, &["agentId", "agent_id"]) {
        Some(id) => Some(id.to_string()),
        None => cwd
            .as_deref()
            .and_then(|c| match store.resolve_agent_by_cwd(c).ok()?.0 {
                AgentResolution::Matched { agent, .. } => Some(agent.id),
                _ => None,
            }),
    };
    Ok(AskAgentInput {
        agent_id,
        from_client: client.to_string(),
        from_session_id: session_id.to_string(),
        to_client,
        to_session_id,
        question,
        allow_memory_fast_path,
        attempt_native_wake,
        wake_timeout_ms,
        cwd,
        allow_fresh_session,
        allow_write,
        model: str_arg(args, &["model"]).and_then(fuli_roundtable::clean_model_name),
    })
}

/// Connect / disconnect an AI client. Needs no database: `fuli-context` runs it outside
/// the store lock (it may wait on the client's own CLI, e.g. `claude mcp add-json`).
pub fn client_setup_action(action: &str, payload: &Value) -> StoreResult<Value> {
    let raw = str_arg(payload, &["client"])
        .ok_or_else(|| StoreError::InvalidInput("client is required".into()))?;
    let client = ClientKind::parse(raw)
        .ok_or_else(|| StoreError::InvalidInput(format!("unsupported client: {raw}")))?;
    let plan = if action == "remove_client" {
        remove_setup(client, None, true)
    } else {
        run_setup(client, None, &resolve_fuli_cli_path(None), true)
    }
    .map_err(StoreError::InvalidInput)?;
    Ok(serde_json::to_value(plan)?)
}

/// Chinese system language -> Chinese UI; anything else (or unknown) -> English.
pub(crate) fn default_ui_locale(system: Option<&str>) -> &'static str {
    match system {
        Some(tag) if tag.to_ascii_lowercase().starts_with("zh") => "zh-CN",
        _ => "en-US",
    }
}

fn string_list(args: &Value, keys: &[&str]) -> Vec<String> {
    keys.iter()
        .find_map(|k| args.get(*k).and_then(Value::as_array))
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(String::from))
        .collect()
}

fn str_arg<'a>(args: &'a Value, keys: &[&str]) -> Option<&'a str> {
    for k in keys {
        if let Some(s) = args.get(*k).and_then(Value::as_str)
            && !s.trim().is_empty()
        {
            return Some(s);
        }
    }
    None
}

fn resolve_agent_id_arg(store: &FuliStore, args: &Value) -> StoreResult<String> {
    if let Some(id) = str_arg(args, &["agentId", "agent_id"]) {
        return Ok(id.to_string());
    }
    if let Some(cwd) = str_arg(args, &["cwd", "projectPath"]) {
        let (res, _) = store.resolve_agent_by_cwd(cwd)?;
        if let AgentResolution::Matched { agent, .. } = res {
            return Ok(agent.id);
        }
    }
    // Decision 0.1: work from a folder that belongs to no FULI Bot goes into the dashed
    // "临时项目" sandbox instead of failing or polluting a formal project.
    Ok(temporary_project_agent(store)?.id)
}

pub const TEMP_PROJECT_NAME: &str = "临时项目";

/// A stable key for a rule saved without one: the same words give the same key.
fn keyless_rule_key(content: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in content.trim().as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("rule.{:012x}", h & 0xffff_ffff_ffff)
}

/// Which project an AI's read (search, work lines) covers. A folder that belongs to no
/// project reads the "临时项目" sandbox, the same place its writes go, never every
/// project at once. Only the desktop window itself (`fuli-ui`) may search everything.
fn read_scope_agent(store: &FuliStore, client: &str, args: &Value) -> StoreResult<Option<String>> {
    if let Some(id) = str_arg(args, &["agentId", "agent_id"]) {
        return Ok(Some(id.to_string()));
    }
    if let Some(cwd) = str_arg(args, &["cwd", "projectPath"])
        && let AgentResolution::Matched { agent, .. } = store.resolve_agent_by_cwd(cwd)?.0
    {
        return Ok(Some(agent.id));
    }
    if client == "fuli-ui" {
        return Ok(None);
    }
    Ok(Some(temporary_project_agent(store)?.id))
}

/// The single shared temporary project (created on first use; `create_agent` is
/// idempotent by name). Its description is what the graph uses to draw it dashed.
fn temporary_project_agent(store: &FuliStore) -> StoreResult<fuli_domain::FuliAgent> {
    store.create_agent(
        TEMP_PROJECT_NAME,
        "临时项目：未归属任何 FULI Bot 的目录里产生的规矩、知识和工作线先放在这里，不进正式项目；反复出现时可转正。",
        "zh-CN",
        "",
    )
}

#[cfg(test)]
mod arrange_tests {
    use super::*;

    #[test]
    fn an_imported_bot_can_be_linked_to_its_repo_and_unlinked_again() {
        let store = FuliStore::open_in_memory().unwrap();
        let cache = IdleUnloadVectorCache::new();
        let a = store.create_agent("复利", "", "zh-CN", "").unwrap().id;
        let ui = |action: &str, payload: Value| handle_ui_action(&store, &cache, action, &payload);
        let out = ui(
            "bind_agent",
            json!({ "agentId": a, "gitRemote": "git@github.com:Owner/Repo.git" }),
        )
        .unwrap();
        let binding = out["bindings"][0]["id"].as_str().unwrap().to_string();
        let listed = dispatch_tool(&store, &cache, "list_agents", "t", "s", &json!({})).unwrap();
        assert_eq!(listed["agents"][0]["bindings"][0]["id"], binding.as_str());
        assert_eq!(store.list_agent_bindings(&a).unwrap().len(), 1);
        assert!(ui("bind_agent", json!({ "agentId": a })).is_err());
        assert!(
            ui(
                "bind_agent",
                json!({ "agentId": "nope", "dirPath": "/tmp" })
            )
            .is_err()
        );
        let removed = ui("unbind_agent", json!({ "bindingId": binding })).unwrap();
        assert_eq!(removed["removed"], true);
        assert!(store.list_agent_bindings(&a).unwrap().is_empty());
    }

    #[test]
    fn ui_merge_returns_an_undo_record_that_the_undo_action_accepts() {
        let store = FuliStore::open_in_memory().unwrap();
        let cache = IdleUnloadVectorCache::new();
        let a = store.create_agent("甲", "", "zh-CN", "").unwrap().id;
        let b = store.create_agent("乙", "", "zh-CN", "").unwrap().id;
        let ui = |action: &str, payload: Value| {
            handle_ui_action(&store, &cache, action, &payload)
                .unwrap_or_else(|e| panic!("{action} failed: {e}"))
        };

        let merged = ui("merge_agents", json!({ "from": a, "into": b }));
        assert_eq!(store.list_agents(false).unwrap().len(), 1);
        ui("undo_merge", json!({ "undo": merged["undo"] }));
        assert_eq!(store.list_agents(false).unwrap().len(), 2);

        ui("reorder_agents", json!({ "agentIds": [a, b] }));
        let ids: Vec<_> = store
            .list_agents(false)
            .unwrap()
            .into_iter()
            .map(|x| x.id)
            .collect();
        assert_eq!(ids, vec![a.clone(), b.clone()]);

        let created = ui(
            "create_kb_item",
            json!({ "agentId": a, "title": "端口", "body": "2727" }),
        );
        let item_id = created
            .pointer("/item/id")
            .and_then(Value::as_str)
            .expect("created item id")
            .to_string();
        let moved = ui("move_kb_item", json!({ "itemId": item_id, "toAgentId": b }));
        let b_kb = store.primary_kb_for_agent(&b).unwrap().unwrap().id;
        assert_eq!(moved["kb_id"], b_kb);
        ui(
            "move_kb_item",
            json!({ "itemId": item_id, "toKbId": moved["previous_kb_id"] }),
        );
        let a_kb = store.primary_kb_for_agent(&a).unwrap().unwrap().id;
        assert_eq!(store.get_kb_item(&item_id).unwrap().unwrap().kb_id, a_kb);

        assert!(
            handle_ui_action(
                &store,
                &cache,
                "merge_agents",
                &json!({ "from": a, "into": a })
            )
            .is_err()
        );
    }
}

#[cfg(test)]
mod temp_project_tests {
    use super::*;

    #[test]
    fn writes_from_an_unbound_folder_land_in_one_shared_temporary_project() {
        let store = FuliStore::open_in_memory().unwrap();
        let cache = IdleUnloadVectorCache::new();
        let cwd = "/tmp/not-a-fuli-project";
        let call = |tool: &str, args: Value| {
            dispatch_tool(&store, &cache, tool, "claude-code", "sess-temp", &args)
                .unwrap_or_else(|e| panic!("{tool} failed: {e}"))
        };

        call(
            "save_rule_or_preference",
            json!({ "cwd": cwd, "content": "回复用中文", "prefKey": "reply.lang", "humanExplicit": true }),
        );
        call(
            "checkpoint_workstream",
            json!({ "cwd": cwd, "goal": "临时调查" }),
        );
        call(
            "propose_knowledge",
            json!({ "cwd": cwd, "title": "临时发现", "body": "端口 2727 被占用时换 2728" }),
        );
        call(
            "manage_workflow",
            json!({ "cwd": cwd, "op": "upsert", "title": "临时流程", "steps": ["a"] }),
        );

        let agents = store.list_agents(false).unwrap();
        let temps: Vec<_> = agents
            .iter()
            .filter(|a| a.name == TEMP_PROJECT_NAME)
            .collect();
        assert_eq!(temps.len(), 1, "exactly one shared temporary project");
        assert_eq!(agents.len(), 1, "no formal project was created or polluted");
        assert!(
            temps[0].description.contains("临时项目"),
            "graph draws it dashed"
        );
    }
}

#[cfg(test)]
mod set_kb_link_tests {
    use super::*;

    #[test]
    fn graph_confirm_and_revoke_reach_the_store() {
        let store = FuliStore::open_in_memory().unwrap();
        let cache = IdleUnloadVectorCache::new();
        let a = store.create_kb("甲", "", "zh-CN", false).unwrap();
        let b = store.create_kb("乙", "", "zh-CN", false).unwrap();
        let send = |authority: &str| {
            handle_ui_action(
                &store,
                &cache,
                "set_kb_link",
                &json!({
                    "from_kb_id": a.id, "to_kb_id": b.id,
                    "relation_type": "inherits", "authority": authority,
                    "rationale": "在关系图谱中确认"
                }),
            )
            .unwrap()
        };
        send("human_confirmed");
        let links = store.list_kb_links().unwrap();
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].relation_type, KbLinkType::Inherits);
        assert_eq!(links[0].authority, LinkAuthority::HumanConfirmed);
        send("revoked");
        assert_eq!(
            store.list_kb_links().unwrap()[0].authority,
            LinkAuthority::Revoked
        );
        let bad = handle_ui_action(
            &store,
            &cache,
            "set_kb_link",
            &json!({ "from_kb_id": a.id, "to_kb_id": b.id, "authority": "maybe" }),
        );
        assert!(bad.is_err());
    }
}

#[cfg(test)]
mod locale_default_tests {
    use super::default_ui_locale;

    #[test]
    fn chinese_device_gets_chinese_everything_else_english() {
        for zh in ["zh-CN", "zh-Hans-CN", "zh-TW", "zh_CN.UTF-8", "ZH"] {
            assert_eq!(default_ui_locale(Some(zh)), "zh-CN", "{zh}");
        }
        for other in ["en-US", "ja-JP", "fr", ""] {
            assert_eq!(default_ui_locale(Some(other)), "en-US", "{other}");
        }
        assert_eq!(default_ui_locale(None), "en-US");
    }

    #[test]
    fn the_asker_can_read_answers_with_check_outbox() {
        let store = fuli_store::FuliStore::open_in_memory().unwrap();
        let cache = fuli_search::IdleUnloadVectorCache::new();
        store
            .insert_roundtable_exchange(
                None,
                "codex",
                "s1",
                "claude-code",
                "s2",
                "测试过了吗",
                Some("过了"),
                fuli_domain::WakeStatus::WokenReplied,
            )
            .unwrap();
        store
            .insert_roundtable_exchange(
                None,
                "codex",
                "s9",
                "claude-code",
                "s2",
                "还有别的吗",
                None,
                fuli_domain::WakeStatus::QueuedInbox,
            )
            .unwrap();
        store
            .insert_roundtable_exchange(
                None,
                "cursor",
                "c1",
                "codex",
                "s1",
                "不是你问的",
                None,
                fuli_domain::WakeStatus::QueuedInbox,
            )
            .unwrap();
        let out = crate::dispatch::dispatch_tool(
            &store,
            &cache,
            "check_outbox",
            "codex",
            "s1",
            &serde_json::json!({}),
        )
        .unwrap();
        assert_eq!(
            (out["answered"].as_u64(), out["waiting"].as_u64()),
            (Some(1), Some(1))
        );
        let only_here = crate::dispatch::dispatch_tool(
            &store,
            &cache,
            "check_outbox",
            "codex",
            "s1",
            &serde_json::json!({ "thisSessionOnly": true }),
        )
        .unwrap();
        assert_eq!(only_here["asked"].as_array().unwrap().len(), 1);
        assert_eq!(only_here["asked"][0]["answer"], "过了");
    }
}

#[cfg(test)]
mod recall_stats_tests {
    use super::*;

    #[test]
    fn rules_saved_without_a_key_are_both_delivered_not_a_conflict() {
        let store = FuliStore::open_in_memory().unwrap();
        let cache = IdleUnloadVectorCache::new();
        let agent = store.create_agent("演示", "", "zh-CN", "").unwrap();
        for (scope, content) in [
            ("personal_global", "回复一律用中文"),
            ("agent", "提交前必须跑 cargo test"),
        ] {
            dispatch_tool(
                &store,
                &cache,
                "save_rule_or_preference",
                "claude-code",
                "s",
                &json!({
                    "scopeKind": scope, "agentId": agent.id, "content": content,
                    "constraintClass": "hard_rule", "humanExplicit": true
                }),
            )
            .unwrap();
        }
        let rules = store
            .resolve_effective_rules(Some(&agent.id), None)
            .unwrap();
        assert_eq!(rules.hard_rules.len(), 2, "{:?}", rules.conflicts);
        assert!(rules.conflicts.is_empty());
        assert_eq!(keyless_rule_key("a"), keyless_rule_key(" a "));
    }

    #[test]
    fn a_folder_of_no_project_cannot_read_another_projects_knowledge_or_work() {
        let store = FuliStore::open_in_memory().unwrap();
        let cache = IdleUnloadVectorCache::new();
        let agent = store.create_agent("潮池账本", "", "zh-CN", "").unwrap();
        handle_ui_action(
            &store,
            &cache,
            "create_kb_item",
            &json!({ "agentId": agent.id, "title": "预发布端口", "body": "预发布环境监听 8443 端口" }),
        )
        .unwrap();
        dispatch_tool(
            &store,
            &cache,
            "checkpoint_workstream",
            "claude-code",
            "s",
            &json!({
                "agentId": agent.id, "title": "改端口", "goal": "改端口"
            }),
        )
        .unwrap();
        let elsewhere =
            json!({ "query": "预发布 端口", "includeProposals": true, "cwd": "/nowhere/else" });
        let call = |tool: &str, client: &str, args: &Value| {
            dispatch_tool(&store, &cache, tool, client, "s", args).unwrap()
        };
        let hits = call("search_knowledge", "codex", &elsewhere);
        assert!(hits["hits"].as_array().unwrap().is_empty(), "{hits}");
        let ws = call(
            "list_workstreams",
            "codex",
            &json!({ "cwd": "/nowhere/else" }),
        );
        assert!(ws["workstreams"].as_array().unwrap().is_empty(), "{ws}");
        let wf = call(
            "manage_workflow",
            "codex",
            &json!({ "op": "list", "cwd": "/nowhere/else" }),
        );
        assert!(wf["workflows"].as_array().unwrap().is_empty(), "{wf}");
        // The project itself, and the desktop window, still find it.
        let mine = call(
            "search_knowledge",
            "codex",
            &json!({ "query": "预发布 端口", "includeProposals": true, "agentId": agent.id }),
        );
        assert!(!mine["hits"].as_array().unwrap().is_empty());
        let ui = call(
            "search_knowledge",
            "fuli-ui",
            &json!({ "query": "预发布 端口", "includeProposals": true }),
        );
        assert!(!ui["hits"].as_array().unwrap().is_empty());
    }

    #[test]
    fn agent_searches_are_counted_and_checkpoint_reuse_marks_success() {
        let store = FuliStore::open_in_memory().unwrap();
        let cache = IdleUnloadVectorCache::new();
        let agent = store.create_agent("潮池账本", "", "zh-CN", "").unwrap();
        let call = |tool: &str, client: &str, args: Value| {
            dispatch_tool(&store, &cache, tool, client, "sess-1", &args)
                .unwrap_or_else(|e| panic!("{tool} failed: {e}"))
        };
        let created = handle_ui_action(
            &store,
            &cache,
            "create_kb_item",
            &json!({ "agentId": agent.id, "title": "预发布端口", "body": "预发布环境监听 8443 端口" }),
        )
        .unwrap();
        let item_id = created["item"]["id"].as_str().unwrap().to_string();

        let found = call(
            "search_knowledge",
            "claude-code",
            json!({ "query": "预发布 端口", "agentId": agent.id, "includeProposals": true }),
        );
        assert_eq!(found["hits"][0]["id"], item_id.as_str());
        assert!(
            found.get("embed_model").is_none(),
            "internal field not sent"
        );
        call(
            "search_knowledge",
            "claude-code",
            json!({ "query": "完全无关的问题", "agentId": agent.id }),
        );
        // The desktop window's own searches are not Agent recalls.
        call("search_knowledge", "fuli-ui", json!({ "query": "端口" }));

        call(
            "checkpoint_workstream",
            "claude-code",
            json!({
                "agentId": agent.id,
                "goal": "改端口",
                "reusedRefs": [{ "kind": "kb_item", "id": item_id, "rev": 1 }]
            }),
        );

        let s = store.recall_stats(7, Some(&agent.id)).unwrap();
        assert_eq!(
            (s.requests, s.with_hits, s.empty, s.succeeded),
            (2, 1, 1, 1)
        );
        assert_eq!(s.success_rate, Some(0.5));
        assert!(s.p95_latency_ms.is_some());

        let snap = build_dashboard_snapshot(&store, &cache, &[]).unwrap();
        assert_eq!(snap["recall_stats"]["last_7_days"]["requests"], 2);
    }
}

#[cfg(test)]
mod session_command_tests {
    use super::*;

    #[test]
    fn whole_message_commands_switch_recording() {
        assert_eq!(
            session_command("/fuli off").map(|c| c.0),
            Some(SessionControlMode::Disabled)
        );
        assert_eq!(
            session_command(" FULI 停止记录 ").map(|c| c.0),
            Some(SessionControlMode::Disabled)
        );
        assert_eq!(
            session_command("fuli：暂停记录").map(|c| c.0),
            Some(SessionControlMode::CapturePaused)
        );
        assert_eq!(
            session_command("fuli 恢复记录").map(|c| c.0),
            Some(SessionControlMode::Normal)
        );
        assert!(session_command("帮我看看 fuli off 这个命令怎么实现").is_none());
        assert!(session_command("fuli").is_none());
    }

    #[test]
    fn the_command_turns_the_session_off_and_is_not_recorded() {
        let store = FuliStore::open_in_memory().unwrap();
        let (_, packet) =
            handle_hook_event(&store, "codex", "prompt", "/w", Some("s1"), Some("fuli off"))
                .unwrap();
        assert_eq!(packet["control_mode"], "disabled");
        assert_eq!(packet["session_command"], true);
        assert_eq!(
            store.get_session("codex", "s1").unwrap().unwrap().control_mode,
            SessionControlMode::Disabled
        );
        handle_hook_event(&store, "codex", "prompt", "/w", Some("s1"), Some("fuli on")).unwrap();
        assert_eq!(
            store.get_session("codex", "s1").unwrap().unwrap().control_mode,
            SessionControlMode::Normal
        );
    }
}
