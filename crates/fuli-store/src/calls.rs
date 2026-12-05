//! The call log: one row every time anything uses FULI, linked to the call that caused it.
//! Nothing here is pruned automatically.

use rusqlite::{OptionalExtension, params};

use fuli_domain::{Call, CallQuery, CallSource, new_id, normalize_client_id, now_rfc3339};

use crate::error::StoreResult;
use crate::store::{Store, given, not_found, parse_column, sql_limit};

const CALL_COLS: &str = "id, parent_id, trace_id, source, tool, title, detail, client_id, session_id, \
     project_id, bot_id, ok, duration_us, tokens_est, created_at";
const DEFAULT_CALL_LIMIT: usize = 100;
const MAX_CALL_LIMIT: usize = 500;

fn row_to_call(r: &rusqlite::Row<'_>) -> rusqlite::Result<Call> {
    Ok(Call {
        id: r.get(0)?,
        parent_id: r.get(1)?,
        trace_id: r.get(2)?,
        source: parse_column(r.get(3)?, CallSource::parse, "call source")?,
        tool: r.get(4)?,
        title: r.get(5)?,
        detail: r.get(6)?,
        client_id: r.get(7)?,
        session_id: r.get(8)?,
        project_id: r.get(9)?,
        bot_id: r.get(10)?,
        ok: r.get(11)?,
        duration_us: r.get(12)?,
        tokens_est: r.get(13)?,
        created_at: r.get(14)?,
    })
}

/// One call to record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallInput {
    pub parent_id: Option<String>,
    /// When not given, the parent's trace is used; without a parent a new one is started.
    pub trace_id: Option<String>,
    pub source: CallSource,
    pub tool: String,
    pub title: String,
    pub detail: String,
    pub client_id: String,
    pub session_id: String,
    pub project_id: Option<String>,
    pub bot_id: Option<String>,
    pub ok: bool,
    pub duration_us: i64,
    pub tokens_est: i64,
    /// The full content behind the call, kept apart from the list.
    pub body: Option<String>,
}

/// How a call that was logged when it began turned out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallResult {
    pub ok: bool,
    pub detail: String,
    pub duration_us: i64,
    pub tokens_est: i64,
    pub body: Option<String>,
}

impl Store {
    /// Fills in the result of a long call (a wake) that was logged at its start so the
    /// calls it caused could point at it.
    pub fn finish_call(&self, id: &str, result: &CallResult) -> StoreResult<Call> {
        self.in_transaction(|s| {
            let changed = s.conn.execute(
                "UPDATE calls SET ok = ?2, detail = ?3, duration_us = ?4, tokens_est = ?5 WHERE id = ?1",
                params![id, result.ok, result.detail, result.duration_us, result.tokens_est],
            )?;
            if changed == 0 {
                return Err(not_found("call", id));
            }
            if let Some(body) = &result.body {
                s.conn.execute(
                    "INSERT INTO call_bodies (call_id, body) VALUES (?1, ?2)
                     ON CONFLICT(call_id) DO UPDATE SET body = excluded.body",
                    params![id, body],
                )?;
            }
            Ok(())
        })?;
        self.get_call(id)?.ok_or_else(|| not_found("call", id))
    }

