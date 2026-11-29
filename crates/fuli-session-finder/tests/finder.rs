//! Fixture sessions for every supported client in a throwaway HOME, then index + search.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use fuli_session_finder::{Client, SessionIndex, find_sessions, search};
use rusqlite::Connection;

const NOW: u64 = 1_795_900_000; // 2026-11-29

fn temp_home(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("fuli-finder-{tag}-{nanos}"));
    fs::create_dir_all(&root).unwrap();
    root
}

fn write(path: &Path, body: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

fn app_support(home: &Path) -> PathBuf {
    home.join("Library").join("Application Support")
}

fn seed_claude(home: &Path) {
    // Plain CLI session: prompts + a touched file + AI title.
    write(
        &home.join(".claude/projects/-w-fuli/cc-001.jsonl"),
        concat!(
            r#"{"type":"user","sessionId":"cc-001","cwd":"/w/fuli","entrypoint":"cli","timestamp":"2026-11-20T08:00:00Z","message":{"role":"user","content":"<system-reminder>ignore me</system-reminder>"},"isMeta":true}"#,
            "\n",
            r#"{"type":"user","sessionId":"cc-001","cwd":"/w/fuli","entrypoint":"cli","timestamp":"2026-11-20T08:00:05Z","message":{"role":"user","content":"帮我把圆桌超时测试补齐"}}"#,
            "\n",
            r#"{"type":"assistant","sessionId":"cc-001","cwd":"/w/fuli","timestamp":"2026-11-20T08:01:00Z","message":{"content":[{"type":"tool_use","name":"Edit","input":{"file_path":"/w/fuli/crates/fuli-roundtable/src/timeout.rs"}}]}}"#,
            "\n",
            r#"{"type":"user","sessionId":"cc-001","cwd":"/w/fuli","timestamp":"2026-11-20T08:02:00Z","message":{"role":"user","content":[{"type":"tool_result","content":"secret tool output"}]}}"#,
            "\n",
            r#"{"type":"ai-title","sessionId":"cc-001","aiTitle":"Roundtable timeout tests"}"#,
            "\n",
        ),
    );
    // Sidechain transcript must be ignored.
    write(
        &home.join(".claude/projects/-w-fuli/agent-xyz.jsonl"),
        r#"{"type":"user","sessionId":"agent-xyz","cwd":"/w/fuli","message":{"content":"圆桌"}}"#,
    );
    // Transcript behind a Claude Desktop session.
    write(
        &home.join(".claude/projects/-w-shop/cli-777.jsonl"),
        concat!(
            r#"{"type":"user","sessionId":"cli-777","cwd":"/w/shop","entrypoint":"claude-desktop","timestamp":"2026-11-27T10:00:00Z","message":{"role":"user","content":"修复购物车按钮圆角"}}"#,
            "\n",
        ),
    );
    write(
        &app_support(home).join("Claude/claude-code-sessions/acct/org/local_abc.json"),
        r#"{"sessionId":"local_abc","cliSessionId":"cli-777","cwd":"/w/shop","title":"Cart button polish","createdAt":1795766936848,"lastActivityAt":1795780707080,"isArchived":false}"#,
    );
}

fn seed_codex(home: &Path) {
    write(
        &home.join(".codex/sessions/2026/11/28/rollout-2026-11-28-cx-1.jsonl"),
        concat!(
            r#"{"timestamp":"2026-11-28T09:00:00Z","type":"session_meta","payload":{"id":"cx-1","cwd":"/w/fuli","originator":"codex-tui","source":"cli"}}"#,
            "\n",
            r#"{"timestamp":"2026-11-28T09:00:10Z","type":"event_msg","payload":{"type":"user_message","message":"重构 GPUI 标题栏和动效"}}"#,
            "\n",
            r#"{"timestamp":"2026-11-28T09:05:00Z","type":"response_item","payload":{"type":"custom_tool_call","name":"apply_patch","input":"*** Begin Patch\n*** Update File: crates/fuli-ui/src/titlebar.rs\n"}}"#,
            "\n",
        ),
    );
    write(
        &home.join(".codex/sessions/2026/11/28/rollout-sub.jsonl"),
        r#"{"timestamp":"2026-11-28T09:00:00Z","type":"session_meta","payload":{"id":"cx-sub","cwd":"/w/fuli","source":{"subagent":{"other":"guardian"}}}}"#,
    );
    let db = Connection::open(home.join(".codex/state_5.sqlite")).unwrap();
    db.execute_batch(
        "CREATE TABLE threads (id TEXT PRIMARY KEY, rollout_path TEXT, created_at INTEGER,
           updated_at INTEGER, source TEXT, cwd TEXT, title TEXT, archived INTEGER,
           first_user_message TEXT, originator TEXT, name TEXT);
         INSERT INTO threads VALUES ('cx-1','', 1795850000, 1795852000, 'cli', '/w/fuli',
           'GPUI titlebar', 0, '重构 GPUI 标题栏和动效', 'codex-tui', NULL);
         INSERT INTO threads VALUES ('cx-app','', 1790000000, 1790500000, 'vscode', '/w/notes',
           '整理周报模板', 1, '帮我整理周报模板', 'Codex Desktop', NULL);
         INSERT INTO threads VALUES ('cx-g','', 1790000000, 1790500000,
           '{\"subagent\":{\"other\":\"guardian\"}}', '/w/notes', '周报', 0, '', '', NULL);",
    )
    .unwrap();
    write(
        &home.join(".codex/session_index.jsonl"),
        concat!(
            r#"{"id":"cx-app","thread_name":"old name","updated_at":"2026-09-01T00:00:00Z"}"#,
            "\n"
        ),
    );
}

