//! The whole window against a made-up service: every page loads and draws, a drawer
//! opens over it, and a service that is gone shows the offline page until 重试 works.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use fuli_ui_kit::Locale;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, Bounds, Point, TestAppContext, WindowBounds, WindowOptions, px, size,
};
use serde_json::{Value, json};

use super::FuliApp;
use crate::daemon::{Daemon, Service, UiError};
use crate::pages::board::recap::Stretch;
use crate::pages::{Opened, Page};
use crate::shell::Shell;
use crate::ui::Ui;

const AT: &str = "2026-12-05T09:00:00Z";

/// Answers every call the window makes with a small made-up workspace.
struct FakeService {
    gone: Arc<AtomicBool>,
    /// How many suggestions wait; a test raises it to play the service tidying meanwhile.
    /// The made-up service counts that as its one kind of write.
    waiting: Arc<AtomicU64>,
    /// How often the board's rows were read.
    board_reads: Arc<AtomicU64>,
}

fn manage(action: &str, args: &Value, waiting: u64) -> Value {
    match action {
        "overview" => json!({"projects": 2, "bots": 2, "work_in_progress": 3,
            "work_waiting_for_you": 1, "suggestions_waiting": waiting, "turns_not_tidied": 7,
            "changes": waiting}),
        "project.list" => json!({"projects": [
            {"id": "p1", "name": "Shop", "about": "The online shop", "archived": false},
            {"id": "p2", "name": "Old site", "about": "", "archived": true},
        ]}),
        "project.get" => json!({"id": "p1", "name": "Shop", "about": "The online shop",
            "archived": false,
            "dirs": [{"id": "d1", "kind": "dir_path", "where": "D:/work/shop"}],
            "bots": [{"id": "b1", "name": "Mira", "duty": "Builds the shop", "role": "lead"}]}),
        "bot.list" => json!({"bots": [
            {"id": "b1", "name": "Mira", "duty": "Builds the shop", "reply_lang": "zh", "archived": false},
            {"id": "b2", "name": "Theo", "duty": "", "reply_lang": "", "archived": true},
        ]}),
        "bot.get" => {
            json!({"id": "b1", "name": "Mira", "duty": "Builds the shop", "reply_lang": "zh",
            "archived": false, "read_only": false, "can_manage": true, "owns": ["feishu"],
            "projects": [{"id": "p1", "name": "Shop", "role": "lead"}]})
        }
        "note.list" => {
            json!({"notes": [{"id": "n1", "title": "Staging", "body": "On the blue box"}]})
        }
        "proposal.list" => match args["status"].as_str() {
            Some("applied") => json!({"proposals": [{"id": "s3", "op": "add_knowledge",
                "source": "tidy", "what": {"title": "Deploys on Fridays"}, "quotes": [],
                "auto_applied": true, "created_at": AT}]}),
            _ => json!({"proposals": [
                {"id": "s1", "op": "add_habit", "project_id": "p1", "source": "tidy",
                 "what": {"class": "hard_rule", "content": "Never push to main"},
                 "quotes": [{"text": "never push to main directly", "said_by": "person"}], "reason": "Said twice", "created_at": AT},
                {"id": "s2", "op": "retire_knowledge", "source": "bot:b1",
                 "what": {"target_id": "k1"}, "quotes": [], "created_at": AT},
            ]}),
        },
        "knowledge.list" => json!({"knowledge": [
            {"id": "k1", "project_id": "p1", "status": "active", "title": "Test database port",
             "body": "17699", "needs_review": false, "updated_at": AT},
            {"id": "k2", "status": "retired", "title": "Old host", "body": "gone", "updated_at": AT},
        ]}),
        "knowledge.history" => json!({"versions": [
            {"revision": 2, "title": "Test database port", "why": "moved", "by": "person", "at": AT},
            {"revision": 1, "title": "Test database port", "why": "", "by": "tidy", "at": AT},
        ]}),
        "habit.list" => json!({"habits": [
            {"id": "h1", "scope": "global", "scope_id": "", "class": "hard_rule",
             "content": "Never push to main", "status": "active", "updated_at": AT},
            {"id": "h2", "scope": "project", "scope_id": "p1", "class": "preference",
             "content": "Run tests before a commit", "status": "disabled", "updated_at": AT},
        ]}),
        "call.list" => json!({"calls": [
            {"id": "c1", "trace_id": "t1", "source": "mcp", "tool": "fuli_recall",
             "title": "Looked up the deploy steps", "client": "codex", "bot_id": "b1",
             "ok": true, "ms": 42, "tokens": 320, "at": AT},
            {"id": "c2", "parent_id": "c1", "trace_id": "t1", "source": "hook", "tool": "hook.prompt",
             "title": "", "ok": false, "ms": 1200, "tokens": 0, "at": AT},
        ]}),
        "call.body" => json!({"id": "c1", "body": "{\"hits\": 1}"}),
        "call.chain" => manage("call.list", &Value::Null, waiting),
        "settings.list" => json!({"settings": [
            {"key": "tidy.enabled", "value": "true"},
            {"key": "tidy.policy", "value": "auto_routine"},
            {"key": "model.base_url", "value": ""},
            {"key": "model.api_key", "value": "(set)"},
            {"key": "wake.enabled", "value": "true"},
            {"key": "wake.client", "value": ""},
            {"key": "wake.max_per_day", "value": "30"},
            {"key": "tidy.idle_minutes", "value": "10"},
        ]}),
        "tidy.status" => json!({"enabled": true, "policy": "auto_routine",
            "source": {"kind": "client", "name": "claude-code"},
            "waiting": [{"project": "Shop", "turns": 7}],
            "last_run": {"status": "done", "turns": 12, "proposals": 2, "ended_at": AT}}),
        "summary.facts" => json!({"sessions": 2, "turns": 9, "projects": [
            {"project": "Shop", "turns": 9, "session_count": 2,
             "sessions": [{"client": "Codex", "bot": "Mira", "turns": 7, "to": AT,
                           "asked": "Build the checkout page", "then": "Now add PayPal"}],
             "work": [{"title": "Checkout page", "status": "doing", "state": "Card form done"}],
             "learned": ["Test database port"]},
        ]}),
        "client.list" => json!({"clients": [
            {"id": "claude-code", "name": "Claude Code", "installed": true, "records_turns": true,
             "tools": true, "can_be_woken": true, "can_tidy": true},
            {"id": "cursor", "name": "Cursor", "installed": false},
        ]}),
        _ => json!({}),
    }
}