    pub fn log_call(&self, input: &CallInput) -> StoreResult<Call> {
        let parent_id = given(input.parent_id.as_deref());
        let trace_id = match given(input.trace_id.as_deref()) {
            Some(trace) => trace,
            None => match &parent_id {
                Some(parent) => self
                    .conn
                    .query_row("SELECT trace_id FROM calls WHERE id = ?1", [parent], |r| {
                        r.get(0)
                    })
                    .optional()?
                    .unwrap_or_else(new_id),
                None => new_id(),
            },
        };
        let client_id = if input.client_id.trim().is_empty() {
            String::new()
        } else {
            normalize_client_id(&input.client_id)
        };
        let id = new_id();
        self.in_transaction(|s| {
            s.conn.execute(
                "INSERT INTO calls (id, parent_id, trace_id, source, tool, title, detail, client_id, session_id,
                     project_id, bot_id, ok, duration_us, tokens_est, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
                params![
                    id,
                    parent_id,
                    trace_id,
                    input.source.as_str(),
                    input.tool.trim(),
                    input.title.trim(),
                    input.detail,
                    client_id,
                    input.session_id.trim(),
                    given(input.project_id.as_deref()),
                    given(input.bot_id.as_deref()),
                    input.ok,
                    input.duration_us,
                    input.tokens_est,
                    now_rfc3339()
                ],
            )?;
            if let Some(body) = &input.body {
                s.conn.execute(
                    "INSERT INTO call_bodies (call_id, body) VALUES (?1, ?2)",
                    params![id, body],
                )?;
            }
            Ok(())
        })?;
        self.get_call(&id)?.ok_or_else(|| not_found("call", &id))
    }