fn seed_opencode(home: &Path) {
    let dir = home.join(".local/share/opencode");
    fs::create_dir_all(&dir).unwrap();
    let db = Connection::open(dir.join("opencode.db")).unwrap();
    db.execute_batch(
        "CREATE TABLE session_v2 (id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT, title TEXT,
           time_created INTEGER, time_updated INTEGER, time_archived INTEGER);
         INSERT INTO session_v2 VALUES ('ses_oc1', NULL, '/w/blog', 'Deploy blog to Pages',
           1795000000000, 1795700000000, NULL);
         INSERT INTO session_v2 VALUES ('ses_child', 'ses_oc1', '/w/blog', 'Deploy subtask',
           1795000000000, 1795700000000, NULL);",
    )
    .unwrap();
}

fn seed_cursor(home: &Path) {
    let user = app_support(home).join("Cursor/User");
    fs::create_dir_all(user.join("globalStorage")).unwrap();
    let db = Connection::open(user.join("globalStorage/conversation-search.db")).unwrap();
    db.execute_batch(
        "CREATE TABLE conversations (fts_rowid INTEGER PRIMARY KEY, source TEXT, scope TEXT,
           id TEXT, title TEXT, branches TEXT, updated_at INTEGER, is_archived INTEGER);
         CREATE TABLE conversation_fts_content (id INTEGER PRIMARY KEY, c0, c1, c2);
         INSERT INTO conversations VALUES (1, 'local', '', 'comp-1', 'Fix login redirect', '',
           1795600000000, 0);
         INSERT INTO conversation_fts_content VALUES (1, 'Fix login redirect',
           'oauth callback loops back to signin page', '');",
    )
    .unwrap();
    let ws = user.join("workspaceStorage/abc123");
    write(
        &ws.join("workspace.json"),
        r#"{"folder":"file:///w/web%20app"}"#,
    );
    let wdb = Connection::open(ws.join("state.vscdb")).unwrap();
    wdb.execute_batch("CREATE TABLE ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB);")
        .unwrap();
    wdb.execute(
        "INSERT INTO ItemTable VALUES ('composer.composerData', ?1)",
        [r#"{"allComposers":[{"composerId":"comp-1","name":"Fix login redirect","createdAt":1795500000000,"lastUpdatedAt":1795600000000},{"composerId":"draft","isDraft":true}]}"#],
    )
    .unwrap();
}

