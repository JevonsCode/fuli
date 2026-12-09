//! The short form of each thing, for lists. A list answers "what is there"; the full
//! record is one more call away, so lists stay cheap for a bot to read.

use serde_json::{Value, json};

use fuli_domain::{
    Bot, Call, Checkpoint, Habit, Knowledge, Message, Project, Proposal, TidyRun, WorkItem,
    Workflow,
};

use crate::calls::clip_chars;

pub const PREVIEW_CHARS: usize = 160;

pub fn preview(text: &str) -> String {
    clip_chars(text, PREVIEW_CHARS)
}

pub fn project(p: &Project) -> Value {
    json!({
        "id": p.id,
        "name": p.name,
        "about": p.description,
        "archived": p.archived,
    })
}

pub fn bot(b: &Bot) -> Value {
    json!({
        "id": b.id,
        "name": b.name,
        "duty": b.duty,
        "reply_lang": b.reply_lang,
        "home_client": b.home_client,
        "archived": b.archived,
    })
}

pub fn work(w: &WorkItem) -> Value {
    json!({
        "id": w.id,
        "project_id": w.project_id,
        "bot_id": w.bot_id,
        "title": w.title,
        "status": w.status,
        "state": preview(&w.state),
        "needs_decision": w.needs_decision,
        "updated_at": w.updated_at,
    })
}

/// A board row as `fuli_start` gives it: the caller's own project, so no project id, and
/// the bot by name.
pub fn board_line(w: &WorkItem, bot_name: Option<&str>) -> Value {
    let mut line = json!({
        "id": w.id,
        "title": w.title,
        "status": w.status,
        "state": preview(&w.state),
    });
    if !w.needs_decision.trim().is_empty() {
        line["needs_decision"] = json!(preview(&w.needs_decision));
    }
    if let Some(name) = bot_name {
        line["bot"] = json!(name);
    }
    line
}

/// A board row whole: its state, its next steps and where it was last left, everything
/// `fuli_start` gives of a row it picks up, so a handoff clipped there can be read here.
pub fn work_in_full(w: &WorkItem, last: Option<&Checkpoint>) -> Value {
    let mut row = work(w);
    row["state"] = json!(w.state);
    row["next_steps"] = json!(w.next_steps);
    row["last_checkpoint"] = json!(last.map(checkpoint));
    row
}

/// Where a board row was last left, whole.
pub fn checkpoint(c: &Checkpoint) -> Value {
    json!({
        "state": c.state,
        "next_steps": c.next_steps,
        "decisions": c.decisions,
        "by": c.client_id,
        "at": c.created_at,
    })
}

pub fn knowledge(k: &Knowledge) -> Value {
    json!({
        "id": k.id,
        "project_id": k.project_id,
        "kind": k.kind,
        "status": k.status,
        "title": k.title,
        "body": preview(&k.body),
        "needs_review": k.needs_review,
        "updated_at": k.updated_at,
    })
}

pub fn habit(h: &Habit) -> Value {
    json!({
        "id": h.id,
        "scope": h.scope,
        "scope_id": h.scope_id,
        "class": h.class,
        "key": h.key,
        "content": preview(&h.content),
        "status": h.status,
        "in_effect": h.in_effect(),
        "updated_at": h.updated_at,
    })
}

pub fn workflow(w: &Workflow) -> Value {
    json!({
        "id": w.id,
        "project_id": w.project_id,
        "bot_id": w.bot_id,
        "title": w.title,
        "summary": preview(&w.summary),
        "steps": w.steps.len(),
        "status": w.status,
        "runs": w.run_count,
        "updated_at": w.updated_at,
    })
}

/// `quotes` are the words it rests on, as [`super::said::quoted`] shapes them.
pub fn proposal(p: &Proposal, quotes: Vec<Value>) -> Value {
    json!({
        "id": p.id,
        "op": p.op,
        "project_id": p.project_id,
        "status": p.status,
        "basis": p.basis,
        "source": p.source,
        "what": p.payload,
        "quotes": quotes,
        "reason": p.reason,
        "auto_applied": p.auto_applied,
        "created_at": p.created_at,
    })
}

pub fn message(m: &Message, from: &str) -> Value {
    json!({
        "id": m.id,
        "from": from,
        "kind": m.kind,
        "body": m.body,
        "reply": m.reply,
        "status": m.status,
        "at": m.created_at,
    })
}

pub fn call(c: &Call) -> Value {
    json!({
        "id": c.id,
        "parent_id": c.parent_id,
        "trace_id": c.trace_id,
        "source": c.source,
        "tool": c.tool,
        "title": c.title,
        "detail": c.detail,
        "client": c.client_id,
        "project_id": c.project_id,
        "bot_id": c.bot_id,
        "ok": c.ok,
        "ms": c.duration_us / 1000,
        "tokens": c.tokens_est,
        "at": c.created_at,
    })
}

pub fn tidy_run(r: &TidyRun) -> Value {
    json!({
        "id": r.id,
        "status": r.status,
        "source": r.source_name,
        "model": r.model,
        "turns": r.episodes_seen,
        "proposals": r.proposals_made,
        "applied": r.auto_applied,
        "dropped": r.rejected_by_checks,
        "tokens_in": r.tokens_in,
        "tokens_out": r.tokens_out,
        "note": r.note,
        "started_at": r.started_at,
        "ended_at": r.ended_at,
    })
}
