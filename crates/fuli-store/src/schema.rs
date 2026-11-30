use rusqlite::Connection;

use crate::error::StoreResult;

pub const SCHEMA_VERSION: i32 = 10;

const DDL_V1: &str = r#"
CREATE TABLE IF NOT EXISTS agents (
    id            TEXT PRIMARY KEY,
    name          TEXT NOT NULL,
    name_key      TEXT NOT NULL UNIQUE,
    description   TEXT NOT NULL DEFAULT '',
    reply_lang    TEXT NOT NULL DEFAULT 'zh-CN',
    persona_note  TEXT NOT NULL DEFAULT '',
    archived      INTEGER NOT NULL DEFAULT 0,
    created_at    TEXT NOT NULL,
    updated_at    TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS agent_bindings (
    id            TEXT PRIMARY KEY,
    agent_id      TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
    kind          TEXT NOT NULL CHECK (kind IN ('git_remote', 'dir_path')),
    canonical_key TEXT NOT NULL,
    role          TEXT NOT NULL DEFAULT 'own' CHECK (role IN ('own', 'reference')),
    label         TEXT NOT NULL DEFAULT '',
    created_at    TEXT NOT NULL,
    UNIQUE(agent_id, kind, canonical_key)
);
CREATE INDEX IF NOT EXISTS idx_agent_bindings_lookup ON agent_bindings(kind, canonical_key);

CREATE TABLE IF NOT EXISTS knowledge_bases (
    id            TEXT PRIMARY KEY,
    name          TEXT NOT NULL,
    name_key      TEXT NOT NULL UNIQUE,
    description   TEXT NOT NULL DEFAULT '',
    default_lang  TEXT NOT NULL DEFAULT 'zh-CN',
    read_only     INTEGER NOT NULL DEFAULT 0,
    created_at    TEXT NOT NULL,
    updated_at    TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS agent_kb_mounts (
    agent_id      TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
    kb_id         TEXT NOT NULL REFERENCES knowledge_bases(id) ON DELETE CASCADE,
    mount_role    TEXT NOT NULL CHECK (mount_role IN ('primary', 'attached_readonly')),
    created_at    TEXT NOT NULL,
    PRIMARY KEY (agent_id, kb_id)
);

CREATE TABLE IF NOT EXISTS kb_links (
    id            TEXT PRIMARY KEY,
    from_kb_id    TEXT NOT NULL REFERENCES knowledge_bases(id) ON DELETE CASCADE,
    to_kb_id      TEXT NOT NULL REFERENCES knowledge_bases(id) ON DELETE CASCADE,
    relation_type TEXT NOT NULL CHECK (relation_type IN ('cites', 'inherits')),
    authority     TEXT NOT NULL CHECK (authority IN ('suggested', 'human_confirmed', 'revoked')),
    weight        REAL NOT NULL DEFAULT 1.0,
    rationale     TEXT NOT NULL DEFAULT '',
    confirmed_at  TEXT,
    created_at    TEXT NOT NULL,
    updated_at    TEXT NOT NULL,
    UNIQUE(from_kb_id, to_kb_id, relation_type)
);
CREATE INDEX IF NOT EXISTS idx_kb_links_from ON kb_links(from_kb_id, authority);

CREATE TABLE IF NOT EXISTS kb_items (
    id                TEXT PRIMARY KEY,
    kb_id             TEXT NOT NULL REFERENCES knowledge_bases(id) ON DELETE CASCADE,
    stable_key        TEXT,
    item_type         TEXT NOT NULL CHECK (item_type IN ('fact', 'runbook', 'experience', 'decision')),
    status            TEXT NOT NULL CHECK (status IN ('proposal', 'confirmed', 'deprecated')),
    lang              TEXT NOT NULL DEFAULT 'zh-CN',
    translation_of_id TEXT REFERENCES kb_items(id) ON DELETE SET NULL,
    title             TEXT NOT NULL,
    body              TEXT NOT NULL,
    context_summary   TEXT NOT NULL DEFAULT '',
    aliases_json      TEXT NOT NULL DEFAULT '[]',
    evidence_json     TEXT NOT NULL DEFAULT '{}',
    revision          INTEGER NOT NULL DEFAULT 1,
    valid_from        TEXT NOT NULL,
    valid_to          TEXT,
    superseded_by_id  TEXT REFERENCES kb_items(id) ON DELETE SET NULL,
    reuse_count       INTEGER NOT NULL DEFAULT 0,
    helpful_count     INTEGER NOT NULL DEFAULT 0,
    needs_review      INTEGER NOT NULL DEFAULT 0,
    last_reused_at    TEXT,
    created_at        TEXT NOT NULL,
    updated_at        TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_kb_items_kb_status ON kb_items(kb_id, status);
CREATE INDEX IF NOT EXISTS idx_kb_items_stable_key ON kb_items(kb_id, stable_key);

CREATE TABLE IF NOT EXISTS kb_item_versions (
    id              TEXT PRIMARY KEY,
    item_id         TEXT NOT NULL REFERENCES kb_items(id) ON DELETE CASCADE,
    revision        INTEGER NOT NULL,
    status          TEXT NOT NULL,
    title           TEXT NOT NULL,
    body            TEXT NOT NULL,
    context_summary TEXT NOT NULL DEFAULT '',
    aliases_json    TEXT NOT NULL DEFAULT '[]',
    change_reason   TEXT NOT NULL DEFAULT '',
    changed_by      TEXT NOT NULL DEFAULT 'system',
    created_at      TEXT NOT NULL,
    UNIQUE(item_id, revision)
);

CREATE TABLE IF NOT EXISTS kb_edges (
    id           TEXT PRIMARY KEY,
    from_item_id TEXT NOT NULL REFERENCES kb_items(id) ON DELETE CASCADE,
    to_item_id   TEXT NOT NULL REFERENCES kb_items(id) ON DELETE CASCADE,
    edge_type    TEXT NOT NULL CHECK (edge_type IN ('depends_on', 'contradicts', 'extends', 'related_to')),
    authority    TEXT NOT NULL CHECK (authority IN ('suggested', 'human_confirmed', 'revoked')),
    weight       REAL NOT NULL DEFAULT 1.0,
    note         TEXT NOT NULL DEFAULT '',
    created_at   TEXT NOT NULL,
    UNIQUE(from_item_id, to_item_id, edge_type)
);

CREATE VIRTUAL TABLE IF NOT EXISTS kb_items_fts USING fts5(
    item_id UNINDEXED,
    kb_id UNINDEXED,
    title_tokens,
    alias_tokens,
    context_tokens,
    body_tokens,
    tokenize='unicode61 remove_diacritics 2'
);

CREATE TABLE IF NOT EXISTS kb_embeddings (
    item_id      TEXT PRIMARY KEY REFERENCES kb_items(id) ON DELETE CASCADE,
    model_id     TEXT NOT NULL,
    dims         INTEGER NOT NULL,
    vector_blob  BLOB NOT NULL,
    updated_at   TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS rules_and_prefs (
    id                 TEXT PRIMARY KEY,
    scope_kind         TEXT NOT NULL CHECK (scope_kind IN ('personal_global', 'agent')),
    scope_id           TEXT NOT NULL DEFAULT '',
    constraint_class   TEXT NOT NULL CHECK (constraint_class IN ('hard_rule', 'preference')),
    aspect             TEXT NOT NULL CHECK (aspect IN ('hard_rule', 'taste', 'personality', 'judgment')),
    pref_key           TEXT NOT NULL,
    authority          TEXT NOT NULL CHECK (authority IN ('human_explicit', 'human_confirmed', 'ai_proposal')),
    status             TEXT NOT NULL CHECK (status IN ('active', 'pending', 'disabled')),
    content            TEXT NOT NULL,
    rationale          TEXT NOT NULL DEFAULT '',
    applicability_json TEXT NOT NULL DEFAULT '{}',
    revision           INTEGER NOT NULL DEFAULT 1,
    created_at         TEXT NOT NULL,
    updated_at         TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_rules_scope ON rules_and_prefs(scope_kind, scope_id, status);

CREATE TABLE IF NOT EXISTS workstreams (
    id                 TEXT PRIMARY KEY,
    agent_id           TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
    title              TEXT NOT NULL,
    status             TEXT NOT NULL CHECK (status IN ('active', 'paused', 'done')),
    head_checkpoint_id TEXT,
    worktree_path      TEXT NOT NULL DEFAULT '',
    branch_name        TEXT NOT NULL DEFAULT '',
    created_at         TEXT NOT NULL,
    updated_at         TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_workstreams_agent ON workstreams(agent_id, status);

CREATE TABLE IF NOT EXISTS workstream_checkpoints (
    id                TEXT PRIMARY KEY,
    workstream_id     TEXT NOT NULL REFERENCES workstreams(id) ON DELETE CASCADE,
    seq               INTEGER NOT NULL,
    goal              TEXT NOT NULL,
    current_state     TEXT NOT NULL,
    decisions_json    TEXT NOT NULL DEFAULT '[]',
    next_steps_json   TEXT NOT NULL DEFAULT '[]',
    reused_refs_json  TEXT NOT NULL DEFAULT '[]',
    source_client     TEXT NOT NULL DEFAULT '',
    source_session_id TEXT NOT NULL DEFAULT '',
    created_at        TEXT NOT NULL,
    UNIQUE(workstream_id, seq)
);

CREATE TABLE IF NOT EXISTS workflows (
    id           TEXT PRIMARY KEY,
    agent_id     TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
    title        TEXT NOT NULL,
    summary      TEXT NOT NULL DEFAULT '',
    steps_json   TEXT NOT NULL DEFAULT '[]',
    status       TEXT NOT NULL CHECK (status IN ('proposed', 'active', 'disabled')),
    run_count    INTEGER NOT NULL DEFAULT 0,
    pass_count   INTEGER NOT NULL DEFAULT 0,
    revision     INTEGER NOT NULL DEFAULT 1,
    created_at   TEXT NOT NULL,
    updated_at   TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_workflows_agent ON workflows(agent_id, status);

CREATE TABLE IF NOT EXISTS sessions (
    client_id     TEXT NOT NULL,
    session_id    TEXT NOT NULL,
    agent_id      TEXT REFERENCES agents(id) ON DELETE SET NULL,
    active_ws_id  TEXT REFERENCES workstreams(id) ON DELETE SET NULL,
    cwd           TEXT NOT NULL DEFAULT '',
    context_epoch INTEGER NOT NULL DEFAULT 0,
    control_mode  TEXT NOT NULL DEFAULT 'normal' CHECK (control_mode IN ('normal', 'capture_paused', 'disabled')),
    last_summary  TEXT NOT NULL DEFAULT '',
    created_at    TEXT NOT NULL,
    updated_at    TEXT NOT NULL,
    PRIMARY KEY (client_id, session_id)
);

CREATE TABLE IF NOT EXISTS delivery_ledger (
    id              TEXT PRIMARY KEY,
    client_id       TEXT NOT NULL,
    session_id      TEXT NOT NULL,
    context_epoch   INTEGER NOT NULL,
    turn_seq        INTEGER NOT NULL,
    trigger_kind    TEXT NOT NULL,
    target_kind     TEXT NOT NULL,
    target_id       TEXT NOT NULL,
    target_revision INTEGER NOT NULL,
    delivery_mode   TEXT NOT NULL CHECK (delivery_mode IN ('full', 'title_only', 'delta_removed', 'skipped_dedup', 'truncated_budget')),
    tokens_est      INTEGER NOT NULL DEFAULT 0,
    reason          TEXT NOT NULL DEFAULT '',
    created_at      TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_delivery_session ON delivery_ledger(client_id, session_id, context_epoch, turn_seq);

CREATE TABLE IF NOT EXISTS compounding_events (
    id              TEXT PRIMARY KEY,
    agent_id        TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
    workstream_id   TEXT REFERENCES workstreams(id) ON DELETE SET NULL,
    target_kind     TEXT NOT NULL,
    target_id       TEXT NOT NULL,
    target_revision INTEGER NOT NULL,
    client_id       TEXT NOT NULL DEFAULT '',
    note            TEXT NOT NULL DEFAULT '',
    human_feedback  TEXT CHECK (human_feedback IS NULL OR human_feedback IN ('helpful', 'stale', 'wrong')),
    created_at      TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_compounding_created ON compounding_events(created_at DESC);

CREATE TABLE IF NOT EXISTS roundtable_exchanges (
    id              TEXT PRIMARY KEY,
    agent_id        TEXT REFERENCES agents(id) ON DELETE SET NULL,
    from_client     TEXT NOT NULL,
    from_session_id TEXT NOT NULL,
    to_client       TEXT NOT NULL,
    to_session_id   TEXT NOT NULL,
    question        TEXT NOT NULL,
    answer          TEXT,
    wake_status     TEXT NOT NULL CHECK (wake_status IN ('woken_replied', 'queued_inbox', 'failed')),
    created_at      TEXT NOT NULL,
    answered_at     TEXT
);
CREATE INDEX IF NOT EXISTS idx_roundtable_inbox ON roundtable_exchanges(to_client, to_session_id, wake_status);

CREATE TABLE IF NOT EXISTS settings (
    key        TEXT PRIMARY KEY,
    value      TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
"#;

/// v2: lightweight run log. One row per step FULI took for a client turn (Hook or MCP).
/// Stores summaries only (counts, IDs, short titles), never knowledge bodies or prompts.
const DDL_V2_RUN_STEPS: &str = r#"
CREATE TABLE IF NOT EXISTS run_steps (
    id           TEXT PRIMARY KEY,
    client_id    TEXT NOT NULL,
    session_id   TEXT NOT NULL,
    turn_seq     INTEGER NOT NULL DEFAULT 0,
    trace_id     TEXT NOT NULL,
    step_seq     INTEGER NOT NULL,
    source       TEXT NOT NULL,
    tag          TEXT NOT NULL,
    title        TEXT NOT NULL,
    detail       TEXT NOT NULL DEFAULT '',
    agent_id     TEXT,
    duration_us  INTEGER NOT NULL DEFAULT 0,
    tokens_est   INTEGER NOT NULL DEFAULT 0,
    created_at   TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_run_steps_session ON run_steps(client_id, session_id, created_at);
CREATE INDEX IF NOT EXISTS idx_run_steps_trace ON run_steps(trace_id, step_seq);
"#;

/// v3: the MCP tool / Hook event behind a step, so the run log can filter by it.
const DDL_V3_RUN_STEP_TOOL: &str = r#"
ALTER TABLE run_steps ADD COLUMN tool TEXT NOT NULL DEFAULT '';
CREATE INDEX IF NOT EXISTS idx_run_steps_created ON run_steps(created_at);
"#;

/// v4: the user's own order of the FULI Bot list (drag to reorder). 0 = never placed.
const DDL_V4_AGENT_SORT_ORDER: &str = r#"
ALTER TABLE agents ADD COLUMN sort_order INTEGER NOT NULL DEFAULT 0;
"#;

/// v5: recall statistics (see `recall_stats.rs` for what each number means).
/// One row per agent `search_knowledge` call, the items it returned, and later outcome
/// signals attributed back to that call. Pruned to 90 days.
const DDL_V5_RECALL_STATS: &str = r#"
CREATE TABLE IF NOT EXISTS recall_requests (
    id              TEXT PRIMARY KEY,
    client_id       TEXT NOT NULL,
    session_id      TEXT NOT NULL,
    agent_id        TEXT,
    query_terms     TEXT NOT NULL DEFAULT '',
    hit_count       INTEGER NOT NULL,
    top_score       REAL,
    latency_us      INTEGER NOT NULL DEFAULT 0,
    used_embeddings INTEGER NOT NULL DEFAULT 0,
    embed_model     TEXT NOT NULL DEFAULT '',
    created_at      TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_recall_requests_created ON recall_requests(created_at);
CREATE INDEX IF NOT EXISTS idx_recall_requests_agent ON recall_requests(agent_id, created_at);

CREATE TABLE IF NOT EXISTS recall_hits (
    request_id TEXT NOT NULL REFERENCES recall_requests(id) ON DELETE CASCADE,
    rank       INTEGER NOT NULL,
    item_id    TEXT NOT NULL,
    item_rev   INTEGER NOT NULL,
    PRIMARY KEY (request_id, rank)
);
CREATE INDEX IF NOT EXISTS idx_recall_hits_item ON recall_hits(item_id);

CREATE TABLE IF NOT EXISTS recall_outcomes (
    request_id TEXT NOT NULL REFERENCES recall_requests(id) ON DELETE CASCADE,
    item_id    TEXT NOT NULL,
    kind       TEXT NOT NULL CHECK (kind IN ('reused', 'helpful', 'stale', 'wrong')),
    created_at TEXT NOT NULL,
    PRIMARY KEY (request_id, item_id, kind)
);
"#;

/// v6: third-party knowledge sources (read-only federation).
/// `kb_sources.config_json` never holds secrets; those live in the OS keychain under
/// `secret_ref`. `kb_source_docs` is the local copy of cached sources (folders, repos)
/// and is kept apart from `kb_items`, so external text never becomes curated knowledge
/// unless the human saves it.
const DDL_V6_KB_SOURCES: &str = r#"
CREATE TABLE IF NOT EXISTS kb_sources (
    kb_id        TEXT PRIMARY KEY REFERENCES knowledge_bases(id) ON DELETE CASCADE,
    kind         TEXT NOT NULL CHECK (kind IN ('local_markdown', 'git_repo', 'feishu', 'notion')),
    config_json  TEXT NOT NULL DEFAULT '{}',
    secret_ref   TEXT NOT NULL DEFAULT '',
    mode         TEXT NOT NULL CHECK (mode IN ('federated', 'cached')),
    cursor       TEXT NOT NULL DEFAULT '',
    status       TEXT NOT NULL DEFAULT 'ok' CHECK (status IN ('ok', 'indexing', 'needs_reauth', 'error')),
    status_note  TEXT NOT NULL DEFAULT '',
    last_ok_at   TEXT,
    created_at   TEXT NOT NULL,
    updated_at   TEXT NOT NULL
);


CREATE TABLE IF NOT EXISTS kb_source_docs (
    id           TEXT PRIMARY KEY,
    kb_id        TEXT NOT NULL REFERENCES knowledge_bases(id) ON DELETE CASCADE,
    uri          TEXT NOT NULL,
    rel_path     TEXT NOT NULL DEFAULT '',
    title        TEXT NOT NULL,
    body         TEXT NOT NULL,
    content_hash TEXT NOT NULL DEFAULT '',
    links_json   TEXT NOT NULL DEFAULT '[]',
    author       TEXT NOT NULL DEFAULT '',
    updated_at   TEXT NOT NULL DEFAULT '',
    indexed_at   TEXT NOT NULL,
    UNIQUE(kb_id, uri)
);

CREATE VIRTUAL TABLE IF NOT EXISTS kb_source_docs_fts USING fts5(
    doc_id UNINDEXED,
    kb_id UNINDEXED,
    title_tokens,
    body_tokens,
    tokenize='unicode61 remove_diacritics 2'
);
"#;

/// v7: one spelling per client, so
/// questions sent to `claude` reach the `claude-code` hook (they used to wait forever).
const ROUNDTABLE_CLIENT_SPELLING: &str = r#"
UPDATE roundtable_exchanges SET to_client = 'claude-code' WHERE lower(to_client) IN ('claude', 'claude_code');
UPDATE roundtable_exchanges SET from_client = 'claude-code' WHERE lower(from_client) IN ('claude', 'claude_code');
UPDATE roundtable_exchanges SET to_client = 'opencode' WHERE lower(to_client) IN ('open-code', 'open_code');
UPDATE roundtable_exchanges SET from_client = 'opencode' WHERE lower(from_client) IN ('open-code', 'open_code');
"#;

/// v8: the full content behind a run-log step (prompt, injected text, tool arguments and
/// results, the reply). Kept apart from `run_steps` so lists stay light; read on expand.
const DDL_V8_RUN_STEP_BODIES: &str = r#"
CREATE TABLE IF NOT EXISTS run_step_bodies (
    step_id TEXT PRIMARY KEY,
    body    TEXT NOT NULL
);
"#;

/// v9: what each session did per turn (shared with the Bot's other sessions), and the
/// model a session runs with.
const DDL_V9_SESSION_TURNS: &str = r#"
CREATE TABLE IF NOT EXISTS session_turns (
    id          TEXT PRIMARY KEY,
    agent_id    TEXT REFERENCES agents(id) ON DELETE SET NULL,
    client_id   TEXT NOT NULL,
    session_id  TEXT NOT NULL,
    model       TEXT NOT NULL DEFAULT '',
    cwd         TEXT NOT NULL DEFAULT '',
    prompt      TEXT NOT NULL DEFAULT '',
    reply       TEXT NOT NULL DEFAULT '',
    files_json  TEXT NOT NULL DEFAULT '[]',
    started_at  TEXT NOT NULL,
    ended_at    TEXT NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS idx_session_turns_agent ON session_turns(agent_id, started_at);
CREATE INDEX IF NOT EXISTS idx_session_turns_session ON session_turns(client_id, session_id, started_at);
"#;

fn add_column_if_missing(
    conn: &Connection,
    table: &str,
    column: &str,
    decl: &str,
) -> StoreResult<()> {
    let exists: bool = conn
        .prepare(&format!(
            "SELECT 1 FROM pragma_table_info('{table}') WHERE name = '{column}'"
        ))?
        .exists([])?;
    if !exists {
        conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {decl};"))?;
    }
    Ok(())
}

pub fn initialize_database(conn: &Connection) -> StoreResult<()> {
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.pragma_update(None, "busy_timeout", 5000)?;

    let current_version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if current_version < 1 {
        conn.execute_batch(DDL_V1)?;
    }
    if current_version < 2 {
        conn.execute_batch(DDL_V2_RUN_STEPS)?;
    }
    if current_version < 3 {
        conn.execute_batch(DDL_V3_RUN_STEP_TOOL)?;
    }
    if current_version < 4 {
        conn.execute_batch(DDL_V4_AGENT_SORT_ORDER)?;
    }
    // Steps 5-7 were numbered differently on two branches (recall stats / source tables vs.
    // the roundtable fail_reason column), so a database at 5 or 6 may hold either set.
    // Everything from here is checked by existence and safe to run again.
    if current_version < 7 {
        // A P0-branch database stopped at 4 with fail_reason in place of sort_order.
        add_column_if_missing(conn, "agents", "sort_order", "INTEGER NOT NULL DEFAULT 0")?;
        conn.execute_batch(DDL_V5_RECALL_STATS)?;
        conn.execute_batch(DDL_V6_KB_SOURCES)?;
        add_column_if_missing(
            conn,
            "agent_kb_mounts",
            "scope_json",
            "TEXT NOT NULL DEFAULT '{}'",
        )?;
        add_column_if_missing(
            conn,
            "roundtable_exchanges",
            "fail_reason",
            "TEXT NOT NULL DEFAULT ''",
        )?;
        conn.execute_batch(ROUNDTABLE_CLIENT_SPELLING)?;
    }
    if current_version < 8 {
        conn.execute_batch(DDL_V8_RUN_STEP_BODIES)?;
    }
    if current_version < 9 {
        conn.execute_batch(DDL_V9_SESSION_TURNS)?;
        add_column_if_missing(conn, "sessions", "model", "TEXT NOT NULL DEFAULT ''")?;
    }
    if current_version < 10 {
        // A FULI Bot can sit under another one, and be long-lived or temporary.
        add_column_if_missing(
            conn,
            "agents",
            "parent_id",
            "TEXT REFERENCES agents(id) ON DELETE SET NULL",
        )?;
        add_column_if_missing(conn, "agents", "lifespan", "TEXT NOT NULL DEFAULT 'long'")?;
        conn.execute_batch("CREATE INDEX IF NOT EXISTS idx_agents_parent ON agents(parent_id);")?;
    }
    if current_version < SCHEMA_VERSION {
        conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v7_migration_adds_fail_reason_and_unsticks_claude_alias_messages() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(DDL_V1).unwrap();
        conn.execute_batch(DDL_V2_RUN_STEPS).unwrap();
        conn.execute_batch(DDL_V3_RUN_STEP_TOOL).unwrap();
        conn.execute_batch(DDL_V4_AGENT_SORT_ORDER).unwrap();
        conn.pragma_update(None, "user_version", 4).unwrap();
        conn.execute(
            "INSERT INTO roundtable_exchanges (id, from_client, from_session_id, to_client,
                to_session_id, question, wake_status, created_at)
             VALUES ('x1', 'claude', 's1', 'Claude', 's2', 'q', 'queued_inbox', '2026-11-28T00:00:00Z')",
            [],
        )
        .unwrap();

        initialize_database(&conn).unwrap();

        let (to, from, reason): (String, String, String) = conn
            .query_row(
                "SELECT to_client, from_client, fail_reason FROM roundtable_exchanges WHERE id = 'x1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(
            (to.as_str(), from.as_str(), reason.as_str()),
            ("claude-code", "claude-code", "")
        );
        let v: i32 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(v, SCHEMA_VERSION);

        // Running again on an up-to-date database is a no-op.
        initialize_database(&conn).unwrap();
    }

    /// A database written by either branch's numbering (5 = fail_reason only, 6 = recall
    /// stats + sources only) opens and ends up with everything.
    #[test]
    fn databases_from_either_numbering_reach_v7_with_all_tables() {
        for (version, extra) in [
            (
                4,
                "ALTER TABLE roundtable_exchanges ADD COLUMN fail_reason TEXT NOT NULL DEFAULT '';",
            ),
            (
                5,
                "ALTER TABLE roundtable_exchanges ADD COLUMN fail_reason TEXT NOT NULL DEFAULT '';",
            ),
            (6, ""),
        ] {
            let conn = Connection::open_in_memory().unwrap();
            for ddl in [DDL_V1, DDL_V2_RUN_STEPS, DDL_V3_RUN_STEP_TOOL] {
                conn.execute_batch(ddl).unwrap();
            }
            // The P0 branch's step 4 was fail_reason, not sort_order.
            if version != 4 {
                conn.execute_batch(DDL_V4_AGENT_SORT_ORDER).unwrap();
            }
            if version == 6 {
                conn.execute_batch(DDL_V5_RECALL_STATS).unwrap();
                conn.execute_batch(DDL_V6_KB_SOURCES).unwrap();
                conn.execute_batch(
                    "ALTER TABLE agent_kb_mounts ADD COLUMN scope_json TEXT NOT NULL DEFAULT '{}';",
                )
                .unwrap();
            }
            conn.execute_batch(extra).unwrap();
            conn.pragma_update(None, "user_version", version).unwrap();

            initialize_database(&conn).unwrap();
            initialize_database(&conn).unwrap();

            for (table, column) in [
                ("roundtable_exchanges", "fail_reason"),
                ("agent_kb_mounts", "scope_json"),
                ("recall_requests", "id"),
                ("kb_sources", "kb_id"),
                ("run_step_bodies", "body"),
                ("agents", "sort_order"),
                ("session_turns", "model"),
                ("sessions", "model"),
            ] {
                let ok: bool = conn
                    .prepare(&format!(
                        "SELECT 1 FROM pragma_table_info('{table}') WHERE name = '{column}'"
                    ))
                    .unwrap()
                    .exists([])
                    .unwrap();
                assert!(ok, "from v{version}: {table}.{column} missing");
            }
        }
    }
}