impl Service for FakeService {
    fn call(&self, tool: &str, arguments: Value) -> Result<Value, UiError> {
        if self.gone.load(Ordering::SeqCst) {
            return Err(UiError::unreachable("no pipe"));
        }
        Ok(match tool {
            "fuli_manage" => manage(
                arguments["action"].as_str().unwrap_or(""),
                &arguments["args"],
                self.waiting.load(Ordering::SeqCst),
            ),
            "fuli_board" => {
                self.board_reads.fetch_add(1, Ordering::SeqCst);
                json!({"rows": [
                    {"id": "w1", "project_id": "p1", "bot_id": "b1", "title": "Checkout page",
                     "status": "doing", "state": "Card form done", "needs_decision": "Stripe or PayPal?",
                     "updated_at": AT},
                    {"id": "w2", "project_id": "p1", "bot_id": "b1", "title": "Search",
                     "status": "paused", "state": "", "needs_decision": "", "updated_at": AT},
                ]})
            }
            "fuli_recall" if arguments.get("id").is_some() => json!({
                "id": arguments["id"], "title": "Test database port", "body": "It listens on 17699.",
                "content": "Never push to main", "evidence": [{"text": "the test db is on 17699", "said_by": "bot"}]}),
            "fuli_recall" => json!({"hits": [{"kind": "knowledge", "id": "k1",
                "title": "Test database port", "body": "17699"}]}),
            _ => json!({}),
        })
    }

    fn closing(&self) {}
}

fn open(
    cx: &mut TestAppContext,
    gone: Arc<AtomicBool>,
    first: Page,
) -> (gpui_kit::AnyWindowHandle, gpui_kit::Entity<FuliApp>) {
    open_with(cx, gone, Arc::new(AtomicU64::new(2)), first)
}

fn open_with(
    cx: &mut TestAppContext,
    gone: Arc<AtomicBool>,
    waiting: Arc<AtomicU64>,
    first: Page,
) -> (gpui_kit::AnyWindowHandle, gpui_kit::Entity<FuliApp>) {
    let service = FakeService {
        gone,
        waiting,
        board_reads: Arc::default(),
    };
    open_service(cx, service, first)
}

fn open_service(
    cx: &mut TestAppContext,
    service: FakeService,
    first: Page,
) -> (gpui_kit::AnyWindowHandle, gpui_kit::Entity<FuliApp>) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        fuli_ui_kit::apply_fuli_theme(cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Point::default(),
                size: size(px(1180.0), px(780.0)),
            })),
            ..Default::default()
        };
        gpui_kit::open_window(options, cx, move |window, cx| {
            let shell = cx.new(|_| Shell::default());
            let ui = Ui {
                daemon: Daemon::new(service),
                l: Locale::ZhCn,
                shell,
            };
            cx.new(|cx| FuliApp::new(ui, first, true, window, cx))
        })
        .expect("the window opens")
    })
}