fn seed_kiro(home: &Path) {
    write(
        &home.join(".kiro/sessions/cli/k-1.json"),
        r#"{"session_id":"k-1","cwd":"/w/infra","created_at":"2026-11-01T00:00:00Z","updated_at":"2026-11-02T00:00:00Z","title":"Terraform state migration","session_state":{"conversation_metadata":{"user_turn_metadatas":[{}]}}}"#,
    );
    write(
        &home.join(".kiro/sessions/cli/k-empty.json"),
        r#"{"session_id":"k-empty","cwd":"/w/infra","created_at":"2026-11-01T00:00:00Z","updated_at":"2026-11-01T00:00:00Z","title":null,"session_state":{"conversation_metadata":{"user_turn_metadatas":[]}}}"#,
    );
    let v3 = home.join(".kiro/sessions/a566/sess_v3a");
    write(
        &v3.join("session.json"),
        r#"{"id":"sess_v3a","title":"","workspacePaths":["/w/infra"],"createdAt":"2026-10-10T21:05:33.932Z","lastModifiedAt":"2026-10-11T21:05:33.932Z"}"#,
    );
    write(
        &v3.join("messages.jsonl"),
        r#"{"id":"m1","timestamp":"2026-10-10T21:05:34Z","payload":{"type":"user","content":"rotate the vault tokens"}}"#,
    );
}

fn seeded_home(tag: &str) -> PathBuf {
    let home = temp_home(tag);
    seed_claude(&home);
    seed_codex(&home);
    seed_opencode(&home);
    seed_cursor(&home);
    seed_kiro(&home);
    home
}

