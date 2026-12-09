//! The tables. One SQLite file, opened by one writer (the daemon).
//!
//! This is a new file (`fuli-next.db`), separate from the pre-split `fuli.db`; nothing
//! here reads, changes or deletes the old one.

use rusqlite::Connection;

use crate::error::StoreResult;

pub const SCHEMA_VERSION: i32 = 3;

/// Who and where: projects, their places, bots, and which bot works on which project.
const DDL_WHO_AND_WHERE: &str = r#"
CREATE TABLE IF NOT EXISTS projects (
    id          TEXT PRIMARY KEY,
    name        TEXT NOT NULL,
    name_key    TEXT NOT NULL UNIQUE,
    description TEXT NOT NULL DEFAULT '',
    archived    INTEGER NOT NULL DEFAULT 0,
    sort_order  INTEGER NOT NULL DEFAULT 0,
    created_at  TEXT NOT NULL,
    updated_at  TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS project_dirs (
    id            TEXT PRIMARY KEY,
    project_id    TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    kind          TEXT NOT NULL CHECK (kind IN ('dir_path', 'git_remote')),
    canonical_key TEXT NOT NULL,
    label         TEXT NOT NULL DEFAULT '',
    created_at    TEXT NOT NULL,
    UNIQUE(project_id, kind, canonical_key)
);
CREATE INDEX IF NOT EXISTS idx_project_dirs_lookup ON project_dirs(kind, canonical_key);

CREATE TABLE IF NOT EXISTS bots (
    id               TEXT PRIMARY KEY,
    name             TEXT NOT NULL,
    name_key         TEXT NOT NULL UNIQUE,
    duty             TEXT NOT NULL DEFAULT '',
    persona_note     TEXT NOT NULL DEFAULT '',
    reply_lang       TEXT NOT NULL DEFAULT 'zh-CN',
    home_client      TEXT,
    permissions_json TEXT NOT NULL DEFAULT '{}',
    archived         INTEGER NOT NULL DEFAULT 0,
    sort_order       INTEGER NOT NULL DEFAULT 0,
    created_at       TEXT NOT NULL,
    updated_at       TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS bot_projects (
    bot_id     TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    role       TEXT NOT NULL DEFAULT 'member' CHECK (role IN ('lead', 'member')),
    created_at TEXT NOT NULL,
    PRIMARY KEY (bot_id, project_id)
);
CREATE INDEX IF NOT EXISTS idx_bot_projects_project ON bot_projects(project_id, role);

CREATE TABLE IF NOT EXISTS bot_memory (
    id         TEXT PRIMARY KEY,
    bot_id     TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
    title      TEXT NOT NULL,
    body       TEXT NOT NULL,
    pinned     INTEGER NOT NULL DEFAULT 0,
    revision   INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_bot_memory_bot ON bot_memory(bot_id, pinned);
"#;

/// Raw words: sessions and their turns, stored as sent.
const DDL_RAW_WORDS: &str = r#"
CREATE TABLE IF NOT EXISTS sessions (
    client_id    TEXT NOT NULL,
    session_id   TEXT NOT NULL,
    project_id   TEXT REFERENCES projects(id) ON DELETE SET NULL,
    bot_id       TEXT REFERENCES bots(id) ON DELETE SET NULL,
    work_item_id TEXT,
    cwd          TEXT NOT NULL DEFAULT '',
    model        TEXT NOT NULL DEFAULT '',
    control      TEXT NOT NULL DEFAULT 'normal' CHECK (control IN ('normal', 'capture_paused', 'disabled')),
    created_at   TEXT NOT NULL,
    updated_at   TEXT NOT NULL,
    PRIMARY KEY (client_id, session_id)
);
CREATE INDEX IF NOT EXISTS idx_sessions_bot ON sessions(bot_id, updated_at);
CREATE INDEX IF NOT EXISTS idx_sessions_project ON sessions(project_id, updated_at);
"#;

/// The turns. Kept apart from the sessions because a step below builds this table again.
const DDL_EPISODES: &str = r#"
CREATE TABLE IF NOT EXISTS episodes (
    id         TEXT PRIMARY KEY,
    client_id  TEXT NOT NULL,
    session_id TEXT NOT NULL,
    project_id TEXT REFERENCES projects(id) ON DELETE SET NULL,
    bot_id     TEXT REFERENCES bots(id) ON DELETE SET NULL,
    seq        INTEGER NOT NULL,
    model      TEXT NOT NULL DEFAULT '',
    cwd        TEXT NOT NULL DEFAULT '',
    prompt     TEXT NOT NULL DEFAULT '',
    reply      TEXT NOT NULL DEFAULT '',
    files_json TEXT NOT NULL DEFAULT '[]',
    origin     TEXT NOT NULL DEFAULT 'user' CHECK (origin IN ('user', 'fuli_internal', 'bot')),
    started_at TEXT NOT NULL,
    ended_at   TEXT NOT NULL DEFAULT '',
    -- The tidying run that read this turn; empty = not read yet.
    tidy_run_id TEXT NOT NULL DEFAULT '',
    -- What the client put into the turn while it ran; never the person's words.
    added      TEXT NOT NULL DEFAULT '',
    UNIQUE(client_id, session_id, seq)
);
"#;

const DDL_EPISODE_INDEXES: &str = r#"
CREATE INDEX IF NOT EXISTS idx_episodes_project ON episodes(project_id, started_at);
CREATE INDEX IF NOT EXISTS idx_episodes_bot ON episodes(bot_id, started_at);
CREATE INDEX IF NOT EXISTS idx_episodes_started ON episodes(started_at);
CREATE INDEX IF NOT EXISTS idx_episodes_untidied ON episodes(project_id, started_at)
    WHERE tidy_run_id = '' AND origin = 'user' AND ended_at != '';
"#;

/// Settled memory: knowledge, habits, where each came from, and how they relate.
const DDL_MEMORY: &str = r#"
CREATE TABLE IF NOT EXISTS knowledge (
    id               TEXT PRIMARY KEY,
    project_id       TEXT REFERENCES projects(id) ON DELETE CASCADE,
    kind             TEXT NOT NULL CHECK (kind IN ('fact', 'runbook', 'experience', 'decision')),
    status           TEXT NOT NULL CHECK (status IN ('pending', 'active', 'retired')),
    title            TEXT NOT NULL,
    body             TEXT NOT NULL,
    aliases_json     TEXT NOT NULL DEFAULT '[]',
    lang             TEXT NOT NULL DEFAULT 'zh-CN',
    revision         INTEGER NOT NULL DEFAULT 1,
    valid_from       TEXT NOT NULL,
    valid_to         TEXT,
    recorded_at      TEXT NOT NULL,
    retired_at       TEXT,
    superseded_by    TEXT REFERENCES knowledge(id) ON DELETE SET NULL,
    needs_review     INTEGER NOT NULL DEFAULT 0,
    recall_count     INTEGER NOT NULL DEFAULT 0,
    last_recalled_at TEXT,
    created_by       TEXT NOT NULL DEFAULT 'human',
    created_at       TEXT NOT NULL,
    updated_at       TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_knowledge_project_status ON knowledge(project_id, status);

CREATE TABLE IF NOT EXISTS knowledge_versions (
    id            TEXT PRIMARY KEY,
    knowledge_id  TEXT NOT NULL REFERENCES knowledge(id) ON DELETE CASCADE,
    revision      INTEGER NOT NULL,
    status        TEXT NOT NULL,
    title         TEXT NOT NULL,
    body          TEXT NOT NULL,
    change_reason TEXT NOT NULL DEFAULT '',
    changed_by    TEXT NOT NULL DEFAULT 'human',
    created_at    TEXT NOT NULL,
    UNIQUE(knowledge_id, revision)
);

CREATE TABLE IF NOT EXISTS habits (
    id                 TEXT PRIMARY KEY,
    scope              TEXT NOT NULL CHECK (scope IN ('global', 'project', 'bot')),
    scope_id           TEXT NOT NULL DEFAULT '',
    class              TEXT NOT NULL CHECK (class IN ('hard_rule', 'preference')),
    aspect             TEXT NOT NULL CHECK (aspect IN ('hard_rule', 'taste', 'personality', 'judgment')),
    key                TEXT NOT NULL,
    content            TEXT NOT NULL,
    rationale          TEXT NOT NULL DEFAULT '',
    applicability_json TEXT NOT NULL DEFAULT '{}',
    authority          TEXT NOT NULL CHECK (authority IN ('human_explicit', 'human_confirmed', 'ai_proposal')),
    status             TEXT NOT NULL CHECK (status IN ('active', 'pending', 'disabled')),
    revision           INTEGER NOT NULL DEFAULT 1,
    created_at         TEXT NOT NULL,
    updated_at         TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_habits_scope ON habits(scope, scope_id, status);
CREATE INDEX IF NOT EXISTS idx_habits_key ON habits(key);

CREATE TABLE IF NOT EXISTS evidence (
    id          TEXT PRIMARY KEY,
    target_kind TEXT NOT NULL,
    target_id   TEXT NOT NULL,
    episode_id  TEXT NOT NULL REFERENCES episodes(id) ON DELETE CASCADE,
    quote       TEXT NOT NULL,
    created_at  TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_evidence_target ON evidence(target_kind, target_id);
CREATE INDEX IF NOT EXISTS idx_evidence_episode ON evidence(episode_id);

CREATE TABLE IF NOT EXISTS memory_edges (
    id         TEXT PRIMARY KEY,
    src_kind   TEXT NOT NULL,
    src_id     TEXT NOT NULL,
    dst_kind   TEXT NOT NULL,
    dst_id     TEXT NOT NULL,
    kind       TEXT NOT NULL CHECK (kind IN ('derived_from', 'supersedes', 'conflicts_with', 'linked_to')),
    note       TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    UNIQUE(src_kind, src_id, dst_kind, dst_id, kind)
);
CREATE INDEX IF NOT EXISTS idx_edges_src ON memory_edges(src_kind, src_id, kind);
CREATE INDEX IF NOT EXISTS idx_edges_dst ON memory_edges(dst_kind, dst_id, kind);

CREATE TABLE IF NOT EXISTS proposals (
    id           TEXT PRIMARY KEY,
    op           TEXT NOT NULL,
    project_id   TEXT REFERENCES projects(id) ON DELETE CASCADE,
    payload_json TEXT NOT NULL DEFAULT '{}',
    quotes_json  TEXT NOT NULL DEFAULT '[]',
    basis        TEXT NOT NULL DEFAULT 'inferred' CHECK (basis IN ('stated', 'repeated', 'inferred')),
    reason       TEXT NOT NULL DEFAULT '',
    source       TEXT NOT NULL DEFAULT 'tidy',
    tidy_run_id  TEXT,
    status       TEXT NOT NULL CHECK (status IN ('pending', 'applied', 'rejected', 'undone')),
    auto_applied INTEGER NOT NULL DEFAULT 0,
    applied_kind TEXT,
    applied_id   TEXT,
    decided_by   TEXT NOT NULL DEFAULT '',
    created_at   TEXT NOT NULL,
    decided_at   TEXT
);
CREATE INDEX IF NOT EXISTS idx_proposals_status ON proposals(status, created_at);

CREATE TABLE IF NOT EXISTS workflows (
    id           TEXT PRIMARY KEY,
    bot_id       TEXT REFERENCES bots(id) ON DELETE SET NULL,
    project_id   TEXT REFERENCES projects(id) ON DELETE SET NULL,
    title        TEXT NOT NULL,
    summary      TEXT NOT NULL DEFAULT '',
    steps_json   TEXT NOT NULL DEFAULT '[]',
    status       TEXT NOT NULL CHECK (status IN ('proposed', 'active', 'retired')),
    run_count    INTEGER NOT NULL DEFAULT 0,
    pass_count   INTEGER NOT NULL DEFAULT 0,
    last_used_at TEXT,
    revision     INTEGER NOT NULL DEFAULT 1,
    created_at   TEXT NOT NULL,
    updated_at   TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_workflows_owner ON workflows(bot_id, project_id, status);
"#;

/// One search index for everything a bot may look up. `kind` + `ref_id` point at the row;
/// the token columns are filled by the Rust tokenizer (CJK bigrams, split identifiers).
const DDL_SEARCH: &str = r#"
CREATE VIRTUAL TABLE IF NOT EXISTS memory_fts USING fts5(
    kind UNINDEXED,
    ref_id UNINDEXED,
    project_id UNINDEXED,
    bot_id UNINDEXED,
    title_tokens,
    alias_tokens,
    body_tokens,
    tokenize='unicode61 remove_diacritics 2'
);
"#;

/// Work: the board, handoff notes, and mail between bots.
const DDL_WORK: &str = r#"
CREATE TABLE IF NOT EXISTS work_items (
    id                 TEXT PRIMARY KEY,
    project_id         TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    bot_id             TEXT REFERENCES bots(id) ON DELETE SET NULL,
    title              TEXT NOT NULL,
    status             TEXT NOT NULL CHECK (status IN ('doing', 'waiting_you', 'paused', 'done')),
    state              TEXT NOT NULL DEFAULT '',
    next_steps_json    TEXT NOT NULL DEFAULT '[]',
    needs_decision     TEXT NOT NULL DEFAULT '',
    head_checkpoint_id TEXT,
    worktree_path      TEXT NOT NULL DEFAULT '',
    branch_name        TEXT NOT NULL DEFAULT '',
    created_at         TEXT NOT NULL,
    updated_at         TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_work_items_project ON work_items(project_id, status, updated_at);
CREATE INDEX IF NOT EXISTS idx_work_items_bot ON work_items(bot_id, status);

CREATE TABLE IF NOT EXISTS checkpoints (
    id              TEXT PRIMARY KEY,
    work_item_id    TEXT NOT NULL REFERENCES work_items(id) ON DELETE CASCADE,
    seq             INTEGER NOT NULL,
    goal            TEXT NOT NULL DEFAULT '',
    state           TEXT NOT NULL DEFAULT '',
    decisions_json  TEXT NOT NULL DEFAULT '[]',
    next_steps_json TEXT NOT NULL DEFAULT '[]',
    client_id       TEXT NOT NULL DEFAULT '',
    session_id      TEXT NOT NULL DEFAULT '',
    bot_id          TEXT,
    created_at      TEXT NOT NULL,
    UNIQUE(work_item_id, seq)
);

CREATE TABLE IF NOT EXISTS messages (
    id           TEXT PRIMARY KEY,
    project_id   TEXT REFERENCES projects(id) ON DELETE SET NULL,
    kind         TEXT NOT NULL DEFAULT 'ask' CHECK (kind IN ('ask', 'notice')),
    from_bot     TEXT REFERENCES bots(id) ON DELETE SET NULL,
    from_client  TEXT NOT NULL DEFAULT '',
    from_session TEXT NOT NULL DEFAULT '',
    to_bot       TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
    body         TEXT NOT NULL,
    reply        TEXT,
    status       TEXT NOT NULL CHECK (status IN ('queued', 'delivered', 'answered', 'failed')),
    fail_reason  TEXT NOT NULL DEFAULT '',
    created_at   TEXT NOT NULL,
    delivered_at TEXT,
    answered_at  TEXT
);
CREATE INDEX IF NOT EXISTS idx_messages_inbox ON messages(to_bot, status, created_at);
CREATE INDEX IF NOT EXISTS idx_messages_from ON messages(from_bot, created_at);
"#;

/// Bookkeeping: the call log, tidying runs, and settings.
const DDL_BOOKKEEPING: &str = r#"
CREATE TABLE IF NOT EXISTS calls (
    id          TEXT PRIMARY KEY,
    parent_id   TEXT,
    trace_id    TEXT NOT NULL,
    source      TEXT NOT NULL,
    tool        TEXT NOT NULL DEFAULT '',
    title       TEXT NOT NULL,
    detail      TEXT NOT NULL DEFAULT '',
    client_id   TEXT NOT NULL DEFAULT '',
    session_id  TEXT NOT NULL DEFAULT '',
    project_id  TEXT,
    bot_id      TEXT,
    ok          INTEGER NOT NULL DEFAULT 1,
    duration_us INTEGER NOT NULL DEFAULT 0,
    tokens_est  INTEGER NOT NULL DEFAULT 0,
    created_at  TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_calls_created ON calls(created_at);
CREATE INDEX IF NOT EXISTS idx_calls_trace ON calls(trace_id, created_at);
CREATE INDEX IF NOT EXISTS idx_calls_parent ON calls(parent_id);
CREATE INDEX IF NOT EXISTS idx_calls_session ON calls(client_id, session_id, created_at);
CREATE INDEX IF NOT EXISTS idx_calls_project ON calls(project_id, created_at);

-- The full content behind a call, kept apart so lists stay light.
CREATE TABLE IF NOT EXISTS call_bodies (
    call_id TEXT PRIMARY KEY REFERENCES calls(id) ON DELETE CASCADE,
    body    TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS tidy_runs (
    id                 TEXT PRIMARY KEY,
    source_kind        TEXT NOT NULL CHECK (source_kind IN ('api_key', 'client', 'none')),
    source_name        TEXT NOT NULL DEFAULT '',
    model              TEXT NOT NULL DEFAULT '',
    episodes_seen      INTEGER NOT NULL DEFAULT 0,
    proposals_made     INTEGER NOT NULL DEFAULT 0,
    auto_applied       INTEGER NOT NULL DEFAULT 0,
    rejected_by_checks INTEGER NOT NULL DEFAULT 0,
    tokens_in          INTEGER NOT NULL DEFAULT 0,
    tokens_out         INTEGER NOT NULL DEFAULT 0,
    status             TEXT NOT NULL CHECK (status IN ('running', 'done', 'skipped', 'failed')),
    note               TEXT NOT NULL DEFAULT '',
    started_at         TEXT NOT NULL,
    ended_at           TEXT NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS idx_tidy_runs_started ON tidy_runs(started_at);

CREATE TABLE IF NOT EXISTS settings (
    key        TEXT PRIMARY KEY,
    value      TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

-- Hook events already handled, so one replayed from the spool is not recorded twice.
CREATE TABLE IF NOT EXISTS seen_events (
    event_id TEXT PRIMARY KEY,
    seen_at  TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_seen_events_at ON seen_events(seen_at);
"#;

/// Outside knowledge the person connected (a folder, a repository, Feishu, Notion).
/// Read-only: nothing from here becomes knowledge unless the person saves it.
/// `config_json` never holds secrets; those live in the OS keychain under `secret_ref`.
const DDL_SOURCES: &str = r#"
CREATE TABLE IF NOT EXISTS sources (
    id          TEXT PRIMARY KEY,
    project_id  TEXT REFERENCES projects(id) ON DELETE CASCADE,
    name        TEXT NOT NULL,
    kind        TEXT NOT NULL CHECK (kind IN ('local_markdown', 'git_repo', 'feishu', 'notion')),
    config_json TEXT NOT NULL DEFAULT '{}',
    secret_ref  TEXT NOT NULL DEFAULT '',
    mode        TEXT NOT NULL CHECK (mode IN ('federated', 'cached')),
    cursor      TEXT NOT NULL DEFAULT '',
    status      TEXT NOT NULL DEFAULT 'ok' CHECK (status IN ('ok', 'indexing', 'needs_reauth', 'error')),
    status_note TEXT NOT NULL DEFAULT '',
    last_ok_at  TEXT,
    created_at  TEXT NOT NULL,
    updated_at  TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_sources_project ON sources(project_id);

CREATE TABLE IF NOT EXISTS source_docs (
    id           TEXT PRIMARY KEY,
    source_id    TEXT NOT NULL REFERENCES sources(id) ON DELETE CASCADE,
    uri          TEXT NOT NULL,
    rel_path     TEXT NOT NULL DEFAULT '',
    title        TEXT NOT NULL,
    body         TEXT NOT NULL,
    content_hash TEXT NOT NULL DEFAULT '',
    links_json   TEXT NOT NULL DEFAULT '[]',
    author       TEXT NOT NULL DEFAULT '',
    updated_at   TEXT NOT NULL DEFAULT '',
    indexed_at   TEXT NOT NULL,
    UNIQUE(source_id, uri)
);
"#;

/// Every table as this version has it. A new database is made from these alone.
const ALL: &[&str] = &[
    DDL_WHO_AND_WHERE,
    DDL_RAW_WORDS,
    DDL_EPISODES,
    DDL_EPISODE_INDEXES,
    DDL_MEMORY,
    DDL_SEARCH,
    DDL_WORK,
    DDL_BOOKKEEPING,
    DDL_SOURCES,
];

/// A change to a database an older FULI made. `to` is the version it brings it to.
struct Step {
    to: i32,
    run: fn(&Connection) -> StoreResult<()>,
}

/// Oldest first. A database at version N runs every step past N, each in a transaction
/// of its own that also writes the new version, so a step that fails leaves the database
/// as it was and the next start tries again. A new database runs none of them.
const STEPS: &[Step] = &[
    Step {
        to: 2,
        run: turns_may_come_from_a_bot,
    },
    Step {
        to: 3,
        run: turns_keep_what_the_client_added,
    },
];

pub fn initialize_database(conn: &Connection) -> StoreResult<()> {
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.pragma_update(None, "busy_timeout", 5000)?;

    let current: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if current < 1 {
        for ddl in ALL {
            conn.execute_batch(ddl)?;
        }
        conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        return Ok(());
    }
    for step in STEPS.iter().filter(|step| current < step.to) {
        (step.run)(conn)?;
    }
    Ok(())
}

/// Version 2: a turn may come from a bot FULI woke (`origin = 'bot'`). SQLite cannot
/// change a CHECK in place, so the table is made again under the new rule and every row
/// copied across, row ids included. Foreign keys are off meanwhile: with them on,
/// dropping the old table would take every piece of evidence pointing at a turn with it.
fn turns_may_come_from_a_bot(conn: &Connection) -> StoreResult<()> {
    let new_table = DDL_EPISODES.replace(
        "CREATE TABLE IF NOT EXISTS episodes (",
        "CREATE TABLE episodes_next (",
    );
    let cols = "rowid, id, client_id, session_id, project_id, bot_id, seq, model, cwd, prompt, \
                reply, files_json, origin, started_at, ended_at, tidy_run_id";
    rebuild_in_one_step(
        conn,
        2,
        &format!(
            "{new_table}
             INSERT INTO episodes_next ({cols}) SELECT {cols} FROM episodes;
             DROP TABLE episodes;
             ALTER TABLE episodes_next RENAME TO episodes;
             {DDL_EPISODE_INDEXES}"
        ),
    )
}

/// Version 3: a turn keeps what the client put into it while it ran (`added`). A database
/// that the step to version 2 has just rebuilt already has the column, because that step
/// makes the table as this version has it.
fn turns_keep_what_the_client_added(conn: &Connection) -> StoreResult<()> {
    let has_it: i64 = conn.query_row(
        "SELECT COUNT(*) FROM pragma_table_info('episodes') WHERE name = 'added'",
        [],
        |r| r.get(0),
    )?;
    let sql = match has_it {
        0 => "ALTER TABLE episodes ADD COLUMN added TEXT NOT NULL DEFAULT '';",
        _ => "",
    };
    rebuild_in_one_step(conn, 3, sql)
}

/// Runs `sql` and writes `version` in one transaction with foreign keys off, then turns
/// them back on whatever happened.
fn rebuild_in_one_step(conn: &Connection, version: i32, sql: &str) -> StoreResult<()> {
    conn.pragma_update(None, "foreign_keys", "OFF")?;
    let done = conn.execute_batch("BEGIN IMMEDIATE").and_then(|()| {
        conn.execute_batch(sql)
            .and_then(|()| conn.pragma_update(None, "user_version", version))
            .and_then(|()| conn.execute_batch("COMMIT"))
            .inspect_err(|_| {
                let _ = conn.execute_batch("ROLLBACK");
            })
    });
    let back_on = conn.pragma_update(None, "foreign_keys", "ON");
    done?;
    back_on?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use fuli_domain::{
        DirKind, EdgeKind, EpisodeOrigin, EvidenceBasis, HabitAspect, HabitAuthority, HabitClass,
        HabitScope, HabitStatus, KnowledgeKind, KnowledgeStatus, MessageKind, MessageStatus,
        ModelSourceKind, ProposalStatus, SessionControl, TidyStatus, WorkStatus, WorkflowStatus,
    };

    fn open() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        initialize_database(&conn).unwrap();
        conn
    }

    #[test]
    fn opening_twice_is_harmless_and_sets_the_version() {
        assert_eq!(
            STEPS.last().map(|step| step.to),
            Some(SCHEMA_VERSION),
            "the last step brings a database to this version"
        );
        let conn = open();
        initialize_database(&conn).unwrap();
        let v: i32 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(v, SCHEMA_VERSION);
    }

    /// Every spelling the domain types can produce is one the table accepts, so the Rust
    /// enums and the SQL `CHECK`s cannot drift apart unnoticed.
    #[test]
    fn every_domain_enum_spelling_passes_its_check_constraint() {
        let conn = open();
        let now = "2026-12-05T00:00:00Z";
        conn.execute_batch(&format!(
            "INSERT INTO projects (id, name, name_key, created_at, updated_at) VALUES ('p', 'P', 'p', '{now}', '{now}');
             INSERT INTO bots (id, name, name_key, created_at, updated_at) VALUES ('b', 'B', 'b', '{now}', '{now}');"
        ))
        .unwrap();

        for (i, v) in DirKind::ALL.iter().enumerate() {
            conn.execute(
                "INSERT INTO project_dirs (id, project_id, kind, canonical_key, created_at) VALUES (?1, 'p', ?2, ?1, ?3)",
                (format!("d{i}"), v.as_str(), now),
            )
            .unwrap();
        }
        for (i, v) in SessionControl::ALL.iter().enumerate() {
            conn.execute(
                "INSERT INTO sessions (client_id, session_id, control, created_at, updated_at) VALUES ('c', ?1, ?2, ?3, ?3)",
                (format!("s{i}"), v.as_str(), now),
            )
            .unwrap();
        }
        for (i, v) in EpisodeOrigin::ALL.iter().enumerate() {
            conn.execute(
                "INSERT INTO episodes (id, client_id, session_id, seq, origin, started_at) VALUES (?1, 'c', 's', ?2, ?3, ?4)",
                (format!("e{i}"), i as i64, v.as_str(), now),
            )
            .unwrap();
        }
        for (i, kind) in KnowledgeKind::ALL.iter().enumerate() {
            for (j, status) in KnowledgeStatus::ALL.iter().enumerate() {
                conn.execute(
                    "INSERT INTO knowledge (id, kind, status, title, body, valid_from, recorded_at, created_at, updated_at)
                     VALUES (?1, ?2, ?3, 't', 'b', ?4, ?4, ?4, ?4)",
                    (format!("k{i}-{j}"), kind.as_str(), status.as_str(), now),
                )
                .unwrap();
            }
        }
        let mut n = 0;
        for scope in HabitScope::ALL {
            for class in HabitClass::ALL {
                for aspect in HabitAspect::ALL {
                    for authority in HabitAuthority::ALL {
                        for status in HabitStatus::ALL {
                            n += 1;
                            conn.execute(
                                "INSERT INTO habits (id, scope, class, aspect, key, content, authority, status, created_at, updated_at)
                                 VALUES (?1, ?2, ?3, ?4, 'k', 'c', ?5, ?6, ?7, ?7)",
                                (
                                    format!("h{n}"),
                                    scope.as_str(),
                                    class.as_str(),
                                    aspect.as_str(),
                                    authority.as_str(),
                                    status.as_str(),
                                    now,
                                ),
                            )
                            .unwrap();
                        }
                    }
                }
            }
        }
        for (i, v) in EdgeKind::ALL.iter().enumerate() {
            conn.execute(
                "INSERT INTO memory_edges (id, src_kind, src_id, dst_kind, dst_id, kind, created_at)
                 VALUES (?1, 'knowledge', 'a', 'knowledge', 'b', ?2, ?3)",
                (format!("m{i}"), v.as_str(), now),
            )
            .unwrap();
        }
        let mut n = 0;
        for status in ProposalStatus::ALL {
            for basis in EvidenceBasis::ALL {
                n += 1;
                conn.execute(
                    "INSERT INTO proposals (id, op, basis, status, created_at) VALUES (?1, 'add_knowledge', ?2, ?3, ?4)",
                    (format!("pr{n}"), basis.as_str(), status.as_str(), now),
                )
                .unwrap();
            }
        }
        for (i, v) in WorkflowStatus::ALL.iter().enumerate() {
            conn.execute(
                "INSERT INTO workflows (id, title, status, created_at, updated_at) VALUES (?1, 't', ?2, ?3, ?3)",
                (format!("w{i}"), v.as_str(), now),
            )
            .unwrap();
        }
        for (i, v) in WorkStatus::ALL.iter().enumerate() {
            conn.execute(
                "INSERT INTO work_items (id, project_id, title, status, created_at, updated_at) VALUES (?1, 'p', 't', ?2, ?3, ?3)",
                (format!("wi{i}"), v.as_str(), now),
            )
            .unwrap();
        }
        let mut n = 0;
        for kind in MessageKind::ALL {
            for status in MessageStatus::ALL {
                n += 1;
                conn.execute(
                    "INSERT INTO messages (id, kind, to_bot, body, status, created_at) VALUES (?1, ?2, 'b', 'x', ?3, ?4)",
                    (format!("msg{n}"), kind.as_str(), status.as_str(), now),
                )
                .unwrap();
            }
        }
        let mut n = 0;
        for source in ModelSourceKind::ALL {
            for status in TidyStatus::ALL {
                n += 1;
                conn.execute(
                    "INSERT INTO tidy_runs (id, source_kind, status, started_at) VALUES (?1, ?2, ?3, ?4)",
                    (format!("t{n}"), source.as_str(), status.as_str(), now),
                )
                .unwrap();
            }
        }
    }

    /// The turns table exactly as version 1 made it.
    const V1_EPISODES: &str = r#"
CREATE TABLE IF NOT EXISTS episodes (
    id         TEXT PRIMARY KEY,
    client_id  TEXT NOT NULL,
    session_id TEXT NOT NULL,
    project_id TEXT REFERENCES projects(id) ON DELETE SET NULL,
    bot_id     TEXT REFERENCES bots(id) ON DELETE SET NULL,
    seq        INTEGER NOT NULL,
    model      TEXT NOT NULL DEFAULT '',
    cwd        TEXT NOT NULL DEFAULT '',
    prompt     TEXT NOT NULL DEFAULT '',
    reply      TEXT NOT NULL DEFAULT '',
    files_json TEXT NOT NULL DEFAULT '[]',
    origin     TEXT NOT NULL DEFAULT 'user' CHECK (origin IN ('user', 'fuli_internal')),
    started_at TEXT NOT NULL,
    ended_at   TEXT NOT NULL DEFAULT '',
    -- The tidying run that read this turn; empty = not read yet.
    tidy_run_id TEXT NOT NULL DEFAULT '',
    UNIQUE(client_id, session_id, seq)
);
"#;

    /// A database as version 1 left it on someone's computer, with a little of everything
    /// that touches the turns.
    fn version_one_database() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        for ddl in ALL {
            let ddl = match *ddl {
                DDL_EPISODES => V1_EPISODES,
                other => other,
            };
            conn.execute_batch(ddl).unwrap();
        }
        conn.pragma_update(None, "user_version", 1).unwrap();
        let now = "2026-12-05T00:00:00Z";
        conn.execute_batch(&format!(
            "INSERT INTO projects (id, name, name_key, created_at, updated_at) VALUES ('p', 'P', 'p', '{now}', '{now}');
             INSERT INTO bots (id, name, name_key, created_at, updated_at) VALUES ('b', 'B', 'b', '{now}', '{now}');
             INSERT INTO sessions (client_id, session_id, project_id, bot_id, created_at, updated_at)
                 VALUES ('codex', 's1', 'p', 'b', '{now}', '{now}');
             INSERT INTO episodes (id, client_id, session_id, project_id, bot_id, seq, model, cwd, prompt, reply,
                                   files_json, origin, started_at, ended_at, tidy_run_id)
                 VALUES ('e1', 'codex', 's1', 'p', 'b', 1, 'm', 't:/shop', 'always run the tests', 'ok',
                         '[\"a.md\"]', 'user', '{now}', '{now}', 'run-1');
             INSERT INTO episodes (id, client_id, session_id, seq, origin, started_at)
                 VALUES ('e2', 'codex', 's1', 2, 'fuli_internal', '{now}');
             INSERT INTO episodes (id, client_id, session_id, project_id, seq, prompt, started_at)
                 VALUES ('e3', 'codex', 's1', 'p', 3, 'still running', '{now}');
             INSERT INTO knowledge (id, project_id, kind, status, title, body, valid_from, recorded_at, created_at, updated_at)
                 VALUES ('k', 'p', 'fact', 'active', 'Tests', 'Run them', '{now}', '{now}', '{now}', '{now}');
             INSERT INTO evidence (id, target_kind, target_id, episode_id, quote, created_at)
                 VALUES ('ev', 'knowledge', 'k', 'e1', 'always run the tests', '{now}');
             INSERT INTO proposals (id, op, project_id, quotes_json, status, created_at)
                 VALUES ('pr', 'add_knowledge', 'p', '[{{\"episode_id\":\"e1\",\"text\":\"run\"}}]', 'pending', '{now}');
             INSERT INTO memory_fts (kind, ref_id, project_id, bot_id, title_tokens, alias_tokens, body_tokens)
                 VALUES ('episode', 'e1', 'p', '', 'always run', '', 'always run the tests ok');"
        ))
        .unwrap();
        conn
    }

    fn every_turn(conn: &Connection) -> Vec<Vec<String>> {
        let mut stmt = conn
            .prepare(
                "SELECT rowid, id, client_id, session_id, project_id, bot_id, seq, model, cwd, prompt,
                        reply, files_json, origin, started_at, ended_at, tidy_run_id
                 FROM episodes ORDER BY rowid",
            )
            .unwrap();
        stmt.query_map([], |row| {
            (0..16)
                .map(|i| {
                    row.get::<_, rusqlite::types::Value>(i)
                        .map(|v| format!("{v:?}"))
                })
                .collect()
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
    }

    #[test]
    fn a_version_one_database_keeps_every_row_and_learns_that_a_bot_can_start_a_turn() {
        let conn = version_one_database();
        let before = every_turn(&conn);
        assert!(
            conn.execute(
                "INSERT INTO episodes (id, client_id, session_id, seq, origin, started_at) VALUES ('x', 'c', 's', 9, 'bot', 'now')",
                [],
            )
            .is_err(),
            "version 1 does not know a bot's turn"
        );

        initialize_database(&conn).unwrap();
        let version: i32 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        assert_eq!(every_turn(&conn), before, "every turn kept as it was");
        let count = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(count("SELECT COUNT(*) FROM sessions"), 1);
        assert_eq!(count("SELECT COUNT(*) FROM knowledge"), 1);
        assert_eq!(
            count("SELECT COUNT(*) FROM evidence WHERE episode_id = 'e1'"),
            1
        );
        assert_eq!(count("SELECT COUNT(*) FROM proposals"), 1);
        assert_eq!(
            count("SELECT COUNT(*) FROM memory_fts WHERE ref_id = 'e1'"),
            1
        );
        assert_eq!(
            count(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND tbl_name = 'episodes' AND name LIKE 'idx_%'"
            ),
            4,
            "the indexes are back"
        );
        let foreign_keys: i32 = conn
            .pragma_query_value(None, "foreign_keys", |r| r.get(0))
            .unwrap();
        assert_eq!(foreign_keys, 1);

        conn.execute(
            "INSERT INTO episodes (id, client_id, session_id, seq, origin, started_at) VALUES ('e4', 'codex', 's1', 4, 'bot', '2026-12-06T00:00:00Z')",
            [],
        )
        .unwrap();
        // The evidence still points at the turn it quotes: erasing the turn takes it along.
        conn.execute("DELETE FROM episodes WHERE id = 'e1'", [])
            .unwrap();
        assert_eq!(count("SELECT COUNT(*) FROM evidence"), 0);

        // Opening again changes nothing more.
        initialize_database(&conn).unwrap();
        assert_eq!(count("SELECT COUNT(*) FROM episodes"), 3);
    }

    #[test]
    fn a_version_two_database_keeps_every_row_and_gains_room_for_what_a_client_added() {
        let added_line = "    added      TEXT NOT NULL DEFAULT '',\n";
        let v2_episodes = DDL_EPISODES.replace(added_line, "");
        assert_ne!(v2_episodes, DDL_EPISODES, "the line is spelled as above");
        let conn = Connection::open_in_memory().unwrap();
        for ddl in ALL {
            match *ddl {
                DDL_EPISODES => conn.execute_batch(&v2_episodes).unwrap(),
                other => conn.execute_batch(other).unwrap(),
            }
        }
        conn.pragma_update(None, "user_version", 2).unwrap();
        conn.execute(
            "INSERT INTO episodes (id, client_id, session_id, seq, prompt, origin, started_at) VALUES ('e1', 'dsh', 's1', 1, 'fix it', 'bot', 'now')",
            [],
        )
        .unwrap();
        let before = every_turn(&conn);

        initialize_database(&conn).unwrap();
        let version: i32 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        assert_eq!(every_turn(&conn), before);
        let added: String = conn
            .query_row("SELECT added FROM episodes WHERE id = 'e1'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(added, "");
        // A version one database goes through both steps and ends up the same.
        let old = version_one_database();
        initialize_database(&old).unwrap();
        let has_it: i64 = old
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('episodes') WHERE name = 'added'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(has_it, 1);
    }

    #[test]
    fn deleting_a_project_removes_its_places_and_board_but_keeps_the_raw_words() {
        let conn = open();
        let now = "2026-12-05T00:00:00Z";
        conn.execute_batch(&format!(
            "INSERT INTO projects (id, name, name_key, created_at, updated_at) VALUES ('p', 'P', 'p', '{now}', '{now}');
             INSERT INTO project_dirs (id, project_id, kind, canonical_key, created_at) VALUES ('d', 'p', 'dir_path', 't:/x', '{now}');
             INSERT INTO work_items (id, project_id, title, status, created_at, updated_at) VALUES ('w', 'p', 't', 'doing', '{now}', '{now}');
             INSERT INTO episodes (id, client_id, session_id, project_id, seq, started_at) VALUES ('e', 'c', 's', 'p', 1, '{now}');
             DELETE FROM projects WHERE id = 'p';"
        ))
        .unwrap();
        let count = |table: &str| -> i64 {
            conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(count("project_dirs"), 0);
        assert_eq!(count("work_items"), 0);
        assert_eq!(count("episodes"), 1);
        let project: Option<String> = conn
            .query_row("SELECT project_id FROM episodes WHERE id = 'e'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(project, None);
    }
}