#[gpui_kit::test]
fn every_page_loads_and_draws_against_a_made_up_service(cx: &mut TestAppContext) {
    let gone = Arc::new(AtomicBool::new(false));
    let (window, app) = open(cx, gone, Page::Board);
    for page in Page::ALL {
        cx.update_window(window, |_, window, cx| {
            app.update(cx, |app, cx| app.show(page, window, cx));
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .unwrap();
        cx.read(|cx| {
            let app = app.read(cx);
            assert_eq!(app.current, page);
            assert!(
                app.opened().is_some_and(|o| o.ready(cx)),
                "{page:?} did not load"
            );
            assert!(!app.ui.shell.read(cx).offline);
            assert_eq!(app.counts.suggestions_waiting, 2);
        });
    }
}

#[gpui_kit::test]
fn going_to_another_page_reads_the_sidebar_numbers_again(cx: &mut TestAppContext) {
    let waiting = Arc::new(AtomicU64::new(1));
    let (window, app) = open_with(
        cx,
        Arc::new(AtomicBool::new(false)),
        waiting.clone(),
        Page::Board,
    );
    cx.run_until_parked();
    cx.read(|cx| assert_eq!(app.read(cx).counts.suggestions_waiting, 1));

    // The service tidied in the background: five more suggestions wait now.
    waiting.store(6, Ordering::SeqCst);
    cx.update_window(window, |_, window, cx| {
        app.update(cx, |app, cx| app.show(Page::Nods, window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    cx.read(|cx| assert_eq!(app.read(cx).counts.suggestions_waiting, 6));
}

#[gpui_kit::test]
fn a_board_left_open_reads_again_when_the_service_wrote_something(cx: &mut TestAppContext) {
    let waiting = Arc::new(AtomicU64::new(1));
    let board_reads = Arc::new(AtomicU64::new(0));
    let service = FakeService {
        gone: Arc::default(),
        waiting: waiting.clone(),
        board_reads: board_reads.clone(),
    };
    let (_window, app) = open_service(cx, service, Page::Board);
    cx.run_until_parked();
    assert_eq!(
        board_reads.load(Ordering::SeqCst),
        1,
        "read once on opening"
    );

    // Nothing was written: the window looks, and leaves the page alone.
    cx.executor().advance_clock(super::WATCH_EVERY);
    cx.run_until_parked();
    assert_eq!(board_reads.load(Ordering::SeqCst), 1);

    // A bot reported progress. Nobody touches the window.
    waiting.store(2, Ordering::SeqCst);
    cx.executor().advance_clock(super::WATCH_EVERY);
    cx.run_until_parked();
    assert_eq!(
        board_reads.load(Ordering::SeqCst),
        2,
        "the board read again"
    );
    cx.read(|cx| {
        let app = app.read(cx);
        assert_eq!(app.counts.suggestions_waiting, 2);
        assert!(app.opened().is_some_and(|o| o.ready(cx)));
    });
}

#[gpui_kit::test]
fn looking_back_opens_a_drawer_with_what_was_done(cx: &mut TestAppContext) {
    let (window, app) = open(cx, Arc::default(), Page::Board);
    cx.run_until_parked();
    let board = cx.read(|cx| match app.read(cx).opened() {
        Some(Opened::Board(board)) => board.clone(),
        _ => panic!("the board is open"),
    });
    board.update(cx, |page, cx| page.look_back(Stretch::Week, cx));
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        let overlay = app.update(cx, |app, cx| {
            app.opened().and_then(|o| o.overlay(window, cx))
        });
        assert!(overlay.is_some(), "回顾 is a drawer over the board");
        let page = board.read(cx);
        let recap = page.looked_back().expect("the stretch was read");
        assert_eq!((recap.sessions, recap.turns), (2, 9));
        assert_eq!(recap.projects[0].sessions[0].client, "Codex");
        assert_eq!(recap.projects[0].work[0].title, "Checkout page");
    })
    .unwrap();
}

#[gpui_kit::test]
fn the_first_board_row_opens_in_a_drawer_over_the_page(cx: &mut TestAppContext) {
    let gone = Arc::new(AtomicBool::new(false));
    let (window, app) = open(cx, gone, Page::Board);
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        let overlay = app.update(cx, |app, cx| {
            app.opened().and_then(|o| o.overlay(window, cx))
        });
        assert!(overlay.is_some(), "the board opened its first row");
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_service_that_is_gone_shows_the_offline_page_until_retry_works(cx: &mut TestAppContext) {
    let gone = Arc::new(AtomicBool::new(true));
    let (window, app) = open(cx, gone.clone(), Page::Nods);
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| window.render_frame(cx))
        .unwrap();
    cx.read(|cx| assert!(app.read(cx).ui.shell.read(cx).offline));

    gone.store(false, Ordering::SeqCst);
    app.update(cx, |app, cx| app.retry(cx));
    cx.run_until_parked();
    cx.read(|cx| {
        let app = app.read(cx);
        assert!(!app.ui.shell.read(cx).offline);
        assert!(app.opened().is_some_and(|o| o.ready(cx)));
    });
}