#[test]
fn indexes_every_supported_client_and_merges_duplicates() {
    let home = seeded_home("all");
    let mut index = SessionIndex::default();
    index.refresh(&home);
    let s = index.sessions();
    let ids: Vec<(Client, &str)> = s
        .iter()
        .map(|r| (r.client, r.session_id.as_str()))
        .collect();

    assert!(ids.contains(&(Client::ClaudeCode, "cc-001")));
    // Desktop entry absorbed its transcript: one record, Desktop id, CLI id as link.
    let desk = index
        .find(Client::ClaudeDesktop, "local_abc")
        .expect("desktop");
    assert_eq!(desk.link_id.as_deref(), Some("cli-777"));
    assert!(desk.text_terms.iter().any(|t| t == "购物"));
    assert!(!ids.iter().any(|(_, id)| *id == "cli-777"));
    // Codex rollout + state DB merged; desktop-originated thread is the app.
    let cx = index.find(Client::Codex, "cx-1").expect("codex");
    assert_eq!(cx.title, "GPUI titlebar");
    assert!(cx.path_terms.iter().any(|t| t == "titlebar"));
    assert!(index.find(Client::CodexApp, "cx-app").unwrap().archived);
    assert!(index.find(Client::OpenCode, "ses_oc1").is_some());
    let cur = index.find(Client::Cursor, "comp-1").expect("cursor");
    assert_eq!(cur.cwd, "/w/web app");
    assert!(cur.text_terms.iter().any(|t| t == "oauth"));
    assert!(index.find(Client::Kiro, "k-1").is_some());
    assert_eq!(
        index.find(Client::Kiro, "sess_v3a").unwrap().first_prompt,
        "rotate the vault tokens"
    );

    // Sub-agents, sidechains, drafts and empty shells are not sessions.
    for skipped in [
        "agent-xyz",
        "cx-sub",
        "cx-g",
        "ses_child",
        "draft",
        "k-empty",
    ] {
        assert!(!ids.iter().any(|(_, id)| *id == skipped), "{skipped}");
    }
    // Tool output never reaches the index.
    assert!(!s.iter().any(|r| r.text_terms.iter().any(|t| t == "secret")));
    assert_eq!(s.len(), 8);
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn refresh_rereads_only_changed_sources_and_cache_round_trips() {
    let home = seeded_home("incr");
    let cache = home.join("fuli-data/session-finder.json");
    let mut index = SessionIndex::default();
    let first = index.refresh(&home);
    assert!(first.reread > 0 && first.cached == 0);
    index.save(&cache).unwrap();

    let mut loaded = SessionIndex::load(&cache);
    assert_eq!(loaded.sessions().len(), index.sessions().len());
    let second = loaded.refresh(&home);
    assert_eq!(second.reread, 0);
    assert_eq!(second.cached, first.reread);

    // Touch one transcript (size changes) and delete another source.
    let f = home.join(".claude/projects/-w-fuli/cc-001.jsonl");
    let mut body = fs::read_to_string(&f).unwrap();
    body.push_str(
        r#"{"type":"last-prompt","sessionId":"cc-001","lastPrompt":"顺便看看 websocket 重连"}"#,
    );
    body.push('\n');
    fs::write(&f, body).unwrap();
    fs::remove_file(home.join(".kiro/sessions/cli/k-1.json")).unwrap();
    let third = loaded.refresh(&home);
    assert_eq!(third.reread, 1);
    assert_eq!(third.removed, 1);
    assert!(loaded.find(Client::Kiro, "k-1").is_none());
    assert!(
        loaded
            .find(Client::ClaudeCode, "cc-001")
            .unwrap()
            .text_terms
            .iter()
            .any(|t| t == "websocket")
    );
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn search_ranks_by_text_project_and_recency_with_bounded_likelihood() {
    let home = seeded_home("score");
    let mut index = SessionIndex::default();
    index.refresh(&home);

    // zh query matching one session's prompt and a touched file.
    let hits = search(index.sessions(), "圆桌超时", NOW, 5);
    assert_eq!(hits[0].session_id, "cc-001");
    assert_eq!(hits[0].client, "claude-code");
    assert!(hits[0].likelihood > 0.5, "{}", hits[0].likelihood);

    // en query found only in the Cursor chat body.
    let hits = search(index.sessions(), "oauth callback", NOW, 5);
    assert_eq!(hits[0].session_id, "comp-1");
    assert_eq!(hits[0].project, "web app");
    assert!(hits[0].open_note.is_some());

    // Mixed zh/en; project-name match ("fuli") ties both fuli sessions to the query,
    // but only the Codex one mentions GPUI.
    let hits = search(index.sessions(), "fuli 项目里 GPUI 标题栏", NOW, 5);
    assert_eq!(hits[0].session_id, "cx-1");
    assert!(hits.iter().any(|h| h.session_id == "cc-001"));
    assert!(hits[0].likelihood > hits[1].likelihood);

    // Likelihoods never add up to more than 100%.
    for q in ["fuli", "圆桌超时", "terraform", "购物车 圆角"] {
        let total: f64 = search(index.sessions(), q, NOW, 8)
            .iter()
            .map(|h| h.likelihood)
            .sum();
        assert!(total < 1.0, "{q}: {total}");
    }

    // Nothing relevant → no candidates; filler-only queries → nothing to search.
    assert!(search(index.sessions(), "kubernetes helm", NOW, 5).is_empty());
    assert!(search(index.sessions(), "之前在哪做的相关的", NOW, 5).is_empty());
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn equal_text_matches_prefer_the_more_recent_session() {
    let home = temp_home("recency");
    for (id, ts) in [
        ("old", "2026-06-01T00:00:00Z"),
        ("new", "2026-11-28T00:00:00Z"),
    ] {
        write(
            &home.join(format!(".claude/projects/p/{id}.jsonl")),
            &format!(
                r#"{{"type":"user","sessionId":"{id}","cwd":"/w/x","timestamp":"{ts}","message":{{"content":"优化 markdown 渲染"}}}}"#
            ),
        );
    }
    let hits = find_sessions(&home, None, "markdown 渲染", NOW, 5);
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].session_id, "new");
    assert!(hits[0].likelihood > hits[1].likelihood);
    // Two near-equal candidates split the likelihood instead of each claiming ~100%.
    assert!(hits[0].likelihood < 0.7);
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn stays_fast_on_thousands_of_sessions() {
    let home = temp_home("bulk");
    for i in 0..2000 {
        write(
            &home.join(format!(".claude/projects/p{}/s{i}.jsonl", i % 40)),
            &format!(
                r#"{{"type":"user","sessionId":"s{i}","cwd":"/w/p{}","timestamp":"2026-11-01T00:00:00Z","message":{{"content":"task {i} 修改 module{} 的配置"}}}}"#,
                i % 40,
                i % 97
            ),
        );
    }
    let mut index = SessionIndex::default();
    index.refresh(&home);
    assert_eq!(index.sessions().len(), 2000);
    let t = std::time::Instant::now();
    let again = index.refresh(&home);
    let hits = search(index.sessions(), "module42 配置", NOW, 5);
    let elapsed = t.elapsed();
    assert_eq!(again.reread, 0);
    assert!(!hits.is_empty());
    assert!(elapsed.as_millis() < 1500, "{elapsed:?}");
    let _ = fs::remove_dir_all(&home);
}