    pub fn get_call(&self, id: &str) -> StoreResult<Option<Call>> {
        self.conn
            .query_row(
                &format!("SELECT {CALL_COLS} FROM calls WHERE id = ?1"),
                [id],
                row_to_call,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn call_body(&self, id: &str) -> StoreResult<Option<String>> {
        self.conn
            .query_row(
                "SELECT body FROM call_bodies WHERE call_id = ?1",
                [id],
                |r| r.get(0),
            )
            .optional()
            .map_err(Into::into)
    }

    /// Calls matching every given filter, newest first (100 by default, at most 500).
    pub fn calls(&self, query: &CallQuery) -> StoreResult<Vec<Call>> {
        let client = given(query.client_id.as_deref()).map(|c| normalize_client_id(&c));
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {CALL_COLS} FROM calls
             WHERE (?1 IS NULL OR project_id = ?1) AND (?2 IS NULL OR bot_id = ?2)
               AND (?3 IS NULL OR client_id = ?3) AND (?4 IS NULL OR session_id = ?4)
               AND (?5 IS NULL OR trace_id = ?5) AND (?6 IS NULL OR source = ?6)
               AND (?7 IS NULL OR tool = ?7 OR tool LIKE ?7 || ':%')
               AND (?8 IS NULL OR created_at < ?8)
               AND (?10 IS NULL OR (created_at, rowid) <
                    (SELECT created_at, rowid FROM calls WHERE id = ?10))
             ORDER BY created_at DESC, rowid DESC LIMIT ?9"
        ))?;
        let rows = stmt
            .query_map(
                params![
                    given(query.project_id.as_deref()),
                    given(query.bot_id.as_deref()),
                    client,
                    given(query.session_id.as_deref()),
                    given(query.trace_id.as_deref()),
                    query.source.map(|x| x.as_str()),
                    given(query.tool.as_deref()),
                    given(query.before.as_deref()),
                    sql_limit(query.limit, DEFAULT_CALL_LIMIT, MAX_CALL_LIMIT),
                    given(query.before_id.as_deref())
                ],
                row_to_call,
            )?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Every call of one chain, oldest first.
    pub fn call_chain(&self, trace_id: &str) -> StoreResult<Vec<Call>> {
        self.calls_where("trace_id = ?1", trace_id)
    }

    /// The calls one call caused directly, oldest first.
    pub fn children_of(&self, call_id: &str) -> StoreResult<Vec<Call>> {
        self.calls_where("parent_id = ?1", call_id)
    }

    fn calls_where(&self, condition: &str, value: &str) -> StoreResult<Vec<Call>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {CALL_COLS} FROM calls WHERE {condition} ORDER BY created_at, rowid"
        ))?;
        let rows = stmt
            .query_map([value], row_to_call)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(parent: Option<&str>, tool: &str) -> CallInput {
        CallInput {
            parent_id: parent.map(str::to_string),
            trace_id: None,
            source: CallSource::Mcp,
            tool: tool.into(),
            title: format!("ran {tool}"),
            detail: String::new(),
            client_id: "Claude".into(),
            session_id: "s1".into(),
            project_id: None,
            bot_id: None,
            ok: true,
            duration_us: 120,
            tokens_est: 40,
            body: None,
        }
    }

    #[test]
    fn a_child_call_inherits_its_parents_trace_and_the_chain_reads_oldest_first() {
        let s = Store::open_in_memory().unwrap();
        let root = s.log_call(&call(None, "prompt_submit")).unwrap();
        let child = s.log_call(&call(Some(&root.id), "fuli_recall")).unwrap();
        let grandchild = s.log_call(&call(Some(&child.id), "search")).unwrap();
        let other = s.log_call(&call(None, "prompt_submit")).unwrap();
        assert_eq!(child.trace_id, root.trace_id);
        assert_eq!(grandchild.trace_id, root.trace_id);
        assert_ne!(other.trace_id, root.trace_id);
        assert_eq!(root.client_id, "claude-code");

        let chain: Vec<String> = s
            .call_chain(&root.trace_id)
            .unwrap()
            .into_iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(
            chain,
            [root.id.clone(), child.id.clone(), grandchild.id.clone()]
        );
        assert_eq!(s.children_of(&root.id).unwrap()[0].id, child.id);

        let explicit = s
            .log_call(&CallInput {
                trace_id: Some("t-fixed".into()),
                ..call(Some(&root.id), "x")
            })
            .unwrap();
        assert_eq!(explicit.trace_id, "t-fixed");
        let orphan = s.log_call(&call(Some("missing"), "x")).unwrap();
        assert!(!orphan.trace_id.is_empty());
    }

    #[test]
    fn the_body_is_kept_apart_and_the_list_is_newest_first_with_filters() {
        let s = Store::open_in_memory().unwrap();
        let with_body = s
            .log_call(&CallInput {
                body: Some("full recall result".into()),
                ..call(None, "fuli_recall")
            })
            .unwrap();
        let hook = s
            .log_call(&CallInput {
                source: CallSource::Hook,
                ok: false,
                ..call(None, "stop")
            })
            .unwrap();
        assert_eq!(
            s.call_body(&with_body.id).unwrap().as_deref(),
            Some("full recall result")
        );
        assert_eq!(s.call_body(&hook.id).unwrap(), None);

        let all: Vec<String> = s
            .calls(&CallQuery::default())
            .unwrap()
            .into_iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(all, [hook.id.clone(), with_body.id.clone()]);
        let hooks = s
            .calls(&CallQuery {
                source: Some(CallSource::Hook),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(hooks.len(), 1);
        assert!(!hooks[0].ok);
        let by_client = CallQuery {
            client_id: Some("claude".into()),
            tool: Some("stop".into()),
            ..Default::default()
        };
        assert_eq!(s.calls(&by_client).unwrap().len(), 1);
        assert_eq!(
            s.calls(&CallQuery {
                limit: Some(1),
                ..Default::default()
            })
            .unwrap()
            .len(),
            1
        );
        let before = CallQuery {
            before: Some("2000-01-01T00:00:00Z".into()),
            ..Default::default()
        };
        assert!(s.calls(&before).unwrap().is_empty());

        // Both calls were made within one second: paging by id still finds the older one.
        let older = CallQuery {
            before_id: Some(all[0].clone()),
            ..Default::default()
        };
        let older: Vec<String> = s.calls(&older).unwrap().into_iter().map(|c| c.id).collect();
        assert_eq!(older, all[1..]);

        // A tool's name covers its actions, which are logged as `tool:action`.
        let action = s.log_call(&call(None, "fuli_manage:bot.list")).unwrap();
        s.log_call(&call(None, "fuli_manager")).unwrap();
        let family = CallQuery {
            tool: Some("fuli_manage".into()),
            ..Default::default()
        };
        let family: Vec<String> = s
            .calls(&family)
            .unwrap()
            .into_iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(family, [action.id]);
    }
}
