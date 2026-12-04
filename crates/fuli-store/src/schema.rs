//! The tables. One SQLite file, opened by one writer (the daemon).
//!
//! This is a new file (`fuli-next.db`), separate from the pre-split `fuli.db`; nothing
//! here reads, changes or deletes the old one.

use rusqlite::Connection;

use crate::error::StoreResult;

pub const SCHEMA_VERSION: i32 = 1;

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

const ALL_V1: &[&str] = &[
    DDL_WHO_AND_WHERE,
    DDL_RAW_WORDS,
    DDL_MEMORY,
    DDL_SEARCH,
    DDL_WORK,
    DDL_BOOKKEEPING,
    DDL_SOURCES,
];

pub fn initialize_database(conn: &Connection) -> StoreResult<()> {
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.pragma_update(None, "busy_timeout", 5000)?;

    let current: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if current < 1 {
        for ddl in ALL_V1 {
            conn.execute_batch(ddl)?;
        }
    }
    if current < SCHEMA_VERSION {
        conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    }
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
