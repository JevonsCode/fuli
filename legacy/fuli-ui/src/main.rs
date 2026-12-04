#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod arrange;
mod concierge;
mod graph;
mod intake;
mod kb_sources;
mod memory;
mod models_panel;
mod recall_card;
mod report;
mod runlog;
mod session_finder;
mod state;

use std::time::Duration;

use fuli_domain::{
    AutonomyLevel, ConstraintClass, DeliveryMode, KbItemStatus, LinkAuthority, RuleScope,
    RuleStatus, WakeStatus, WorkflowStatus, WorkstreamStatus,
};
use fuli_ipc::{IpcRequest, resolve_ipc_name, send_request};
use fuli_ui_kit::{
    AvatarPresence, AvatarSize, BadgeTone, CheckState, ControlSize, DOCK_COLUMN_CLEARANCE,
    DOCK_OPEN_WIDTH, FuliAssets, InputEvent, InputState, LoadingSize, Locale, ShellInset,
    ToastPlacement, TourAnchor, apple_stagger_card, apple_view_transition, apply_fuli_theme,
    colors, conflict_split_card, danger_button, detail_drawer, divider, drop_line, drop_target,
    empty_state, floating_toast_overlay, form_field, fuli_app_icon, fuli_avatar, fuli_brand_lockup,
    fuli_checkbox, fuli_icon, fuli_loading, fuli_loading_mark, fuli_shell_inset,
    fuli_window_options, fuli_wordmark_en, fuli_wordmark_zh, ghost_button, guided_tour_popover,
    hover_fill, kv_row, layout, modal_overlay, notice_banner, orb_mini_indicator, primary_button,
    progress_bar_animated, scroll_area, search_bar, secondary_button, section_card, section_header,
    segmented_tab, setting_toggle_row, sidebar_nav_item, sparkline_line, spring_dock_slot,
    spring_folding_dock, spring_segment_slot, spring_segmented_control, stat_tile, status_badge,
    status_pill_button, tag_chip, text_input, toggle_switch, top_icon_button, typography,
};
use fuli_ui_kit::{
    StatusKind, copy_icon_button, icon_button, primary_icon_button, status_mark, with_tooltip,
    with_tooltip_key,
};
use gpui_kit::*;
use serde_json::json;

use state::{
    ConciergeRoutePreviewData, DaemonStatusView, ItemDetailData, SearchResultData,
    dispatch_ui_action, session_resume_command,
};

/// fuli-context starts fuli-ui as a bare binary (no .app bundle), so macOS would show the
/// generic executable icon in the Dock and app switcher. Use the brand app icon instead.
#[cfg(target_os = "macos")]
fn set_brand_dock_icon() {
    use objc2::{AllocAnyThread, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;
    const ICON: &[u8] = include_bytes!("../../../brand/png/app-icon/fuli-app-icon-light-1024.png");
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let data = NSData::with_bytes(ICON);
    if let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) {
        // SAFETY: main thread (checked above); the image outlives the call via retain.
        unsafe { NSApplication::sharedApplication(mtm).setApplicationIconImage(Some(&image)) };
    }
}

#[cfg(not(target_os = "macos"))]
fn set_brand_dock_icon() {}

#[inline]
/// `~` / `~/x` -> absolute path, so a bound folder matches the real working directory.
fn expand_home(raw: &str) -> String {
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_default();
    if home.is_empty() {
        return raw.to_string();
    }
    if raw == "~" {
        return home;
    }
    match raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        Some(rest) => format!("{}/{rest}", home.trim_end_matches(['/', '\\'])),
        None => raw.to_string(),
    }
}

/// One entry of a list that already sits in a card: no box of its own, entries are
/// split by `divider()` so the card stays the only frame.
fn plain_row() -> Div {
    div().w_full().min_w(px(0.0)).flex().flex_col().gap(px(6.0))
}

/// The headline + detail of a `notice_banner` without its box, for lists inside a card
/// or drawer.
fn plain_note(
    headline: impl Into<SharedString>,
    detail: impl Into<SharedString>,
    accent: impl Into<Hsla>,
) -> Div {
    plain_row()
        .gap(px(3.0))
        .child(
            div()
                .text_size(typography::control_size())
                .font_weight(typography::WEIGHT_STRONG)
                .text_color(accent)
                .child(headline.into()),
        )
        .child(
            div()
                .text_size(typography::meta_size())
                .text_color(colors::ink())
                .child(detail.into()),
        )
}

/// A colour with zero alpha, so a frameless row can still spring its fill and border in
/// while it is a drop target.
fn clear(c: Rgba) -> Rgba {
    Rgba { a: 0.0, ..c }
}

/// Clickable list row inside a card: no border at rest, a fill on hover, and a fill (no
/// outline) when selected.
fn flat_list_row(
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    subtitle: impl Into<SharedString>,
    selected: bool,
) -> Stateful<Div> {
    div()
        .id(id.into())
        .w_full()
        .min_w(px(0.0))
        .px(px(14.0))
        .py(px(10.0))
        .rounded(layout::radius_control())
        .border_1()
        .border_color(clear(colors::ink()))
        .bg(if selected {
            colors::subtle()
        } else {
            clear(colors::surface())
        })
        .flex()
        .flex_col()
        .gap(px(2.0))
        .cursor_pointer()
        .relative()
        .child(
            hover_fill(
                "hover",
                layout::radius_control(),
                if selected {
                    colors::hover()
                } else {
                    colors::subtle()
                },
            )
            .pressed(colors::hover()),
        )
        .child(
            div()
                .text_size(typography::body_size())
                .font_weight(typography::WEIGHT_MEDIUM)
                .text_color(colors::ink())
                .child(title.into()),
        )
        .child(
            div()
                .text_size(typography::meta_size())
                .text_color(colors::muted())
                .child(subtitle.into()),
        )
}

/// How long the undo button stays after a merge or move.
const UNDO_TOAST_MS: u64 = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NavTab {
    Today,
    Agents,
    Memory,
    Graph,
    Roundtable,
    Settings,
    RunLog,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingsSubTab {
    Clients,
    General,
    Audit,
    System,
    Models,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MemorySubTab {
    Knowledge,
    Rules,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConciergeSubTab {
    Commander,
    Inbox,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KbFilter {
    All,
    Proposal,
    Confirmed,
    Deprecated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveModal {
    ReportIssue,
    None,
    NewAgent,
    NewKnowledge,
    NewRule,
    AskRoundtable,
    /// Put a temporary FULI Bot away, picking what moves up to its parent.
    RetireBot,
}

/// How long the pointer stays off the dock before it folds again.
const DOCK_FOLD_DELAY_MS: u64 = 350;

struct FuliAppView {
    endpoint: String,
    close_grace_secs: u64,
    tab: NavTab,
    settings_sub: SettingsSubTab,
    memory_sub: MemorySubTab,
    pub(crate) concierge_sub: ConciergeSubTab,
    kb_filter: KbFilter,
    selected_agent_id: Option<String>,
    selected_kb_id: Option<String>,
    graph_selected_kb_id: Option<String>,
    graph_pan: (f32, f32),
    graph_zoom: f32,
    graph_dragging: bool,
    graph_drag_last: Option<Point<Pixels>>,
    graph_did_drag: bool,
    /// Where the person dragged a project or sub-project to (world px, by knowledge base).
    graph_node_offsets: std::collections::HashMap<String, (f32, f32)>,
    graph_drag_node: Option<String>,
    graph_inspector_open: bool,
    run_log: runlog::RunLogState,
    toast_seq: u64,
    toast: Option<(String, BadgeTone)>,
    /// Undo for the toast showing this message: `(message, action, payload)`.
    toast_undo: Option<(String, String, serde_json::Value)>,
    /// The temporary Bot being put away, and the items ticked to move up.
    retire_agent_id: Option<String>,
    /// Set while the new-Bot dialog creates a child of this FULI Bot.
    new_agent_parent: Option<String>,
    retire_keep: std::collections::HashSet<String>,
    /// Bot row under a dragged Bot and where on it (insert above/below, or merge).
    bot_drop: Option<(String, arrange::BotDrop)>,
    /// Knowledge base row under a dragged knowledge item.
    kb_drop: Option<String>,
    tour_step: Option<usize>,
    /// Pointer is on the dock (it unfolds); `dock_hover_seq` drops stale fold timers.
    dock_open: bool,
    dock_hover_seq: u64,
    /// Knowledge sources (folders, repos, Feishu, Notion) of the selected FULI Bot.
    kb_sources: Entity<kb_sources::KbSourcesPanel>,
    /// Settings › 检索模型.
    models_panel: Entity<models_panel::ModelsPanel>,
    /// Bot the sources panel last loaded, so it reloads only on a change.
    kb_sources_agent: Option<String>,
    copied_session_key: Option<String>,
    search_input: Entity<InputState>,
    search_result: Option<SearchResultData>,
    pub(crate) concierge_input: Entity<InputState>,
    pub(crate) concierge_preview: Option<ConciergeRoutePreviewData>,
    pub(crate) concierge_override_agent_id: Option<String>,
    pub(crate) concierge_override_client: Option<String>,
    pub(crate) concierge_override_session_id: Option<String>,
    pub(crate) concierge_override_mode: Option<String>,
    /// Model for the next message; None lets the client use its own setting.
    pub(crate) concierge_override_model: Option<String>,
    pub(crate) concierge_allow_write: bool,
    pub(crate) concierge_was_corrected: bool,
    pub(crate) concierge_polling_active: bool,
    /// Message being quoted in the next send: (task id, quoted text).
    pub(crate) concierge_quote: Option<(String, String)>,
    /// Task whose bot, client and session the next send continues ("回复").
    pub(crate) concierge_reply_to: Option<String>,
    /// Concierge chat state: dropdowns, live detection, focus, selection quote, attachments.
    pub(crate) cz: concierge::ConciergeUi,
    detail_item: Option<ItemDetailData>,
    active_modal: ActiveModal,
    /// Files, folders and links dropped or pasted into the open "new" dialog.
    intake: Vec<intake::Intake>,
    /// Fetched page titles, by URL (filled in the background; may stay empty).
    intake_titles: std::collections::HashMap<String, String>,
    /// Built-in template picked in the "new FULI Bot" dialog.
    new_agent_template: &'static str,
    report_attach_version: bool,
    report_attach_os: bool,
    report_attach_log: bool,
    form_title: Entity<InputState>,
    form_body: Entity<InputState>,
    form_extra: Entity<InputState>,
    rule_scope: RuleScope,
    rule_class: ConstraintClass,
    status: DaemonStatusView,
    _subscriptions: Vec<Subscription>,
}

impl FuliAppView {
    fn new(
        endpoint: String,
        close_grace_secs: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let status = DaemonStatusView::fetch(&endpoint);
        let selected_agent_id = status.data.agents.first().map(|a| a.agent.id.clone());
        let selected_kb_id = status.data.knowledge_bases.first().map(|k| k.id.clone());
        let graph_selected_kb_id = None;
        let kb_sources = {
            let ep = endpoint.clone();
            cx.new(|cx| kb_sources::KbSourcesPanel::new(ep, window, cx))
        };
        let models_panel = {
            let ep = endpoint.clone();
            cx.new(|cx| models_panel::ModelsPanel::new(ep, cx))
        };

        // Placeholders are set once here, so a language switch shows up in them after restart.
        let l = Locale::from_code(&status.data.ui_locale);
        let search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(l.s("memory.search_placeholder")));
        let concierge_input = cx
            .new(|cx| InputState::new(window, cx).placeholder(l.s("concierge.input_placeholder")));
        let cz = concierge::ConciergeUi::new(window, cx, l);
        let form_title =
            cx.new(|cx| InputState::new(window, cx).placeholder(l.s("modal.title_placeholder")));
        let form_body =
            cx.new(|cx| InputState::new(window, cx).placeholder(l.s("modal.body_placeholder")));
        let form_extra =
            cx.new(|cx| InputState::new(window, cx).placeholder(l.s("modal.extra_placeholder")));

        let search_sub = cx.subscribe_in(
            &search_input,
            window,
            |this, _state, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    this.execute_search(cx);
                }
            },
        );
        let concierge_sub_ev = cx.subscribe_in(
            &concierge_input,
            window,
            |this, _state, ev: &InputEvent, window, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    this.dispatch_concierge_now(window, cx);
                }
            },
        );

        let mut view = Self {
            endpoint,
            close_grace_secs,
            tab: NavTab::Today,
            settings_sub: SettingsSubTab::Clients,
            memory_sub: MemorySubTab::Knowledge,
            concierge_sub: ConciergeSubTab::Commander,
            kb_filter: KbFilter::All,
            selected_agent_id,
            selected_kb_id,
            graph_selected_kb_id,
            graph_pan: (0.0, 0.0),
            graph_zoom: 1.0,
            graph_dragging: false,
            graph_drag_last: None,
            graph_did_drag: false,
            graph_node_offsets: std::collections::HashMap::new(),
            graph_drag_node: None,
            graph_inspector_open: false,
            run_log: runlog::RunLogState::default(),
            toast_seq: 0,
            toast: None,
            toast_undo: None,
            new_agent_parent: None,
            retire_agent_id: None,
            retire_keep: std::collections::HashSet::new(),
            bot_drop: None,
            kb_drop: None,
            tour_step: None,
            dock_open: false,
            dock_hover_seq: 0,
            kb_sources,
            models_panel,
            kb_sources_agent: None,
            copied_session_key: None,
            search_input,
            search_result: None,
            concierge_input,
            concierge_preview: None,
            concierge_override_agent_id: None,
            concierge_override_client: None,
            concierge_override_session_id: None,
            concierge_override_mode: None,
            concierge_override_model: None,
            concierge_allow_write: false,
            concierge_was_corrected: false,
            concierge_polling_active: false,
            concierge_quote: None,
            concierge_reply_to: None,
            cz,
            detail_item: None,
            active_modal: ActiveModal::None,
            intake: Vec::new(),
            intake_titles: std::collections::HashMap::new(),
            new_agent_template: fuli_domain::DEFAULT_TEMPLATE_ID,
            report_attach_version: true,
            report_attach_os: true,
            report_attach_log: false,
            form_title,
            form_body,
            form_extra,
            rule_scope: RuleScope::Agent,
            rule_class: ConstraintClass::HardRule,
            status,
            _subscriptions: vec![search_sub, concierge_sub_ev],
        };
        let concierge_subs = view.concierge_subscriptions(window, cx);
        view._subscriptions.extend(concierge_subs);
        view
    }

    fn locale(&self) -> Locale {
        Locale::from_code(&self.status.data.ui_locale)
    }

    fn push_toast(&mut self, msg: impl Into<String>, tone: BadgeTone, cx: &mut Context<Self>) {
        self.toast_seq += 1;
        let seq = self.toast_seq;
        self.toast = Some((msg.into(), tone));
        cx.notify();

        if tone != BadgeTone::Danger {
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(3800))
                    .await;
                let _ = this.update(cx, |view, cx| {
                    if view.toast_seq == seq {
                        view.toast = None;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    /// Success toast with an undo button, shown for 10 s. `action` + `payload` undo it.
    fn push_undo_toast(
        &mut self,
        msg: String,
        action: &str,
        payload: serde_json::Value,
        cx: &mut Context<Self>,
    ) {
        self.toast_seq += 1;
        let seq = self.toast_seq;
        self.toast_undo = Some((msg.clone(), action.to_string(), payload));
        self.toast = Some((msg, BadgeTone::Success));
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(UNDO_TOAST_MS))
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.toast_seq == seq {
                    view.toast = None;
                    view.toast_undo = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn run_undo(&mut self, cx: &mut Context<Self>) {
        let Some((_, action, payload)) = self.toast_undo.take() else {
            return;
        };
        self.toast = None;
        let ok = self.locale().s("arrange.undone");
        self.run_action(&action, payload, ok, cx);
    }

    /// Drop of Bot `from` on Bot `into`: merge, then offer undo.
    fn merge_bots(&mut self, from: &str, into: &str, cx: &mut Context<Self>) {
        let into_name = self
            .status
            .data
            .agents
            .iter()
            .find(|a| a.agent.id == into)
            .map(|a| a.agent.name.clone())
            .unwrap_or_default();
        match dispatch_ui_action(
            &self.endpoint,
            "merge_agents",
            json!({ "from": from, "into": into }),
        ) {
            Ok(val) => {
                if self.selected_agent_id.as_deref() == Some(from) {
                    self.selected_agent_id = Some(into.to_string());
                }
                self.refresh(cx);
                let msg = self.locale().f("arrange.merged", &[("name", &into_name)]);
                self.push_undo_toast(msg, "undo_merge", json!({ "undo": val["undo"] }), cx);
            }
            Err(err) => {
                let msg = self.locale().f("common.action_failed", &[("err", &err)]);
                self.push_toast(msg, BadgeTone::Danger, cx);
            }
        }
    }

    /// Drop of a Bot between Bots: save the new order quietly.
    fn reorder_bots(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        match dispatch_ui_action(&self.endpoint, "reorder_agents", json!({ "agentIds": ids })) {
            Ok(_) => self.refresh(cx),
            Err(err) => {
                let msg = self.locale().f("common.action_failed", &[("err", &err)]);
                self.push_toast(msg, BadgeTone::Danger, cx);
            }
        }
    }

    /// Drop of a knowledge item on a knowledge base: move it, then offer undo.
    fn move_item(&mut self, item_id: &str, to_kb_id: &str, cx: &mut Context<Self>) {
        let kb_name = self
            .status
            .data
            .knowledge_bases
            .iter()
            .find(|k| k.id == to_kb_id)
            .map(|k| k.name.clone())
            .unwrap_or_default();
        match dispatch_ui_action(
            &self.endpoint,
            "move_kb_item",
            json!({ "itemId": item_id, "toKbId": to_kb_id }),
        ) {
            Ok(val) => {
                self.refresh(cx);
                let msg = self.locale().f("arrange.moved", &[("name", &kb_name)]);
                let back = json!({ "itemId": item_id, "toKbId": val["previous_kb_id"] });
                self.push_undo_toast(msg, "move_kb_item", back, cx);
            }
            Err(err) => {
                let msg = self.locale().f("common.action_failed", &[("err", &err)]);
                self.push_toast(msg, BadgeTone::Danger, cx);
            }
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.status = DaemonStatusView::fetch(&self.endpoint);
        if self.tab == NavTab::RunLog {
            let selected = self.run_log.selected.clone();
            self.run_log = runlog::RunLogState::load(&self.endpoint);
            if let Some(key) = selected {
                self.run_log.select(&self.endpoint, key);
            }
        }
        if self.selected_agent_id.is_none() {
            self.selected_agent_id = self.status.data.agents.first().map(|a| a.agent.id.clone());
        }
        if self.selected_kb_id.is_none() {
            self.selected_kb_id = self
                .status
                .data
                .knowledge_bases
                .first()
                .map(|k| k.id.clone());
        }
        if self.graph_selected_kb_id.is_none() {
            self.graph_selected_kb_id = self.selected_kb_id.clone();
        }
        cx.notify();
    }

    fn run_action(
        &mut self,
        action: &str,
        payload: serde_json::Value,
        ok_msg: &str,
        cx: &mut Context<Self>,
    ) {
        match dispatch_ui_action(&self.endpoint, action, payload) {
            Ok(_) => {
                self.refresh(cx);
                self.push_toast(ok_msg, BadgeTone::Success, cx);
            }
            Err(err) => {
                let msg = self.locale().f("common.action_failed", &[("err", &err)]);
                self.push_toast(msg, BadgeTone::Danger, cx);
            }
        }
    }

    fn execute_search(&mut self, cx: &mut Context<Self>) {
        let query = self.search_input.read(cx).value().trim().to_string();
        if query.is_empty() {
            self.search_result = None;
            cx.notify();
            return;
        }
        let payload = json!({
            "query": query,
            "kbId": self.selected_kb_id,
            "includeProposals": true,
            "limit": 12
        });
        match dispatch_ui_action(&self.endpoint, "search_knowledge", payload) {
            Ok(val) => match serde_json::from_value::<SearchResultData>(val) {
                Ok(res) => {
                    self.search_result = Some(res);
                    self.toast = None;
                }
                Err(err) => {
                    let msg = self
                        .locale()
                        .f("memory.search_parse_failed", &[("err", &err)]);
                    self.toast = Some((msg, BadgeTone::Danger));
                }
            },
            Err(err) => {
                let msg = self.locale().f("memory.search_failed", &[("err", &err)]);
                self.toast = Some((msg, BadgeTone::Danger));
            }
        }
        cx.notify();
    }

    fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.search_result = None;
        cx.notify();
    }

    fn open_item_drawer(&mut self, item_id: &str, cx: &mut Context<Self>) {
        match dispatch_ui_action(
            &self.endpoint,
            "get_knowledge_item",
            json!({ "itemId": item_id }),
        ) {
            Ok(val) => match serde_json::from_value::<ItemDetailData>(val) {
                Ok(detail) => self.detail_item = Some(detail),
                Err(err) => {
                    let msg = self.locale().f("drawer.history_failed", &[("err", &err)]);
                    self.toast = Some((msg, BadgeTone::Danger));
                }
            },
            Err(err) => {
                let msg = self.locale().f("drawer.load_failed", &[("err", &err)]);
                self.toast = Some((msg, BadgeTone::Danger));
            }
        }
        cx.notify();
    }

    fn open_modal(&mut self, modal: ActiveModal, window: &mut Window, cx: &mut Context<Self>) {
        self.new_agent_parent = None;
        self.form_title
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.form_body
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.form_extra
            .update(cx, |s, cx| s.set_value("", window, cx));
        // The three modals share these inputs: give each field its own hint.
        let l = self.locale();
        let hints = match modal {
            ActiveModal::NewAgent => Some((
                l.s("modal.bot_name_hint"),
                l.s("modal.bot_desc_hint"),
                l.s("modal.bot_dir_hint"),
            )),
            ActiveModal::NewKnowledge => Some((
                l.s("modal.knowledge_title_hint"),
                l.s("modal.knowledge_body_hint"),
                l.s("modal.knowledge_aliases_hint"),
            )),
            ActiveModal::ReportIssue => Some((
                l.s("report.title_hint"),
                l.s("report.summary_hint"),
                l.s("report.log_hint"),
            )),
            ActiveModal::NewRule => Some((
                l.s("modal.rule_key_hint"),
                l.s("modal.rule_content_hint"),
                l.s("modal.rule_reason_hint"),
            )),
            _ => None,
        };
        if let Some((a, b, c)) = hints {
            self.form_title
                .update(cx, |s, cx| s.set_placeholder(a, window, cx));
            self.form_body
                .update(cx, |s, cx| s.set_placeholder(b, window, cx));
            self.form_extra
                .update(cx, |s, cx| s.set_placeholder(c, window, cx));
        }
        self.intake.clear();
        self.new_agent_template = fuli_domain::DEFAULT_TEMPLATE_ID;
        self.active_modal = modal;
        cx.notify();
    }

    /// Add dropped or pasted items to the open dialog and fetch link titles in the
    /// background. Never blocks: a failed fetch just leaves the local label.
    fn add_intake(&mut self, items: Vec<intake::Intake>, cx: &mut Context<Self>) {
        for item in items {
            if self.intake.contains(&item) {
                continue;
            }
            if let (intake::Intake::Link(info), true) = (&item, self.status.data.fetch_link_titles)
            {
                let url = info.url.clone();
                cx.spawn(async move |this, cx| {
                    let fetch_url = url.clone();
                    let title = cx
                        .background_executor()
                        .spawn(
                            async move { intake::fetch_title(&fetch_url, Duration::from_secs(3)) },
                        )
                        .await;
                    if let Some(title) = title {
                        let _ = this.update(cx, |view, cx| {
                            view.intake_titles.insert(url, title);
                            cx.notify();
                        });
                    }
                })
                .detach();
            }
            self.intake.push(item);
        }
        cx.notify();
    }

    /// Files or folders dropped anywhere on the window: open the right dialog with
    /// them already filled in. A single folder on the Bots page starts a new Bot.
    fn handle_dropped_paths(
        &mut self,
        paths: &[std::path::PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // On the concierge, dropped files are attachments for the next message.
        if self.tab == NavTab::Roundtable
            && self.active_modal == ActiveModal::None
            && self.concierge_take_dropped(paths, cx)
        {
            return;
        }
        let items = intake::from_paths(paths.iter().map(|p| p.as_path()));
        if items.is_empty() {
            return;
        }
        let single_folder = items.len() == 1 && matches!(items[0], intake::Intake::Folder(_));
        if self.active_modal == ActiveModal::None {
            let target = if single_folder && self.tab == NavTab::Agents {
                ActiveModal::NewAgent
            } else {
                ActiveModal::NewKnowledge
            };
            self.open_modal(target, window, cx);
        }
        if self.active_modal == ActiveModal::NewAgent
            && let Some(intake::Intake::Folder(dir)) = items.first()
        {
            let dir = dir.display().to_string();
            let name = items[0].label();
            self.form_extra
                .update(cx, |s, cx| s.set_value(dir, window, cx));
            if self.form_title.read(cx).value().trim().is_empty() {
                self.form_title
                    .update(cx, |s, cx| s.set_value(name, window, cx));
            }
        }
        self.add_intake(items, cx);
    }

    /// Body text for a knowledge entry built from the dropped/pasted items.
    fn intake_body(&self) -> String {
        self.intake
            .iter()
            .map(|it| match it {
                intake::Intake::Link(l) => match self.intake_titles.get(&l.url) {
                    Some(t) => format!("{t}\n{}", l.url),
                    None => l.url.clone(),
                },
                intake::Intake::File(p) | intake::Intake::Folder(p) => p.display().to_string(),
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    fn intake_title(&self) -> Option<String> {
        let first = self.intake.first()?;
        Some(match first {
            intake::Intake::Link(l) => self
                .intake_titles
                .get(&l.url)
                .cloned()
                .unwrap_or_else(|| l.label()),
            other => other.label(),
        })
    }

    /// Drop zone + chips shown at the top of the "new" dialogs.
    fn render_intake_zone(&self, cx: &mut Context<Self>) -> AnyElement {
        let l = self.locale();
        let mut chips = div().flex().flex_wrap().gap(px(6.0));
        for (i, it) in self.intake.iter().enumerate() {
            let label = match it {
                intake::Intake::Link(link) => self
                    .intake_titles
                    .get(&link.url)
                    .cloned()
                    .unwrap_or_else(|| link.label()),
                other => other.label(),
            };
            chips = chips.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .h(px(26.0))
                    .pl(px(8.0))
                    .pr(px(2.0))
                    .rounded(layout::radius_pill())
                    .bg(colors::subtle())
                    .border_1()
                    .border_color(colors::border())
                    .child(fuli_icon(it.icon(), 13.0, colors::muted()))
                    .child(
                        div()
                            .max_w(px(260.0))
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_size(typography::meta_size())
                            .text_color(colors::ink())
                            .child(label),
                    )
                    .child(
                        top_icon_button(format!("intake-x-{i}"), "x", false).on_click(cx.listener(
                            move |this, _, _, cx| {
                                if i < this.intake.len() {
                                    this.intake.remove(i);
                                    cx.notify();
                                }
                            },
                        )),
                    ),
            );
        }
        let zone = div()
            .id("intake-drop")
            .w_full()
            .h(px(64.0))
            .rounded(layout::radius_control())
            .border_1()
            .border_dashed()
            .border_color(colors::control_border())
            .bg(colors::subtle())
            .drag_over::<ExternalPaths>(|s, _, _, _| {
                s.border_color(colors::gold()).bg(colors::gold_soft())
            })
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.handle_dropped_paths(paths.paths(), window, cx);
            }))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(10.0))
            .child(fuli_icon("download", 16.0, colors::muted()))
            .child(
                div()
                    .text_size(typography::control_size())
                    .text_color(colors::muted())
                    .child(l.s("intake.drop_hint")),
            )
            .child(
                ghost_button("intake-paste", l.s("intake.paste"), ControlSize::Sm).on_click(
                    cx.listener(|this, _, _, cx| {
                        let text = cx
                            .read_from_clipboard()
                            .and_then(|c| c.text())
                            .unwrap_or_default();
                        let items = intake::from_text(&text);
                        if items.is_empty() {
                            this.push_toast(
                                this.locale().s("intake.no_link"),
                                BadgeTone::Warning,
                                cx,
                            );
                        } else {
                            this.add_intake(items, cx);
                        }
                    }),
                ),
            );
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(zone)
            .children((!self.intake.is_empty()).then_some(chips))
            .into_any_element()
    }

    fn report_draft(&self, cx: &App) -> report::IssueDraft {
        let title = self.form_title.read(cx).value().trim().to_string();
        let summary = self.form_body.read(cx).value().trim().to_string();
        let log = self.form_extra.read(cx).value().trim().to_string();
        report::IssueDraft {
            title,
            summary,
            version: self.report_attach_version.then(report::app_version),
            os: self.report_attach_os.then(report::os_label),
            log: (self.report_attach_log && !log.is_empty()).then_some(log),
        }
    }

    fn submit_modal(&mut self, cx: &mut Context<Self>) {
        let title = self.form_title.read(cx).value().trim().to_string();
        let body = self.form_body.read(cx).value().trim().to_string();
        let extra = self.form_extra.read(cx).value().trim().to_string();

        match self.active_modal {
            ActiveModal::None => {}
            ActiveModal::RetireBot => {
                let Some(id) = self.retire_agent_id.clone() else {
                    return;
                };
                let keep: Vec<String> = self.retire_keep.iter().cloned().collect();
                match dispatch_ui_action(
                    &self.endpoint,
                    "retire_bot",
                    json!({ "agentId": id, "keepItemIds": keep }),
                ) {
                    Ok(val) => {
                        self.active_modal = ActiveModal::None;
                        self.retire_agent_id = None;
                        self.selected_agent_id = None;
                        let msg = self.locale().f("bots.retired", &[("n", &keep.len())]);
                        self.push_undo_toast(
                            msg,
                            "undo_retire_bot",
                            json!({ "undo": val["undo"] }),
                            cx,
                        );
                        self.refresh(cx);
                    }
                    Err(e) => self.push_toast(e, BadgeTone::Danger, cx),
                }
            }
            ActiveModal::ReportIssue => {
                let draft = self.report_draft(cx);
                if draft.title.is_empty() {
                    self.toast = Some((
                        self.locale().s("report.need_title").into(),
                        BadgeTone::Warning,
                    ));
                    cx.notify();
                    return;
                }
                // FULI sends nothing itself: the browser opens GitHub's new-issue page
                // with the text filled in, and the user publishes it.
                cx.open_url(&draft.issue_url());
                self.active_modal = ActiveModal::None;
                cx.notify();
            }
            ActiveModal::NewAgent => {
                if title.is_empty() {
                    self.toast = Some((
                        self.locale().s("modal.need_bot_name").into(),
                        BadgeTone::Warning,
                    ));
                    cx.notify();
                    return;
                }
                let mut payload = json!({
                    "name": title,
                    "description": body,
                    "replyLang": self.locale().code(),
                    "template": self.new_agent_template,
                });
                let extra = expand_home(&extra);
                if !extra.is_empty() {
                    if extra.contains("git@") || extra.contains("http") {
                        payload["gitRemote"] = json!(extra);
                    } else {
                        payload["dirPath"] = json!(extra);
                    }
                }
                self.active_modal = ActiveModal::None;
                if let Some(parent) = self.new_agent_parent.take() {
                    self.run_action(
                        "create_child_bot",
                        json!({
                            "parentId": parent,
                            "name": payload["name"],
                            "description": payload["description"],
                            "lifespan": fuli_domain::LIFESPAN_LONG,
                        }),
                        self.locale().s("modal.bot_created"),
                        cx,
                    );
                    return;
                }
                self.run_action(
                    "create_agent",
                    payload,
                    self.locale().s("modal.bot_created"),
                    cx,
                );
            }
            ActiveModal::NewKnowledge => {
                // Dropped/pasted items fill in whatever the user left blank.
                let title = if title.is_empty() {
                    self.intake_title().unwrap_or_default()
                } else {
                    title
                };
                let body = match (body.is_empty(), self.intake.is_empty()) {
                    (true, false) => self.intake_body(),
                    (false, false) => format!("{body}\n\n{}", self.intake_body()),
                    _ => body,
                };
                if title.is_empty() || body.is_empty() {
                    self.toast = Some((
                        self.locale().s("modal.need_title_body").into(),
                        BadgeTone::Warning,
                    ));
                    cx.notify();
                    return;
                }
                let Some(ref kb_id) = self.selected_kb_id else {
                    self.toast =
                        Some((self.locale().s("modal.need_kb").into(), BadgeTone::Warning));
                    cx.notify();
                    return;
                };
                let aliases: Vec<String> = extra
                    .split([',', '，'])
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .collect();
                let payload = json!({
                    "kbId": kb_id,
                    "title": title,
                    "body": body,
                    "aliases": aliases,
                    "itemType": "fact",
                    "lang": self.locale().code(),
                    "humanExplicit": true
                });
                self.active_modal = ActiveModal::None;
                self.run_action(
                    "create_kb_item",
                    payload,
                    self.locale().s("modal.knowledge_saved"),
                    cx,
                );
            }
            ActiveModal::NewRule => {
                if body.is_empty() {
                    self.toast = Some((
                        self.locale().s("modal.need_rule_content").into(),
                        BadgeTone::Warning,
                    ));
                    cx.notify();
                    return;
                }
                let pref_key = if title.is_empty() {
                    "custom.rule".to_string()
                } else {
                    title
                };
                let mut payload = json!({
                    "scopeKind": self.rule_scope.as_str(),
                    "constraintClass": self.rule_class.as_str(),
                    "prefKey": pref_key,
                    "content": body,
                    "rationale": extra,
                    "humanExplicit": true
                });
                if self.rule_scope == RuleScope::Agent {
                    let Some(ref aid) = self.selected_agent_id else {
                        self.toast = Some((
                            self.locale().s("modal.need_bot_for_rule").into(),
                            BadgeTone::Warning,
                        ));
                        cx.notify();
                        return;
                    };
                    payload["agentId"] = json!(aid);
                }
                self.active_modal = ActiveModal::None;
                self.run_action(
                    "create_rule",
                    payload,
                    self.locale().s("modal.rule_saved"),
                    cx,
                );
            }
            ActiveModal::AskRoundtable => {
                if title.is_empty() || body.is_empty() {
                    self.toast = Some((
                        self.locale().s("modal.need_client_question").into(),
                        BadgeTone::Warning,
                    ));
                    cx.notify();
                    return;
                }
                let target_session = if extra.is_empty() {
                    "default".to_string()
                } else {
                    extra
                };
                let payload = json!({
                    "agentId": self.selected_agent_id,
                    "toClient": title,
                    "toSessionId": target_session,
                    "question": body,
                    "attemptNativeWake": false
                });
                self.active_modal = ActiveModal::None;
                self.run_action(
                    "ask_agent",
                    payload,
                    self.locale().s("modal.question_sent"),
                    cx,
                );
            }
        }
    }

    fn switch_tab(&mut self, tab: NavTab, cx: &mut Context<Self>) {
        if tab == NavTab::RunLog {
            self.run_log = runlog::RunLogState::load(&self.endpoint);
        }
        self.tab = tab;
        if tab == NavTab::Agents {
            self.sync_kb_sources(cx);
        }
        self.toast = None;
        self.detail_item = None;
        cx.notify();
    }

    fn pending_total(&self) -> usize {
        let data = &self.status.data;
        data.rule_conflicts.len()
            + data.pending.proposed_items.len()
            + data.pending.pending_rules.len()
            + data.pending.proposed_workflows.len()
            + data.pending.stale_items.len()
    }

    // =========================================================================
    // View 1: Today (v0.27.16 Left Fixed Compounding Stage + Right Scroll Stream)
    // =========================================================================

    fn render_today(&self, cx: &mut Context<Self>) -> Div {
        let l = self.locale();
        let data = &self.status.data;
        let portfolio = &data.portfolio;

        let pending_total = self.pending_total();
        let confirmed_kb_count = data
            .kb_items
            .iter()
            .filter(|i| i.status == KbItemStatus::Confirmed)
            .count();
        let active_rules_count = data
            .rules
            .iter()
            .filter(|r| r.status == RuleStatus::Active)
            .count();
        let saved_total = (confirmed_kb_count + active_rules_count) as i64;

        // Build cumulative curve for the minimalist polyline (combines real weekly compounding with accumulated total)
        let mut trend_series = portfolio.weekly_compounding_series.clone();
        if trend_series.iter().all(|&v| v == 0) && saved_total > 0 {
            let n = trend_series.len().max(7);
            trend_series = (0..n)
                .map(|idx| {
                    if idx + 1 == n {
                        saved_total
                    } else if idx + 2 == n {
                        (saved_total * 4 / 5).max(1)
                    } else if idx + 3 == n {
                        (saved_total / 3).max(1)
                    } else {
                        (saved_total / 10).max(0)
                    }
                })
                .collect();
        }
        let trend_start = trend_series.first().copied().unwrap_or(0);
        let trend_end = trend_series.last().copied().unwrap_or(saved_total);

        let connected_clients = data.clients.iter().filter(|c| c.fuli_configured).count();

        let left_stage = div()
            .w(px(420.0))
            .flex_shrink_0()
            .min_h(px(0.0))
            .pb(px(DOCK_COLUMN_CLEARANCE))
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(
                section_card()
                    .flex_1()
                    .justify_between()
                    .child(section_header(
                        l.s("today.weekly_title"),
                        Some(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    ghost_button(
                                        "today-all-mem",
                                        l.s("today.details"),
                                        ControlSize::Sm,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.switch_tab(NavTab::Memory, cx);
                                        },
                                    )),
                                )
                                .into_any_element(),
                        ),
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(14.0))
                            .child(
                                div()
                                    .flex()
                                    .items_baseline()
                                    .gap(px(12.0))
                                    .child(
                                        div()
                                            .text_size(typography::headline_figure_size())
                                            .font_weight(typography::WEIGHT_STRONG)
                                            .text_color(colors::ink())
                                            .child(saved_total.to_string()),
                                    )
                                    .child(
                                        div()
                                            .text_size(typography::body_size())
                                            .text_color(colors::muted())
                                            .child(l.s("today.total_learned_unit")),
                                    ),
                            )
                            .child(sparkline_line(&trend_series, 152.0))
                            .child(
                                div()
                                    .text_size(typography::meta_size())
                                    .text_color(colors::muted())
                                    .child(l.f(
                                        "today.trend_line",
                                        &[
                                            ("weeks", &trend_series.len()),
                                            ("start", &trend_start),
                                            ("end", &trend_end),
                                            (
                                                "mib",
                                                &format!(
                                                    "{:.1}",
                                                    self.status.daemon_mem.working_set_mib()
                                                ),
                                            ),
                                        ],
                                    )),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .id("tile-jump-graph")
                                    .flex_1()
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.switch_tab(NavTab::Graph, cx);
                                    }))
                                    .child(stat_tile(
                                        portfolio.total_agents.to_string(),
                                        l.s("today.active_projects"),
                                        format!(
                                            "{} {} · {} ›",
                                            connected_clients,
                                            l.s("today.clients"),
                                            l.s("today.map")
                                        ),
                                    )),
                            )
                            .child(
                                div()
                                    .id("tile-jump-audit")
                                    .flex_1()
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.settings_sub = SettingsSubTab::Audit;
                                        this.switch_tab(NavTab::Settings, cx);
                                    }))
                                    .child(stat_tile(
                                        portfolio.compounding_events_count.to_string(),
                                        l.s("today.times_reused"),
                                        format!(
                                            "~{} {} ›",
                                            data.tokens_saved,
                                            l.s("today.tokens_saved")
                                        ),
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .id("tile-jump-memory")
                            .w_full()
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.switch_tab(NavTab::Memory, cx);
                            }))
                            .child(stat_tile(
                                pending_total.to_string(),
                                l.s("today.new_or_pending"),
                                if data.rule_conflicts.is_empty() {
                                    l.s("today.no_conflicts").into()
                                } else {
                                    format!(
                                        "{} {} ›",
                                        data.rule_conflicts.len(),
                                        l.s("today.conflicts_unit")
                                    )
                                },
                            )),
                    ),
            );

        let mut decisions_card = section_card().child(section_header(
            l.s("today.waiting"),
            Some(if pending_total == 0 {
                status_mark(
                    "today-waiting-mark",
                    StatusKind::Done,
                    l.s("today.all_clear"),
                )
            } else {
                status_badge(
                    format!("{pending_total}"),
                    if data.rule_conflicts.is_empty() {
                        BadgeTone::Warning
                    } else {
                        BadgeTone::Danger
                    },
                )
                .into_any_element()
            }),
        ));

        if pending_total == 0 {
            decisions_card = decisions_card.child(empty_state(
                l.s("today.all_clear"),
                l.s("today.all_clear_sub"),
            ));
        } else {
            for (idx, conflict) in data.rule_conflicts.iter().enumerate() {
                if let Some(card) = self.render_conflict_card("today", idx, conflict, cx) {
                    decisions_card = decisions_card.child(card);
                }
            }

            // Rows sit straight in the card, split by dividers (no box per row).
            let mut first_row = true;
            for (idx, rule) in data.pending.pending_rules.iter().enumerate() {
                let rid_ok = rule.id.clone();
                let rid_hard = rule.id.clone();
                let rid_no = rule.id.clone();
                if !std::mem::take(&mut first_row) {
                    decisions_card = decisions_card.child(divider());
                }
                decisions_card = decisions_card.child(
                    plain_row()
                        .child(
                            div()
                                .text_size(typography::body_size())
                                .font_weight(typography::WEIGHT_MEDIUM)
                                .child(rule.content.clone()),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    primary_button(
                                        format!("approve-rule-{idx}"),
                                        l.s("common.confirm"),
                                        ControlSize::Sm,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.run_action(
                                                "approve_rule",
                                                json!({ "id": rid_ok, "promote_to_hard": false }),
                                                this.locale().s("today.pref_applied"),
                                                cx,
                                            );
                                        },
                                    )),
                                )
                                .child(
                                    secondary_button(
                                        format!("hard-rule-{idx}"),
                                        l.s("common.make_hard_rule"),
                                        ControlSize::Sm,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.run_action(
                                                "approve_rule",
                                                json!({ "id": rid_hard, "promote_to_hard": true }),
                                                this.locale().s("today.promoted_hard"),
                                                cx,
                                            );
                                        },
                                    )),
                                )
                                .child(
                                    ghost_button(
                                        format!("drop-rule-{idx}"),
                                        l.s("common.dismiss"),
                                        ControlSize::Sm,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.run_action(
                                                "disable_rule",
                                                json!({ "id": rid_no }),
                                                this.locale().s("today.suggestion_ignored"),
                                                cx,
                                            );
                                        },
                                    )),
                                ),
                        ),
                );
            }

            for (idx, item) in data.pending.proposed_items.iter().enumerate() {
                let iid_ok = item.id.clone();
                let iid_no = item.id.clone();
                if !std::mem::take(&mut first_row) {
                    decisions_card = decisions_card.child(divider());
                }
                decisions_card = decisions_card.child(
                    plain_row()
                        .child(
                            div()
                                .text_size(typography::body_size())
                                .font_weight(typography::WEIGHT_MEDIUM)
                                .child(item.title.clone()),
                        )
                        .child(
                            div()
                                .text_size(typography::meta_size())
                                .text_color(colors::muted())
                                .child(item.body.chars().take(120).collect::<String>()),
                        )
                        .child(
                            div()
                                .flex()
                                .gap(px(8.0))
                                .child(
                                    primary_button(
                                        format!("confirm-kb-{idx}"),
                                        l.s("common.confirm"),
                                        ControlSize::Sm,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.run_action(
                                                "confirm_kb_item",
                                                json!({ "id": iid_ok }),
                                                this.locale().s("today.knowledge_confirmed"),
                                                cx,
                                            );
                                        },
                                    )),
                                )
                                .child(
                                    ghost_button(
                                        format!("drop-kb-{idx}"),
                                        l.s("common.dismiss"),
                                        ControlSize::Sm,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.run_action(
                                                "deprecate_kb_item",
                                                json!({ "id": iid_no }),
                                                this.locale().s("today.proposal_dropped"),
                                                cx,
                                            );
                                        },
                                    )),
                                ),
                        ),
                );
            }
        }

        let mut dreaming_card = section_card().child(section_header(
            l.s("today.tidy_title"),
            Some(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(fuli_loading_mark("today-dream-mark", LoadingSize::Inline))
                    .child(
                        secondary_button(
                            "btn-dreaming-run",
                            l.s("today.tidy_run"),
                            ControlSize::Sm,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.run_action(
                                "run_dreaming",
                                json!({}),
                                this.locale().s("common.tidy_done"),
                                cx,
                            );
                        })),
                    )
                    .into_any_element(),
            ),
        ));
        dreaming_card = dreaming_card.child(
            div()
                .text_size(typography::meta_size())
                .text_color(colors::muted())
                .child(format!(
                    "{}: {} · {}: {} · {}: {} · {}: {}",
                    l.s("today.scanned"),
                    data.dreaming.scanned_items,
                    l.s("today.duplicates"),
                    data.dreaming.duplicate_pairs_found,
                    l.s("today.stale"),
                    data.dreaming.stale_items_found,
                    l.s("today.promote"),
                    data.dreaming.promotion_candidates_found
                )),
        );
        for sug in &data.dreaming.suggestions {
            dreaming_card = dreaming_card.child(divider()).child(plain_note(
                sug.headline.clone(),
                format!("{} · {}", sug.detail, sug.action_hint),
                colors::gold(),
            ));
        }

        let mut portfolio_card = section_card().child(section_header(
            l.s("today.portfolio_title"),
            Some(
                status_badge(format!("{}d", portfolio.since_days), BadgeTone::Neutral)
                    .into_any_element(),
            ),
        ));
        if portfolio.recent_checkpoints.is_empty() {
            portfolio_card = portfolio_card.child(
                div()
                    .text_size(typography::meta_size())
                    .text_color(colors::muted())
                    .child(l.s("today.portfolio_empty")),
            );
        } else {
            for (idx, cp) in portfolio.recent_checkpoints.iter().enumerate() {
                if idx > 0 {
                    portfolio_card = portfolio_card.child(divider());
                }
                portfolio_card = portfolio_card.child(
                    plain_row().child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.0))
                            .child(fuli_avatar(
                                format!("today-cp-av-{idx}"),
                                &cp.agent_name,
                                AvatarSize::Md,
                                AvatarPresence::Working,
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_size(typography::control_size())
                                            .font_weight(typography::WEIGHT_MEDIUM)
                                            .child(format!(
                                                "{} · {}",
                                                cp.agent_name, cp.workstream_title
                                            )),
                                    )
                                    .child(
                                        div()
                                            .text_size(typography::meta_size())
                                            .text_color(colors::muted())
                                            .child(format!(
                                                "{} ({})",
                                                cp.current_state, cp.source_client
                                            )),
                                    ),
                            ),
                    ),
                );
            }
        }

        let right_stream = div()
            .w_full()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .gap(px(14.0))
            .pb(px(12.0))
            .child(apple_stagger_card(
                "today-card-0",
                0,
                decisions_card.into_any_element(),
            ))
            .child(apple_stagger_card(
                "today-card-1",
                1,
                dreaming_card.into_any_element(),
            ))
            .child(apple_stagger_card(
                "today-card-2",
                2,
                portfolio_card.into_any_element(),
            ));

        div()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .flex()
            .gap(px(18.0))
            .child(left_stage)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .flex()
                    .flex_col()
                    .child(scroll_area("today-right-scroll", right_stream)),
            )
    }

    fn render_conflict_card(
        &self,
        prefix: &str,
        idx: usize,
        conflict: &fuli_domain::RuleConflict,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if conflict.candidates.len() < 2 {
            return None;
        }
        let l = self.locale();
        let left_rule = conflict.candidates[0].clone();
        let right_rule = conflict.candidates[1].clone();
        let left_id = left_rule.id.clone();
        let right_id = right_rule.id.clone();
        let all_ids: Vec<String> = conflict.candidates.iter().map(|c| c.id.clone()).collect();
        let all_ids_r = all_ids.clone();

        let scope_label = |scope: RuleScope| match scope {
            RuleScope::PersonalGlobal => l.s("today.global_rule"),
            RuleScope::Agent => l.s("today.project_rule"),
        };

        let left_box = div()
            .id(format!("{prefix}-conflict-lbox-{idx}"))
            .w_full()
            .min_w(px(0.0))
            .px(px(14.0))
            .py(px(11.0))
            .rounded(layout::radius_control())
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .relative()
            .child(hover_fill(
                "hover",
                layout::radius_control(),
                colors::surface(),
            ))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(tag_chip(scope_label(left_rule.scope_kind))),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w(px(0.0))
                            .text_size(typography::control_size())
                            .text_color(colors::ink())
                            .child(left_rule.content),
                    ),
            )
            .child(
                secondary_button(
                    format!("{prefix}-conflict-l-{idx}"),
                    l.s("common.keep_this"),
                    ControlSize::Sm,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.run_action(
                        "resolve_conflict",
                        json!({ "winner_id": left_id, "loser_ids": all_ids }),
                        this.locale().s("today.conflict_resolved"),
                        cx,
                    );
                })),
            )
            .into_any_element();

        let right_box = div()
            .id(format!("{prefix}-conflict-rbox-{idx}"))
            .w_full()
            .min_w(px(0.0))
            .px(px(14.0))
            .py(px(11.0))
            .rounded(layout::radius_control())
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .relative()
            .child(hover_fill(
                "hover",
                layout::radius_control(),
                colors::surface(),
            ))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(tag_chip(scope_label(right_rule.scope_kind))),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w(px(0.0))
                            .text_size(typography::control_size())
                            .text_color(colors::ink())
                            .child(right_rule.content),
                    ),
            )
            .child(
                secondary_button(
                    format!("{prefix}-conflict-r-{idx}"),
                    l.s("common.keep_this"),
                    ControlSize::Sm,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.run_action(
                        "resolve_conflict",
                        json!({ "winner_id": right_id, "loser_ids": all_ids_r }),
                        this.locale().s("today.conflict_resolved"),
                        cx,
                    );
                })),
            )
            .into_any_element();

        Some(conflict_split_card(
            format!("{}: {}", l.s("today.rule_conflict"), conflict.pref_key),
            conflict.reason.clone(),
            left_box,
            right_box,
        ))
    }

    // =========================================================================
    // View 2: FULI Bot Unified Multi-Client Workbench
    // =========================================================================

    /// Point the knowledge-sources panel at the selected FULI Bot (no-op when unchanged).
    fn sync_kb_sources(&mut self, cx: &mut Context<Self>) {
        if self.kb_sources_agent == self.selected_agent_id {
            return;
        }
        self.kb_sources_agent = self.selected_agent_id.clone();
        let id = self.selected_agent_id.clone();
        let name = id
            .as_deref()
            .and_then(|id| self.status.data.agents.iter().find(|a| a.agent.id == id))
            .map(|a| a.agent.name.clone())
            .unwrap_or_default();
        self.kb_sources
            .update(cx, |panel, cx| panel.set_agent(id, &name, cx));
    }

    fn render_agents(&self, cx: &mut Context<Self>) -> Div {
        let l = self.locale();
        let data = &self.status.data;
        let selected_id = self
            .selected_agent_id
            .clone()
            .or_else(|| data.agents.first().map(|a| a.agent.id.clone()));

        let dragging = cx.has_active_drag();
        let all_ids: Vec<String> = data.agents.iter().map(|a| a.agent.id.clone()).collect();
        let mut list_items = div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            // Leaving the list clears the drop hint; releasing anywhere in it applies it.
            .on_drag_move(
                cx.listener(|this, ev: &DragMoveEvent<arrange::DraggedBot>, _, cx| {
                    if !ev.bounds.contains(&ev.event.position) && this.bot_drop.is_some() {
                        this.bot_drop = None;
                        cx.notify();
                    }
                }),
            )
            .on_drop(
                cx.listener(move |this, dragged: &arrange::DraggedBot, _, cx| {
                    let Some((target, zone)) = this.bot_drop.take() else {
                        return;
                    };
                    if zone == arrange::BotDrop::Merge {
                        this.merge_bots(&dragged.id, &target, cx);
                    } else if let Some(ids) =
                        arrange::reordered(&all_ids, &dragged.id, &target, zone)
                    {
                        this.reorder_bots(ids, cx);
                    }
                    cx.notify();
                }),
            );
        if data.agents.is_empty() {
            list_items = list_items.child(empty_state(l.s("bots.empty"), l.s("bots.empty_hint")));
        } else {
            // Child Bots sit right under their parent, indented.
            let known = |id: &str| data.agents.iter().any(|a| a.agent.id == id);
            let mut ordered: Vec<(&state::AgentCardData, usize)> = Vec::new();
            for top in data
                .agents
                .iter()
                .filter(|a| a.agent.parent_id.as_deref().is_none_or(|p| !known(p)))
            {
                ordered.push((top, 0));
                for c in data
                    .agents
                    .iter()
                    .filter(|a| a.agent.parent_id.as_deref() == Some(top.agent.id.as_str()))
                {
                    ordered.push((c, 1));
                    for g in data
                        .agents
                        .iter()
                        .filter(|a| a.agent.parent_id.as_deref() == Some(c.agent.id.as_str()))
                    {
                        ordered.push((g, 2));
                    }
                }
            }
            for (idx, (card, depth)) in ordered.into_iter().enumerate() {
                let aid = card.agent.id.clone();
                let is_sel = selected_id.as_deref() == Some(aid.as_str());
                let has_live_session = data
                    .sessions
                    .iter()
                    .any(|s| s.agent_id.as_deref() == Some(aid.as_str()));
                let presence = if has_live_session {
                    AvatarPresence::Online
                } else {
                    AvatarPresence::None
                };

                let drop_here = self
                    .bot_drop
                    .as_ref()
                    .filter(|(t, _)| dragging && *t == aid)
                    .map(|(_, z)| *z);
                let merge_here = drop_here == Some(arrange::BotDrop::Merge);
                // Rows sit straight in the list card: no outline at rest, selection is a
                // fill only. The clear border lets a drop target spring its ink edge in.
                let rest_bg = if is_sel {
                    colors::subtle()
                } else {
                    clear(colors::surface())
                };
                let rest_border = clear(colors::ink());
                let dragged_value = arrange::DraggedBot {
                    id: aid.clone(),
                    name: card.agent.name.clone(),
                };
                let target_id = aid.clone();
                // Only the merge hint shows here: the reply language is a setting, not a
                // label worth repeating on every row (Jevons 11-29).
                let trailing = merge_here
                    .then(|| {
                        status_badge(
                            l.f("arrange.merge_into", &[("name", &card.agent.name)]),
                            BadgeTone::Gold,
                        )
                    })
                    .or_else(|| {
                        card.agent
                            .is_temp()
                            .then(|| status_badge(l.s("graph.temp"), BadgeTone::Neutral))
                    });
                let row = div()
                    .id(format!("agent-row-{idx}"))
                    .ml(px(18.0 * depth as f32))
                    .min_w(px(0.0))
                    .px(px(12.0))
                    .py(px(10.0))
                    .rounded(layout::radius_control())
                    .border_1()
                    .border_color(rest_border)
                    .bg(rest_bg)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .cursor_pointer()
                    .relative()
                    .child(
                        hover_fill(
                            "hover",
                            layout::radius_control(),
                            if is_sel {
                                colors::hover()
                            } else {
                                colors::subtle()
                            },
                        )
                        .pressed(colors::hover()),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected_agent_id = Some(aid.clone());
                        this.sync_kb_sources(cx);
                        cx.notify();
                    }))
                    .child(fuli_avatar(
                        format!("bot-list-av-{idx}"),
                        &card.agent.name,
                        AvatarSize::Sm,
                        presence,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(typography::body_size())
                                    .font_weight(typography::WEIGHT_MEDIUM)
                                    .text_color(colors::ink())
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(card.agent.name.clone()),
                            )
                            .child(
                                div()
                                    .text_size(typography::meta_size())
                                    .text_color(colors::muted())
                                    .child(format!(
                                        "{} {} · {} {} · {} {}",
                                        card.bindings.len(),
                                        l.s("bots.bindings"),
                                        card.mounts.len(),
                                        l.s("bots.mounted"),
                                        card.authorized_kbs.len(),
                                        l.s("bots.kbs")
                                    )),
                            ),
                    )
                    .children(trailing)
                    .on_drag(dragged_value, |bot, _, _, cx| {
                        cx.new(|_| arrange::DragChip::bot(&bot.name))
                    })
                    .on_drag_move(cx.listener(
                        move |this, ev: &DragMoveEvent<arrange::DraggedBot>, _, cx| {
                            if !ev.bounds.contains(&ev.event.position) {
                                return;
                            }
                            let next = (ev.drag(cx).id != target_id).then(|| {
                                let rel =
                                    (ev.event.position.y - ev.bounds.top()) / ev.bounds.size.height;
                                (target_id.clone(), arrange::BotDrop::at(rel))
                            });
                            if this.bot_drop != next {
                                this.bot_drop = next;
                                cx.notify();
                            }
                        },
                    ));
                let mut slot = div().relative().flex().flex_col().child(drop_target(
                    format!("agent-drop-{idx}"),
                    row,
                    merge_here,
                    rest_bg,
                    rest_border,
                    px(12.0),
                ));
                match drop_here {
                    Some(arrange::BotDrop::Before) => slot = slot.child(drop_line().top(px(-5.0))),
                    Some(arrange::BotDrop::After) => {
                        slot = slot.child(drop_line().bottom(px(-5.0)))
                    }
                    _ => {}
                }
                list_items = list_items.child(slot);
            }
        }

        let list_card = section_card()
            .w(px(340.0))
            .flex_shrink_0()
            .min_h(px(0.0))
            // Ends above the dock; the detail column beside it runs to the bottom.
            .mb(px(DOCK_COLUMN_CLEARANCE))
            .child(section_header(
                l.s("bots.list_title"),
                Some(
                    primary_button("btn-new-agent", l.s("bots.new"), ControlSize::Sm)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_modal(ActiveModal::NewAgent, window, cx);
                        }))
                        .into_any_element(),
                ),
            ))
            .child(scroll_area("agents-list-scroll", list_items))
            // Dragging is invisible until tried: one faint line once there is something to drag.
            .children((data.agents.len() >= 2).then(|| {
                div()
                    .pt(px(6.0))
                    .text_size(typography::meta_size())
                    .text_color(colors::muted())
                    .child(l.s("arrange.hint"))
            }));

        let mut detail_col = div().flex().flex_col().gap(px(14.0)).pb(px(12.0));
        if let Some(ref sid) = selected_id
            && let Some(selected) = data.agents.iter().find(|a| &a.agent.id == sid)
        {
            let agent_sessions: Vec<_> = data
                .sessions
                .iter()
                .filter(|s| s.agent_id.as_deref() == Some(sid.as_str()))
                .collect();
            if let Some(fam) = self.render_bot_family(selected, cx) {
                detail_col = detail_col.child(fam);
            }
            let mut sessions_card = section_card().child(section_header(
                format!("{} · {}", selected.agent.name, l.s("bots.sessions_title")),
                Some(
                    status_badge(format!("{}", agent_sessions.len()), BadgeTone::Neutral)
                        .into_any_element(),
                ),
            ));
            if agent_sessions.is_empty() {
                sessions_card = sessions_card.child(
                    div()
                        .text_size(typography::meta_size())
                        .text_color(colors::muted())
                        .child(l.s("bots.sessions_hint")),
                );
            } else {
                for (idx, s) in agent_sessions.iter().enumerate() {
                    let sess_key = format!("{}:{}", s.client_id, s.session_id);
                    let resume_cmd = session_resume_command(&s.client_id, &s.session_id);
                    let is_copied = self.copied_session_key.as_deref() == Some(sess_key.as_str());
                    let sk_clone = sess_key.clone();
                    if idx > 0 {
                        sessions_card = sessions_card.child(divider());
                    }
                    sessions_card = sessions_card.child(
                        plain_row().child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(10.0))
                                .child(
                                    div()
                                        .flex_1()
                                        .flex()
                                        .flex_col()
                                        .gap(px(2.0))
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(6.0))
                                                .child(tag_chip(s.client_id.clone()))
                                                .child(
                                                    div()
                                                        .text_size(typography::control_size())
                                                        .font_weight(typography::WEIGHT_MEDIUM)
                                                        .child(s.session_id.clone()),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .text_size(typography::meta_size())
                                                .text_color(colors::muted())
                                                .child(s.cwd.clone()),
                                        ),
                                )
                                .child(with_tooltip(
                                    copy_icon_button(
                                        format!("copy-sess-{idx}"),
                                        is_copied,
                                        ControlSize::Sm,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                resume_cmd.clone(),
                                            ));
                                            this.copied_session_key = Some(sk_clone.clone());
                                            this.toast = Some((
                                                format!("Copied: {resume_cmd}"),
                                                BadgeTone::Success,
                                            ));
                                            cx.notify();
                                        },
                                    )),
                                    if is_copied {
                                        l.s("common.copied")
                                    } else {
                                        l.s("common.copy_resume")
                                    },
                                    None,
                                )),
                        ),
                    );
                }
            }

            let agent_ws: Vec<_> = data
                .workstreams
                .iter()
                .filter(|w| &w.agent_id == sid)
                .collect();
            let mut ws_card = section_card().child(section_header(
                l.s("bots.workstreams_title"),
                Some(
                    status_badge(format!("{}", agent_ws.len()), BadgeTone::Gold).into_any_element(),
                ),
            ));
            if agent_ws.is_empty() {
                ws_card = ws_card.child(empty_state(
                    l.s("bots.workstreams_empty"),
                    l.s("bots.workstreams_hint"),
                ));
            } else {
                for (ws_idx, ws) in agent_ws.iter().enumerate() {
                    let (st_label, kind) = match ws.status {
                        WorkstreamStatus::Active => (l.s("bots.active"), StatusKind::Running),
                        WorkstreamStatus::Paused => (l.s("bots.paused"), StatusKind::Paused),
                        WorkstreamStatus::Done => (l.s("bots.done"), StatusKind::Done),
                    };
                    if ws_idx > 0 {
                        ws_card = ws_card.child(divider());
                    }
                    ws_card = ws_card.child(
                        plain_row().child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .child(
                                            div()
                                                .text_size(typography::control_size())
                                                .font_weight(typography::WEIGHT_MEDIUM)
                                                .child(ws.title.clone()),
                                        )
                                        .child(
                                            div()
                                                .text_size(typography::meta_size())
                                                .text_color(colors::muted())
                                                .child(if ws.branch_name.is_empty() {
                                                    ws.updated_at.clone()
                                                } else {
                                                    format!(
                                                        "{} · {}",
                                                        ws.branch_name, ws.updated_at
                                                    )
                                                }),
                                        ),
                                )
                                .child(status_mark(format!("ws-mark-{ws_idx}"), kind, st_label)),
                        ),
                    );
                }
            }

            let agent_wfs: Vec<_> = data
                .workflows
                .iter()
                .filter(|w| &w.agent_id == sid)
                .collect();
            let mut wf_card = section_card().child(section_header(
                l.s("bots.workflows_title"),
                Some(
                    status_badge(format!("{}", agent_wfs.len()), BadgeTone::Neutral)
                        .into_any_element(),
                ),
            ));
            if agent_wfs.is_empty() {
                wf_card = wf_card.child(
                    div()
                        .text_size(typography::meta_size())
                        .text_color(colors::muted())
                        .child(l.s("bots.workflows_hint")),
                );
            } else {
                for (idx, wf) in agent_wfs.iter().enumerate() {
                    let wfid = wf.id.clone();
                    let right_el = if wf.status == WorkflowStatus::Proposed {
                        primary_button(
                            format!("wf-approve-{idx}"),
                            l.s("bots.enable"),
                            ControlSize::Sm,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.run_action(
                                "approve_workflow",
                                json!({ "id": wfid }),
                                this.locale().s("bots.workflow_enabled"),
                                cx,
                            );
                        }))
                        .into_any_element()
                    } else {
                        with_tooltip(
                            div()
                                .id(format!("wf-pass-{idx}"))
                                .flex()
                                .items_center()
                                .gap(px(4.0))
                                .text_size(typography::meta_size())
                                .font_weight(typography::WEIGHT_MEDIUM)
                                .text_color(colors::success())
                                .child(fuli_icon("circle-check", 14.0, colors::success()))
                                .child(format!("{}/{}", wf.pass_count, wf.run_count)),
                            l.f(
                                "bots.workflow_passes",
                                &[("pass", &wf.pass_count), ("runs", &wf.run_count)],
                            ),
                            None,
                        )
                    };
                    if idx > 0 {
                        wf_card = wf_card.child(divider());
                    }
                    wf_card = wf_card.child(
                        plain_row().child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .child(
                                            div()
                                                .text_size(typography::control_size())
                                                .font_weight(typography::WEIGHT_MEDIUM)
                                                .child(wf.title.clone()),
                                        )
                                        .child(
                                            div()
                                                .text_size(typography::meta_size())
                                                .text_color(colors::muted())
                                                .child(wf.summary.clone()),
                                        ),
                                )
                                .child(right_el),
                        ),
                    );
                }
            }

            detail_col = detail_col
                .child(sessions_card)
                .child(ws_card)
                .child(wf_card)
                .child(self.kb_sources.clone());
        } else {
            detail_col = detail_col.child(section_card().child(empty_state(
                l.s("bots.select_prompt"),
                l.s("bots.select_hint"),
            )));
        }

        div()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .gap(px(18.0))
            .child(list_card)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .flex()
                    .flex_col()
                    .child(apple_view_transition(
                        format!("agent-detail-{}", selected_id.as_deref().unwrap_or("none")),
                        scroll_area("agents-detail-scroll", detail_col).into_any_element(),
                    )),
            )
    }

    // =========================================================================
    // View 3: Memory (Knowledge + Rules)
    // =========================================================================

    fn render_memory(&self, cx: &mut Context<Self>) -> Div {
        let l = self.locale();
        let mem_idx = match self.memory_sub {
            MemorySubTab::Knowledge => 0,
            MemorySubTab::Rules => 1,
        };
        let top_bar = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.0))
            .child(spring_segmented_control(
                "mem-sub-spring",
                mem_idx,
                122.0,
                vec![
                    spring_segment_slot(
                        "mem-tab-kb",
                        l.s("memory.tab_knowledge"),
                        122.0,
                        self.memory_sub == MemorySubTab::Knowledge,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.memory_sub = MemorySubTab::Knowledge;
                        cx.notify();
                    }))
                    .into_any_element(),
                    spring_segment_slot(
                        "mem-tab-rules",
                        l.s("memory.tab_rules"),
                        122.0,
                        self.memory_sub == MemorySubTab::Rules,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.memory_sub = MemorySubTab::Rules;
                        cx.notify();
                    }))
                    .into_any_element(),
                ],
            ))
            .child(match self.memory_sub {
                MemorySubTab::Knowledge => primary_button(
                    "btn-add-kb-item",
                    l.s("memory.new_knowledge"),
                    ControlSize::Sm,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.open_modal(ActiveModal::NewKnowledge, window, cx);
                })),
                MemorySubTab::Rules => {
                    primary_button("btn-add-rule", l.s("rules.new"), ControlSize::Sm).on_click(
                        cx.listener(|this, _, window, cx| {
                            this.open_modal(ActiveModal::NewRule, window, cx);
                        }),
                    )
                }
            });

        let body = match self.memory_sub {
            MemorySubTab::Knowledge => self.render_memory_knowledge(cx),
            MemorySubTab::Rules => self.render_memory_rules(cx),
        };

        div()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(top_bar)
            .child(apple_view_transition(
                format!("mem-sub-{:?}", self.memory_sub),
                body.into_any_element(),
            ))
    }

    fn render_memory_knowledge(&self, cx: &mut Context<Self>) -> Div {
        let l = self.locale();
        let data = &self.status.data;
        let selected_kb = self
            .selected_kb_id
            .clone()
            .or_else(|| data.knowledge_bases.first().map(|k| k.id.clone()));

        let dragging = cx.has_active_drag();
        let mut kb_rows = div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .on_drag_move(cx.listener(
                |this, ev: &DragMoveEvent<arrange::DraggedKbItem>, _, cx| {
                    if !ev.bounds.contains(&ev.event.position) && this.kb_drop.is_some() {
                        this.kb_drop = None;
                        cx.notify();
                    }
                },
            ));
        for (idx, kb) in data.knowledge_bases.iter().enumerate() {
            let kid = kb.id.clone();
            let is_sel = selected_kb.as_deref() == Some(kid.as_str());
            let count = data.kb_items.iter().filter(|i| i.kb_id == kb.id).count();
            let row = flat_list_row(
                format!("kb-row-{idx}"),
                kb.name.clone(),
                format!("{count} {}", l.s("memory.items")),
                is_sel,
            )
            .on_click(cx.listener({
                let kid = kid.clone();
                move |this, _, _, cx| {
                    this.selected_kb_id = Some(kid.clone());
                    this.search_result = None;
                    cx.notify();
                }
            }));
            // Read-only libraries (company norms etc.) never take items.
            let row = if kb.read_only {
                row
            } else {
                let (hover_id, drop_id) = (kid.clone(), kid.clone());
                row.on_drag_move(cx.listener(
                    move |this, ev: &DragMoveEvent<arrange::DraggedKbItem>, _, cx| {
                        if !ev.bounds.contains(&ev.event.position) {
                            return;
                        }
                        let next = (ev.drag(cx).kb_id != hover_id).then(|| hover_id.clone());
                        if this.kb_drop != next {
                            this.kb_drop = next;
                            cx.notify();
                        }
                    },
                ))
                .on_drop(cx.listener(
                    move |this, item: &arrange::DraggedKbItem, _, cx| {
                        this.kb_drop = None;
                        if item.kb_id != drop_id {
                            this.move_item(&item.id, &drop_id, cx);
                        }
                        cx.notify();
                    },
                ))
            };
            let drop_here = dragging && self.kb_drop.as_deref() == Some(kid.as_str());
            kb_rows = kb_rows.child(drop_target(
                format!("kb-drop-{idx}"),
                row,
                drop_here,
                if is_sel {
                    colors::subtle()
                } else {
                    clear(colors::surface())
                },
                clear(colors::ink()),
                px(14.0),
            ));
        }

        if let Some(ref cur_kb) = selected_kb {
            let other_kbs: Vec<_> = data
                .knowledge_bases
                .iter()
                .filter(|k| &k.id != cur_kb)
                .collect();
            if !other_kbs.is_empty() {
                kb_rows = kb_rows.child(divider()).child(
                    div()
                        .text_size(typography::meta_size())
                        .font_weight(typography::WEIGHT_MEDIUM)
                        .text_color(colors::muted())
                        .child(l.s("memory.cross_kb_title")),
                );
                for (idx, target) in other_kbs.iter().enumerate() {
                    let is_linked = data.kb_links.iter().any(|lnk| {
                        &lnk.from_kb_id == cur_kb
                            && lnk.to_kb_id == target.id
                            && lnk.authority == LinkAuthority::HumanConfirmed
                    });
                    let from_id = cur_kb.clone();
                    let to_id = target.id.clone();
                    kb_rows = kb_rows.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .py(px(4.0))
                            .child(
                                div()
                                    .text_size(typography::control_size())
                                    .text_color(colors::ink())
                                    .child(target.name.clone()),
                            )
                            .child(toggle_switch(
                                format!("kb-link-sw-{idx}"),
                                is_linked,
                                cx.listener(move |this, next_checked: &bool, _, cx| {
                                    this.run_action(
                                        "toggle_kb_link",
                                        json!({
                                            "from_kb_id": from_id,
                                            "to_kb_id": to_id,
                                            "enable": *next_checked
                                        }),
                                        if *next_checked {
                                            this.locale().s("memory.link_enabled")
                                        } else {
                                            this.locale().s("memory.link_revoked")
                                        },
                                        cx,
                                    );
                                }),
                            )),
                    );
                }
            }
        }

        let kb_list_card = section_card()
            .w(px(310.0))
            .min_h(px(0.0))
            .mb(px(DOCK_COLUMN_CLEARANCE))
            .child(section_header(
                l.s("memory.kb_title"),
                Some(
                    status_badge(
                        format!("{}", data.knowledge_bases.len()),
                        BadgeTone::Neutral,
                    )
                    .into_any_element(),
                ),
            ))
            .child(scroll_area("kb-list-scroll", kb_rows));

        let search_extra = self.search_result.is_some().then(|| {
            with_tooltip(
                icon_button("btn-clear-search", "x", ControlSize::Md).on_click(cx.listener(
                    |this, _, window, cx| {
                        this.clear_search(window, cx);
                    },
                )),
                l.s("common.clear"),
                None,
            )
        });

        // Status filter pills when browsing
        let filter_row = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(
                segmented_tab(
                    "kbf-all",
                    l.s("memory.all"),
                    self.kb_filter == KbFilter::All,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.kb_filter = KbFilter::All;
                    cx.notify();
                })),
            )
            .child(
                segmented_tab(
                    "kbf-prop",
                    l.s("memory.proposals"),
                    self.kb_filter == KbFilter::Proposal,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.kb_filter = KbFilter::Proposal;
                    cx.notify();
                })),
            )
            .child(
                segmented_tab(
                    "kbf-conf",
                    l.s("memory.confirmed"),
                    self.kb_filter == KbFilter::Confirmed,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.kb_filter = KbFilter::Confirmed;
                    cx.notify();
                })),
            )
            .child(
                segmented_tab(
                    "kbf-dep",
                    l.s("memory.deprecated"),
                    self.kb_filter == KbFilter::Deprecated,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.kb_filter = KbFilter::Deprecated;
                    cx.notify();
                })),
            );

        let mut list_content = div().flex().flex_col().gap(px(10.0)).pb(px(12.0));

        if let Some(ref sr) = self.search_result {
            let shown = sr.budget.returned.to_string();
            let total = sr.budget.total_matched.to_string();
            let kbs = sr.authorized_kb_count.to_string();
            list_content = list_content.child(notice_banner(
                BadgeTone::Gold,
                l.f(
                    "memory.search_head",
                    &[
                        ("query", &sr.query),
                        ("shown", &shown),
                        ("total", &total),
                        ("kbs", &kbs),
                    ],
                ),
                if sr.budget.complete {
                    l.s("memory.results_complete")
                } else {
                    l.s("memory.results_trimmed")
                },
            ));
            if sr.hits.is_empty() {
                list_content = list_content.child(empty_state(
                    l.s("memory.search_empty"),
                    l.s("memory.search_empty_hint"),
                ));
            } else {
                for (idx, hit) in sr.hits.iter().enumerate() {
                    let hid = hit.id.clone();
                    if idx > 0 {
                        list_content = list_content.child(divider());
                    }
                    list_content = list_content.child(
                        plain_row()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .child(
                                                div()
                                                    .text_size(typography::body_size())
                                                    .font_weight(typography::WEIGHT_MEDIUM)
                                                    .child(hit.title.clone()),
                                            )
                                            .child(tag_chip(if hit.hop > 0 {
                                                l.f(
                                                    "memory.from_linked_kb",
                                                    &[("kb", &hit.kb_name)],
                                                )
                                            } else {
                                                hit.kb_name.clone()
                                            })),
                                    )
                                    .children(hit.needs_review.then(|| {
                                        status_mark(
                                            format!("hit-stale-{idx}"),
                                            StatusKind::Warning,
                                            l.s("memory.hit_may_be_stale"),
                                        )
                                    })),
                            )
                            .child(
                                div()
                                    .text_size(typography::meta_size())
                                    .text_color(colors::muted())
                                    .child(hit.body.chars().take(180).collect::<String>()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(tag_chip(hit.item_type.as_str().to_string()))
                                    .child(
                                        secondary_button(
                                            format!("hit-ver-{idx}"),
                                            l.s("common.versions"),
                                            ControlSize::Sm,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.open_item_drawer(&hid, cx);
                                            }),
                                        ),
                                    ),
                            ),
                    );
                }
            }
        } else {
            let filtered: Vec<_> = data
                .kb_items
                .iter()
                .filter(|i| selected_kb.as_deref().is_none_or(|k| i.kb_id == k))
                .filter(|i| match self.kb_filter {
                    KbFilter::All => true,
                    KbFilter::Proposal => i.status == KbItemStatus::Proposal,
                    KbFilter::Confirmed => i.status == KbItemStatus::Confirmed,
                    KbFilter::Deprecated => i.status == KbItemStatus::Deprecated,
                })
                .collect();
            if filtered.is_empty() {
                list_content = list_content.child(empty_state(
                    l.s("memory.view_empty"),
                    l.s("memory.view_empty_hint"),
                ));
            } else {
                for (idx, item) in filtered.iter().enumerate() {
                    let id_help = item.id.clone();
                    let id_stale = item.id.clone();
                    let id_ver = item.id.clone();
                    let (st_label, kind) = match (item.status, item.needs_review) {
                        (KbItemStatus::Deprecated, _) => {
                            (l.s("memory.deprecated"), StatusKind::Off)
                        }
                        (KbItemStatus::Proposal, _) => {
                            (l.s("memory.proposal"), StatusKind::Waiting)
                        }
                        (_, true) => (l.s("memory.needs_review"), StatusKind::Warning),
                        _ => (l.s("memory.confirmed"), StatusKind::Done),
                    };
                    let dragged_item = arrange::DraggedKbItem {
                        id: item.id.clone(),
                        title: item.title.clone(),
                        kb_id: item.kb_id.clone(),
                    };
                    if idx > 0 {
                        list_content = list_content.child(divider());
                    }
                    list_content = list_content.child(
                        plain_row()
                            .id(format!("kb-item-{idx}"))
                            // The whole row opens the item: full text, versions, actions.
                            .cursor_pointer()
                            .rounded(layout::radius_control())
                            .hover(|st| st.bg(colors::subtle()))
                            .on_click(cx.listener({
                                let id_open = item.id.clone();
                                move |this, _, _, cx| this.open_item_drawer(&id_open, cx)
                            }))
                            .on_drag(dragged_item, |it, _, _, cx| {
                                cx.new(|_| arrange::DragChip::item(&it.title))
                            })
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(typography::body_size())
                                            .font_weight(typography::WEIGHT_MEDIUM)
                                            .child(format!("{} (v{})", item.title, item.revision)),
                                    )
                                    .child(status_mark(format!("kb-mark-{idx}"), kind, st_label)),
                            )
                            .child(
                                div()
                                    .text_size(typography::meta_size())
                                    .text_color(colors::muted())
                                    .child(item.body.chars().take(160).collect::<String>()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(typography::meta_size())
                                            .text_color(colors::muted())
                                            .child(format!(
                                                "{} {} · {} {}",
                                                l.s("memory.reused"),
                                                item.reuse_count,
                                                l.s("memory.helpful"),
                                                item.helpful_count
                                            )),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .gap(px(6.0))
                                            .items_center()
                                            .child(with_tooltip(
                                                icon_button(
                                                    format!("kb-helpful-{idx}"),
                                                    "thumbs-up",
                                                    ControlSize::Sm,
                                                )
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.run_action(
                                                        "feedback_kb_item",
                                                        json!({ "id": id_help, "feedback": "helpful" }),
                                                        this.locale().s("memory.marked_helpful"),
                                                        cx,
                                                    );
                                                })),
                                                l.s("common.helpful"),
                                                None,
                                            ))
                                            .child(with_tooltip(
                                                icon_button(
                                                    format!("kb-stale-{idx}"),
                                                    "clock-alert",
                                                    ControlSize::Sm,
                                                )
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.run_action(
                                                        "feedback_kb_item",
                                                        json!({ "id": id_stale, "feedback": "stale" }),
                                                        this.locale().s("memory.marked_stale"),
                                                        cx,
                                                    );
                                                })),
                                                l.s("memory.mark_stale_tip"),
                                                None,
                                            ))
                                            .child(with_tooltip(
                                                icon_button(
                                                    format!("kb-open-{idx}"),
                                                    "chevron-right",
                                                    ControlSize::Sm,
                                                )
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.open_item_drawer(&id_ver, cx);
                                                })),
                                                l.s("memory.open_item"),
                                                None,
                                            )),
                                    ),
                            ),
                    );
                }
            }
        }

        let items_card = section_card()
            .flex_1()
            .min_h(px(0.0))
            .child(search_bar(
                &self.search_input,
                with_tooltip_key(
                    primary_icon_button("btn-run-search", "search", ControlSize::Md).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.execute_search(cx);
                        }),
                    ),
                    l.s("common.search"),
                    None,
                    Some("Enter".into()),
                ),
                search_extra,
            ))
            .child(filter_row)
            .child(scroll_area("kb-items-scroll", list_content));

        div()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .gap(px(18.0))
            .child(kb_list_card)
            .child(items_card)
    }

    fn render_memory_rules(&self, cx: &mut Context<Self>) -> Div {
        let l = self.locale();
        let data = &self.status.data;
        let personal: Vec<_> = data
            .rules
            .iter()
            .filter(|r| {
                r.scope_kind == RuleScope::PersonalGlobal && r.status != RuleStatus::Disabled
            })
            .collect();
        let project: Vec<_> = data
            .rules
            .iter()
            .filter(|r| r.scope_kind == RuleScope::Agent && r.status != RuleStatus::Disabled)
            .collect();

        let render_col = |title: &str,
                          subtitle: &str,
                          list: Vec<&fuli_domain::RuleOrPref>,
                          prefix: &str,
                          scroll_id: &str,
                          cx: &mut Context<Self>| {
            let mut rows = div().flex().flex_col().gap(px(8.0)).pb(px(12.0));
            if list.is_empty() {
                rows = rows.child(empty_state(l.s("rules.empty"), l.s("rules.empty_hint")));
            } else {
                for (idx, rule) in list.into_iter().enumerate() {
                    let rid = rule.id.clone();
                    let (badge, tone) = match rule.constraint_class {
                        ConstraintClass::HardRule => (l.s("rules.hard_rule"), BadgeTone::Danger),
                        ConstraintClass::Preference => (l.s("rules.preference"), BadgeTone::Gold),
                    };
                    let mut tags = div()
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap(px(6.0))
                        .child(status_badge(badge, tone))
                        .child(tag_chip(rule.pref_key.clone()));
                    for wk in &rule.applicability.work_kinds {
                        tags = tags.child(tag_chip(wk.clone()));
                    }
                    if idx > 0 {
                        rows = rows.child(divider());
                    }
                    rows = rows.child(
                        plain_row().child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(10.0))
                                .child(
                                    div()
                                        .flex_1()
                                        .flex()
                                        .flex_col()
                                        .gap(px(4.0))
                                        .child(tags)
                                        .child(
                                            div()
                                                .text_size(typography::body_size())
                                                .child(rule.content.clone()),
                                        ),
                                )
                                .child(
                                    secondary_button(
                                        format!("{prefix}-off-{idx}"),
                                        l.s("rules.undo"),
                                        ControlSize::Sm,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.run_action(
                                                "disable_rule",
                                                json!({ "id": rid }),
                                                this.locale().s("rules.undone"),
                                                cx,
                                            );
                                        },
                                    )),
                                ),
                        ),
                    );
                }
            }
            section_card()
                .flex_1()
                .min_h(px(0.0))
                .child(section_header(title.to_string(), None))
                .child(
                    div()
                        .text_size(typography::meta_size())
                        .text_color(colors::muted())
                        .child(subtitle.to_string()),
                )
                .child(scroll_area(scroll_id.to_string(), rows))
        };

        let mut container = div()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .gap(px(12.0));
        for (idx, conflict) in data.rule_conflicts.iter().take(2).enumerate() {
            if let Some(card) = self.render_conflict_card("rules", idx, conflict, cx) {
                container = container.child(card);
            }
        }
        container.child(
            div()
                .flex_1()
                .min_h(px(0.0))
                .flex()
                .gap(px(18.0))
                .child(render_col(
                    l.s("rules.global_title"),
                    l.s("rules.global_hint"),
                    personal,
                    "personal",
                    "rules-personal-scroll",
                    cx,
                ))
                .child(render_col(
                    l.s("rules.project_title"),
                    l.s("rules.project_hint"),
                    project,
                    "project",
                    "rules-project-scroll",
                    cx,
                )),
        )
    }

    // =========================================================================
    // View 4: Roundtable
    // =========================================================================

    fn render_roundtable(&self, cx: &mut Context<Self>) -> Div {
        let l = self.locale();
        let data = &self.status.data;
        let mut rows = div().flex().flex_col().gap(px(10.0)).pb(px(12.0));

        if data.roundtable.is_empty() {
            rows = rows.child(empty_state(
                l.s("roundtable.empty"),
                l.s("roundtable.empty_hint"),
            ));
        } else {
            for (ex_idx, ex) in data.roundtable.iter().enumerate() {
                let (st, kind) = match ex.wake_status {
                    WakeStatus::WokenReplied => (l.s("roundtable.replied"), StatusKind::Done),
                    WakeStatus::QueuedInbox => (l.s("roundtable.inbox"), StatusKind::Waiting),
                    WakeStatus::Failed => (l.s("roundtable.failed"), StatusKind::Failed),
                };
                if ex_idx > 0 {
                    rows = rows.child(divider());
                }
                rows = rows.child(
                    plain_row()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(typography::control_size())
                                        .font_weight(typography::WEIGHT_MEDIUM)
                                        .child(format!(
                                            "{} ({}) → {} ({})",
                                            ex.from_client,
                                            ex.from_session_id,
                                            ex.to_client,
                                            ex.to_session_id
                                        )),
                                )
                                .child(status_mark(format!("rt-mark-{ex_idx}"), kind, st)),
                        )
                        .child(
                            div()
                                .text_size(typography::body_size())
                                .child(format!("Q: {}", ex.question)),
                        )
                        .child(
                            div()
                                .text_size(typography::meta_size())
                                .text_color(colors::muted())
                                .child(match &ex.answer {
                                    Some(ans) => format!("A: {ans}"),
                                    None => l.s("roundtable.waiting").to_string(),
                                }),
                        ),
                );
            }
        }

        div().flex_1().min_h(px(0.0)).flex().child(
            section_card()
                .flex_1()
                .min_h(px(0.0))
                .child(section_header(
                    l.s("roundtable.title"),
                    Some(
                        primary_button(
                            "btn-rt-ask",
                            l.s("roundtable.ask_session"),
                            ControlSize::Sm,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_modal(ActiveModal::AskRoundtable, window, cx);
                        }))
                        .into_any_element(),
                    ),
                ))
                .child(scroll_area("roundtable-scroll", rows)),
        )
    }

    // =========================================================================
    // View 6: Settings (v0.27.16 Left Sidebar + Right Clean White Card + Audit)
    // =========================================================================

    fn render_settings(&self, cx: &mut Context<Self>) -> Div {
        let l = self.locale();
        let data = &self.status.data;
        let auto = data.autonomy_level;
        // Same basis as `fuli doctor`: private memory, not RSS / working set.
        let mem_ratio = (self.status.daemon_mem.private_mib() / 25.0) as f32;

        // Left fixed category sidebar (matching v0.27.16 screenshot, sitting cleanly above bottom-left Dock)
        let left_sidebar = div()
            .w(px(DOCK_OPEN_WIDTH))
            .min_h(px(0.0))
            .pb(px(DOCK_COLUMN_CLEARANCE))
            .flex()
            .flex_col()
            .justify_between()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .px(px(12.0))
                            .pb(px(4.0))
                            .text_size(typography::meta_size())
                            .font_weight(typography::WEIGHT_STRONG)
                            .text_color(colors::ink())
                            .child(l.s("settings.clients_capture")),
                    )
                    .child(
                        sidebar_nav_item(
                            "set-nav-clients",
                            l.s("settings.ai_clients"),
                            self.settings_sub == SettingsSubTab::Clients,
                            true,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.settings_sub = SettingsSubTab::Clients;
                            cx.notify();
                        })),
                    )
                    .child(
                        sidebar_nav_item(
                            "set-nav-general",
                            l.s("settings.autonomy_tidy"),
                            self.settings_sub == SettingsSubTab::General,
                            true,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.settings_sub = SettingsSubTab::General;
                            cx.notify();
                        })),
                    )
                    .child(
                        div()
                            .px(px(12.0))
                            .pt(px(12.0))
                            .pb(px(4.0))
                            .text_size(typography::meta_size())
                            .font_weight(typography::WEIGHT_STRONG)
                            .text_color(colors::ink())
                            .child(l.s("settings.transparency_system")),
                    )
                    .child(
                        sidebar_nav_item(
                            "set-nav-audit",
                            l.s("nav.inspector"),
                            self.settings_sub == SettingsSubTab::Audit,
                            true,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.settings_sub = SettingsSubTab::Audit;
                            cx.notify();
                        })),
                    )
                    .child(
                        sidebar_nav_item(
                            "set-nav-system",
                            l.s("settings.resources_backup"),
                            self.settings_sub == SettingsSubTab::System,
                            true,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.settings_sub = SettingsSubTab::System;
                            cx.notify();
                        })),
                    )
                    .child(
                        sidebar_nav_item(
                            "set-nav-models",
                            l.s("settings.search_models"),
                            self.settings_sub == SettingsSubTab::Models,
                            true,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.settings_sub = SettingsSubTab::Models;
                            this.models_panel.update(cx, |p, cx| p.reload(cx));
                            cx.notify();
                        })),
                    ),
            )
            .child(
                div()
                    .p(px(4.0))
                    .rounded(layout::radius_control())
                    .bg(colors::subtle())
                    .border_1()
                    .border_color(colors::border())
                    .flex()
                    .gap(px(4.0))
                    .child(
                        segmented_tab("set-lang-zh", "中文", l == Locale::ZhCn)
                            .flex_1()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.run_action(
                                    "set_locale",
                                    json!({ "locale": "zh-CN" }),
                                    Locale::ZhCn.s("settings.switched_zh"),
                                    cx,
                                );
                            })),
                    )
                    .child(
                        segmented_tab("set-lang-en", "EN", l == Locale::EnUs)
                            .flex_1()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.run_action(
                                    "set_locale",
                                    json!({ "locale": "en-US" }),
                                    Locale::EnUs.s("settings.switched_en"),
                                    cx,
                                );
                            })),
                    ),
            );

        // Right scrollable settings content card
        let right_content = match self.settings_sub {
            SettingsSubTab::Clients => {
                let mut card = section_card()
                    .child(section_header(
                        l.s("settings.connected_ai_clients"),
                        Some(
                            status_badge(l.s("settings.backup_badge"), BadgeTone::Neutral)
                                .into_any_element(),
                        ),
                    ))
                    .child(
                        div()
                            .text_size(typography::meta_size())
                            .text_color(colors::muted())
                            .child(l.s("settings.clients_hint")),
                    );

                for (idx, cl) in data.clients.iter().enumerate() {
                    let cid_on = cl.client.clone();
                    let cid_off = cl.client.clone();
                    let legacy_note = if cl.legacy_fuli_present {
                        format!(" · {}", l.s("settings.legacy_kept"))
                    } else {
                        String::new()
                    };
                    let status_sub = format!(
                        "{} · {} · {}{legacy_note}",
                        if cl.fuli_configured {
                            l.s("settings.connected")
                        } else if cl.config_dir_exists {
                            l.s("settings.client_detected")
                        } else {
                            l.s("settings.client_missing")
                        },
                        if cl.supports_hooks {
                            "Hook + MCP"
                        } else {
                            "MCP"
                        },
                        cl.config_path
                    );

                    card = card.child(setting_toggle_row(
                        format!("set-cl-sw-{idx}"),
                        cl.display_name.clone(),
                        status_sub,
                        cl.fuli_configured,
                        cx.listener(move |this, checked: &bool, _, cx| {
                            if *checked {
                                this.run_action(
                                    "setup_client",
                                    json!({ "client": cid_on }),
                                    this.locale().s("settings.client_added"),
                                    cx,
                                );
                            } else {
                                this.run_action(
                                    "remove_client",
                                    json!({ "client": cid_off }),
                                    this.locale().s("settings.client_removed"),
                                    cx,
                                );
                            }
                        }),
                    ));
                }
                // The concierge's one default client (projects keep their own last client).
                card = card
                    .child(divider())
                    .child(self.render_concierge_default_client(cx))
                    .child(divider())
                    .child(self.render_concierge_brain_setting(cx))
                    .child(divider())
                    .child(self.render_hook_scope_setting(cx));
                div()
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .pb(px(16.0))
                    .child(card)
            }
            SettingsSubTab::General => {
                let card = section_card()
                    .child(section_header(l.s("settings.autonomy_title"), None))
                    .child(
                        div()
                            .text_size(typography::meta_size())
                            .text_color(colors::muted())
                            .child(l.s("settings.autonomy_hint")),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(8.0))
                            .child(
                                segmented_tab(
                                    "auto-manual",
                                    l.s("settings.autonomy_manual"),
                                    auto == AutonomyLevel::Manual,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.run_action(
                                            "set_autonomy_level",
                                            json!({ "level": "manual" }),
                                            this.locale().s("settings.autonomy_set_manual"),
                                            cx,
                                        );
                                    },
                                )),
                            )
                            .child(
                                segmented_tab(
                                    "auto-assist",
                                    l.s("settings.autonomy_assist"),
                                    auto == AutonomyLevel::Assist,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.run_action(
                                            "set_autonomy_level",
                                            json!({ "level": "assist" }),
                                            this.locale().s("settings.autonomy_set_assist"),
                                            cx,
                                        );
                                    },
                                )),
                            )
                            .child(
                                segmented_tab(
                                    "auto-routine",
                                    l.s("settings.autonomy_auto"),
                                    auto == AutonomyLevel::AutoRoutine,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.run_action(
                                            "set_autonomy_level",
                                            json!({ "level": "auto_routine" }),
                                            this.locale().s("settings.autonomy_set_auto"),
                                            cx,
                                        );
                                    },
                                )),
                            ),
                    )
                    .child(divider())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_size(typography::body_size())
                                            .font_weight(typography::WEIGHT_MEDIUM)
                                            .child(l.s("settings.tidy_title")),
                                    )
                                    .child(
                                        div()
                                            .text_size(typography::meta_size())
                                            .text_color(colors::muted())
                                            .child(l.s("settings.tidy_hint")),
                                    ),
                            )
                            .child(
                                secondary_button(
                                    "set-run-dreaming",
                                    l.s("today.tidy_run"),
                                    ControlSize::Md,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.run_action(
                                            "run_dreaming",
                                            json!({}),
                                            this.locale().s("common.tidy_done"),
                                            cx,
                                        );
                                    },
                                )),
                            ),
                    );
                let extras = section_card()
                    .child(setting_toggle_row(
                        "set-link-titles",
                        l.s("settings.link_titles"),
                        l.s("settings.link_titles_hint"),
                        self.status.data.fetch_link_titles,
                        cx.listener(|this, v: &bool, _, cx| {
                            this.run_action(
                                "update_setting",
                                json!({ "key": "fetch_link_titles", "value": *v }),
                                this.locale().s("settings.setting_saved"),
                                cx,
                            );
                        }),
                    ))
                    .child(divider())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_size(typography::control_size())
                                            .font_weight(typography::WEIGHT_MEDIUM)
                                            .child(l.s("report.entry_title")),
                                    )
                                    .child(
                                        div()
                                            .text_size(typography::meta_size())
                                            .text_color(colors::muted())
                                            .child(l.s("report.entry_hint")),
                                    ),
                            )
                            .child(
                                secondary_button(
                                    "set-report",
                                    l.s("report.entry_button"),
                                    ControlSize::Md,
                                )
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.open_modal(ActiveModal::ReportIssue, window, cx);
                                    },
                                )),
                            ),
                    );
                div()
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .pb(px(16.0))
                    .child(card)
                    .child(extras)
            }
            SettingsSubTab::Models => div().pb(px(16.0)).child(self.models_panel.clone()),
            SettingsSubTab::Audit => {
                // Plain human language replacement for the old confusing "透视镜"
                let delivered_count = data
                    .deliveries
                    .iter()
                    .filter(|d| d.delivery_mode == DeliveryMode::Full)
                    .count();
                let dedup_count = data
                    .deliveries
                    .iter()
                    .filter(|d| d.delivery_mode == DeliveryMode::SkippedDedup)
                    .count();

                // The totals sit on the page, not inside the card, so no box holds a box.
                let totals = div()
                    .flex()
                    .gap(px(10.0))
                    .child(stat_tile(
                        delivered_count.to_string(),
                        l.s("settings.shared_count"),
                        l.s("settings.shared_count_sub"),
                    ))
                    .child(stat_tile(
                        dedup_count.to_string(),
                        l.s("settings.skipped_count"),
                        l.s("settings.skipped_count_sub"),
                    ))
                    .child(stat_tile(
                        format!("~{}", data.tokens_saved),
                        l.s("settings.saved_count"),
                        l.s("settings.saved_count_sub"),
                    ));
                let mut card = section_card()
                    .child(section_header(l.s("settings.shared_title"), None))
                    .child(
                        div()
                            .text_size(typography::meta_size())
                            .text_color(colors::muted())
                            .child(l.s("settings.shared_hint")),
                    );

                if data.deliveries.is_empty() {
                    card = card.child(empty_state(
                        l.s("settings.shared_empty"),
                        l.s("settings.shared_empty_hint"),
                    ));
                } else {
                    for (idx, rec) in data.deliveries.iter().enumerate() {
                        let (summary, tone) = match rec.delivery_mode {
                            DeliveryMode::Full => (
                                l.f(
                                    "settings.delivery_full",
                                    &[
                                        ("client", &rec.client_id),
                                        ("what", &l.s("settings.delivery_sent")),
                                        ("tokens", &rec.tokens_est),
                                    ],
                                ),
                                BadgeTone::Gold,
                            ),
                            DeliveryMode::SkippedDedup => (
                                l.f(
                                    "settings.delivery_skipped",
                                    &[
                                        ("client", &rec.client_id),
                                        ("what", &l.s("settings.delivery_dedup")),
                                        ("tokens", &rec.tokens_est),
                                    ],
                                ),
                                BadgeTone::Success,
                            ),
                            DeliveryMode::DeltaRemoved => (
                                format!("{} · {}", rec.client_id, l.s("settings.delivery_revoked")),
                                BadgeTone::Warning,
                            ),
                            DeliveryMode::TitleOnly => (
                                format!("{} · {}", rec.client_id, l.s("settings.delivery_titles")),
                                BadgeTone::Neutral,
                            ),
                            DeliveryMode::TruncatedBudget => (
                                format!("{} · {}", rec.client_id, l.s("settings.delivery_trimmed")),
                                BadgeTone::Neutral,
                            ),
                        };

                        if idx > 0 {
                            card = card.child(divider());
                        }
                        card = card.child(
                            plain_row().child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(10.0))
                                    .child(
                                        div()
                                            .flex_1()
                                            .flex()
                                            .flex_col()
                                            .gap(px(2.0))
                                            .child(
                                                div()
                                                    .text_size(typography::control_size())
                                                    .font_weight(typography::WEIGHT_MEDIUM)
                                                    .child(summary),
                                            )
                                            .child(
                                                div()
                                                    .text_size(typography::meta_size())
                                                    .text_color(colors::muted())
                                                    .child(rec.reason.clone()),
                                            ),
                                    )
                                    .child(status_badge(
                                        l.f("settings.turn", &[("n", &rec.turn_seq)]),
                                        tone,
                                    )),
                            ),
                        );
                    }
                }

                div()
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .pb(px(16.0))
                    .child(totals)
                    .child(card)
            }
            SettingsSubTab::System => {
                let brand_card = section_card().child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(14.0))
                                .child(fuli_app_icon(44.0))
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(4.0))
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(8.0))
                                                .child(fuli_wordmark_en(16.0))
                                                .child(fuli_wordmark_zh(16.0)),
                                        )
                                        .child(
                                            div()
                                                .text_size(typography::meta_size())
                                                .text_color(colors::muted())
                                                .child(l.s("app.tagline")),
                                        ),
                                ),
                        )
                        .child(fuli_loading(
                            "set-brand-load",
                            LoadingSize::Compact,
                            l.s("settings.engine_live"),
                        )),
                );

                let telemetry_card = section_card()
                    .child(section_header(l.s("settings.resources_title"), None))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex()
                                    .justify_between()
                                    .text_size(typography::meta_size())
                                    .text_color(colors::muted())
                                    .child(l.s("settings.daemon_ram"))
                                    .child(format!(
                                        "{:.2} / 25.0 MiB",
                                        self.status.daemon_mem.private_mib()
                                    )),
                            )
                            .child(progress_bar_animated(
                                "sys-ram-spring-bar",
                                mem_ratio,
                                if mem_ratio < 0.8 {
                                    colors::success()
                                } else {
                                    colors::warning()
                                },
                            )),
                    )
                    .child(kv_row(
                        "fuli-context",
                        if self.status.connected {
                            l.f(
                                "settings.daemon_memory",
                                &[
                                    (
                                        "working",
                                        &format!("{:.2}", self.status.daemon_mem.working_set_mib()),
                                    ),
                                    (
                                        "private",
                                        &format!("{:.2}", self.status.daemon_mem.private_mib()),
                                    ),
                                    ("pid", &self.status.daemon_pid.unwrap_or(0)),
                                ],
                            )
                        } else {
                            match &self.status.offline_error {
                                Some(err) => l.f("settings.daemon_offline", &[("err", err)]),
                                None => l.s("settings.daemon_bad_reply").to_string(),
                            }
                        },
                    ))
                    .child(kv_row(
                        "fuli-ui",
                        format!(
                            "{:.2} MiB ({} {}s -> exit 0)",
                            self.status.ui_mem.working_set_mib(),
                            l.s("settings.close_grace"),
                            self.close_grace_secs
                        ),
                    ))
                    .child(kv_row(
                        l.s("settings.vector_cache"),
                        if data.vector_cache.loaded {
                            format!(
                                "{} vectors ({} B)",
                                data.vector_cache.vector_count, data.vector_cache.approx_bytes
                            )
                        } else {
                            l.s("settings.vector_unloaded").into()
                        },
                    ))
                    .child(kv_row(
                        l.s("settings.ipc_uptime"),
                        format!(
                            "{:.2} ms · {}s",
                            self.status.ipc_rtt_ms, self.status.uptime_secs
                        ),
                    ))
                    .child(kv_row(
                        l.s("settings.database"),
                        self.status.db_path.clone(),
                    ))
                    .child(
                        div()
                            .pt(px(8.0))
                            .flex()
                            .flex_wrap()
                            .gap(px(8.0))
                            .child(
                                primary_button(
                                    "btn-export-json",
                                    l.s("settings.export_backup"),
                                    ControlSize::Md,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        match dispatch_ui_action(
                                            &this.endpoint,
                                            "export_to_file",
                                            json!({}),
                                        ) {
                                            Ok(val) => {
                                                let path =
                                                    val["path"].as_str().unwrap_or("").to_string();
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    path.clone(),
                                                ));
                                                this.toast = Some((
                                                    this.locale().f(
                                                        "settings.backup_exported",
                                                        &[("path", &path)],
                                                    ),
                                                    BadgeTone::Success,
                                                ));
                                            }
                                            Err(err) => {
                                                this.toast = Some((
                                                    this.locale().f(
                                                        "settings.export_failed",
                                                        &[("err", &err)],
                                                    ),
                                                    BadgeTone::Danger,
                                                ));
                                            }
                                        }
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                secondary_button(
                                    "btn-close-free",
                                    l.s("common.close_and_free"),
                                    ControlSize::Md,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        let _ = send_request(
                                            &this.endpoint,
                                            &IpcRequest::NotifyUiClosing { grace_secs: 0 },
                                        );
                                        cx.quit();
                                    },
                                )),
                            ),
                    );

                div()
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .pb(px(16.0))
                    .child(brand_card)
                    .child(telemetry_card)
                    .child(recall_card::render(l, &data.recall_stats))
            }
        };

        div()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .gap(px(18.0))
            .child(left_sidebar)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .flex()
                    .flex_col()
                    .child(apple_view_transition(
                        format!("settings-sub-{:?}", self.settings_sub),
                        scroll_area("settings-right-scroll", right_content).into_any_element(),
                    )),
            )
    }

    // =========================================================================
    // Overlays: Right Version-History Drawer & Centered Create Modals
    // =========================================================================

    fn render_detail_drawer(&self, detail: &ItemDetailData, cx: &mut Context<Self>) -> AnyElement {
        let l = self.locale();
        let item = &detail.item;
        let id_confirm = item.id.clone();
        let id_promote = item.id.clone();
        let id_dep = item.id.clone();
        let agent_for_promote = self.selected_agent_id.clone();

        let mut alias_row = div().flex().flex_wrap().gap(px(6.0));
        for a in &item.aliases {
            alias_row = alias_row.child(tag_chip(a.clone()));
        }

        let mut action_bar = div().flex().flex_wrap().gap(px(8.0));
        if item.status == KbItemStatus::Proposal {
            action_bar = action_bar.child(
                primary_button("dr-confirm", l.s("common.confirm"), ControlSize::Sm).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.run_action(
                            "confirm_kb_item",
                            json!({ "id": id_confirm }),
                            this.locale().s("drawer.confirmed"),
                            cx,
                        );
                        this.detail_item = None;
                    }),
                ),
            );
        }
        action_bar = action_bar
            .child(
                secondary_button("dr-promote", l.s("common.make_hard_rule"), ControlSize::Sm)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.run_action(
                            "promote_kb_to_hard_rule",
                            json!({ "id": id_promote, "agent_id": agent_for_promote }),
                            this.locale().s("drawer.promoted"),
                            cx,
                        );
                    })),
            )
            .child(
                danger_button("dr-deprecate", l.s("drawer.deprecate"), ControlSize::Sm).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.run_action(
                            "deprecate_kb_item",
                            json!({ "id": id_dep }),
                            this.locale().s("drawer.deprecated"),
                            cx,
                        );
                        this.detail_item = None;
                    }),
                ),
            );

        let mut content = div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(action_bar)
            .child(
                plain_row()
                    .child(
                        div()
                            .text_size(typography::control_size())
                            .font_weight(typography::WEIGHT_MEDIUM)
                            .child(l.s("drawer.current_content")),
                    )
                    .child(
                        div()
                            .text_size(typography::body_size())
                            .child(item.body.clone()),
                    )
                    .child(alias_row),
            )
            .child(
                div()
                    .text_size(typography::control_size())
                    .font_weight(typography::WEIGHT_STRONG)
                    .child(format!(
                        "{} ({})",
                        l.s("drawer.version_history"),
                        detail.versions.len()
                    )),
            );

        for ver in &detail.versions {
            content = content.child(divider()).child(plain_note(
                format!("v{} · {} ({})", ver.revision, ver.title, ver.created_at),
                format!("{} · {}", ver.body, ver.change_reason),
                if ver.revision == item.revision {
                    colors::success()
                } else {
                    colors::ink()
                },
            ));
        }

        detail_drawer(
            item.title.clone(),
            format!(
                "v{} · {} {} · {} {}",
                item.revision,
                l.s("drawer.reused"),
                item.reuse_count,
                l.s("drawer.helpful"),
                item.helpful_count
            ),
            secondary_button("drawer-close", l.s("common.close"), ControlSize::Sm)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.detail_item = None;
                    cx.notify();
                }))
                .into_any_element(),
            scroll_area("drawer-versions-scroll", content).into_any_element(),
        )
    }

    /// One row of icon cards for the built-in templates; one click picks, Blank by default.
    fn render_template_picker(&self, cx: &mut Context<Self>) -> AnyElement {
        let l = self.locale();
        let mut row = div().flex().flex_wrap().gap(px(8.0));
        for (idx, tpl) in fuli_domain::BOT_TEMPLATES.iter().enumerate() {
            let (icon, label) = match tpl.id {
                "coding" => ("code", l.s("template.coding")),
                "debugging" => ("bug", l.s("template.debugging")),
                "writing" => ("pen-line", l.s("template.writing")),
                "research" => ("telescope", l.s("template.research")),
                _ => ("square-dashed", l.s("template.blank")),
            };
            let id = tpl.id;
            let on = self.new_agent_template == id;
            row = row.child(
                div()
                    .id(("bot-template", idx))
                    .relative()
                    .w(px(88.0))
                    .py(px(10.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(6.0))
                    .rounded(layout::radius_control())
                    .border_1()
                    .border_color(if on { colors::ink() } else { colors::border() })
                    .bg(if on {
                        colors::surface()
                    } else {
                        colors::canvas()
                    })
                    .cursor_pointer()
                    .child(hover_fill(
                        "hover",
                        layout::radius_control(),
                        colors::hover(),
                    ))
                    .child(fuli_icon(
                        icon,
                        18.0,
                        if on { colors::ink() } else { colors::muted() },
                    ))
                    .child(
                        div()
                            .text_size(typography::meta_size())
                            .text_color(if on { colors::ink() } else { colors::muted() })
                            .child(label),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.new_agent_template = id;
                        cx.notify();
                    })),
            );
        }
        row.into_any_element()
    }

    /// Where this FULI Bot sits: its parent, its children, and for a temporary one the way to
    /// keep it or put it away.
    fn render_bot_family(
        &self,
        card: &state::AgentCardData,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let l = self.locale();
        let data = &self.status.data;
        let a = &card.agent;
        let parent = a
            .parent_id
            .as_deref()
            .and_then(|p| data.agents.iter().find(|x| x.agent.id == p));
        let children: Vec<&str> = data
            .agents
            .iter()
            .filter(|x| x.agent.parent_id.as_deref() == Some(a.id.as_str()))
            .map(|x| x.agent.name.as_str())
            .collect();
        // A Bot two levels down cannot have children of its own.
        let can_have_children = parent.is_none_or(|p| p.agent.parent_id.is_none());
        if parent.is_none() && children.is_empty() && !a.is_temp() && !can_have_children {
            return None;
        }
        let line = |label: &'static str, value: String| {
            div()
                .flex()
                .gap(px(8.0))
                .text_size(typography::body_size())
                .child(div().text_color(colors::muted()).child(label))
                .child(div().text_color(colors::ink()).child(value))
        };
        let mut card_el = section_card().child(section_header(
            l.s("bots.family"),
            a.is_temp()
                .then(|| status_badge(l.s("graph.temp"), BadgeTone::Neutral).into_any_element()),
        ));
        if let Some(p) = parent {
            card_el = card_el.child(line(l.s("bots.parent"), p.agent.name.clone()));
        }
        if !children.is_empty() {
            card_el = card_el.child(line(l.s("bots.children"), children.join("、")));
        }
        if data.idle_temp_bots.contains(&a.id) {
            card_el = card_el.child(
                div()
                    .text_size(typography::meta_size())
                    .text_color(colors::muted())
                    .child(l.s("bots.idle_hint")),
            );
        }
        // Clients connected for chosen projects only: switch this project on there.
        let selected_clients: Vec<&str> = ["claude-code", "codex", "cursor", "opencode"]
            .into_iter()
            .filter(|c| data.hook_scope.scopes.get(*c).map(String::as_str) == Some("selected"))
            .collect();
        if !selected_clients.is_empty() && parent.is_none() {
            let on = data.hook_scope.agents.contains(&a.id);
            let names = selected_clients
                .iter()
                .map(|c| crate::concierge::client_label(l, c).to_string())
                .collect::<Vec<_>>()
                .join(" / ");
            let aid = a.id.clone();
            card_el = card_el.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .pt(px(4.0))
                    .child(
                        div()
                            .text_size(typography::body_size())
                            .text_color(colors::ink())
                            .child(l.f("bots.hook_on", &[("clients", &names)])),
                    )
                    .child(
                        secondary_button(
                            "bot-hook-toggle",
                            if on { l.s("bots.hook_turn_off") } else { l.s("bots.hook_turn_on") },
                            ControlSize::Sm,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.run_action(
                                "set_hook_project",
                                json!({ "agentId": aid, "enabled": !on }),
                                this.locale().s("common.saved"),
                                cx,
                            );
                        })),
                    ),
            );
            card_el = card_el.child(
                div()
                    .text_size(typography::meta_size())
                    .text_color(colors::muted())
                    .child(if on { l.s("bots.hook_on_hint") } else { l.s("bots.hook_off_hint") }),
            );
        }
        if can_have_children && !a.is_temp() {
            let pid = a.id.clone();
            card_el = card_el.child(
                div().flex().pt(px(4.0)).child(
                    secondary_button("bot-new-child", l.s("bots.new_child"), ControlSize::Sm)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_modal(ActiveModal::NewAgent, window, cx);
                            this.new_agent_parent = Some(pid.clone());
                        })),
                ),
            );
        }
        if a.is_temp() {
            let id = a.id.clone();
            let id2 = a.id.clone();
            let kb = card
                .mounts
                .iter()
                .find(|m| m.mount_role == fuli_domain::MountRole::Primary)
                .map(|m| m.kb_id.clone())
                .unwrap_or_default();
            let mut actions = div().flex().gap(px(8.0)).pt(px(4.0)).child(
                secondary_button("bot-make-long", l.s("bots.make_long"), ControlSize::Sm).on_click(
                    cx.listener(move |this, _, _, cx| {
                        match dispatch_ui_action(
                            &this.endpoint,
                            "set_bot_parent",
                            json!({ "agentId": id, "lifespan": "long" }),
                        ) {
                            Ok(_) => this.refresh(cx),
                            Err(e) => this.push_toast(e, BadgeTone::Danger, cx),
                        }
                    }),
                ),
            );
            if parent.is_some() {
                actions = actions.child(
                    secondary_button("bot-retire", l.s("bots.retire"), ControlSize::Sm).on_click(
                        cx.listener(move |this, _, _, cx| {
                            // Everything is ticked to start with; untick what is not worth keeping.
                            this.retire_keep = this
                                .status
                                .data
                                .kb_items
                                .iter()
                                .filter(|i| i.kb_id == kb)
                                .map(|i| i.id.clone())
                                .collect();
                            this.retire_agent_id = Some(id2.clone());
                            this.active_modal = ActiveModal::RetireBot;
                            cx.notify();
                        }),
                    ),
                );
            }
            card_el = card_el.child(actions);
        }
        Some(card_el.into_any_element())
    }

    fn render_retire_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let l = self.locale();
        let data = &self.status.data;
        let Some(card) = self
            .retire_agent_id
            .as_deref()
            .and_then(|id| data.agents.iter().find(|a| a.agent.id == id))
        else {
            return div().into_any_element();
        };
        let parent = card
            .agent
            .parent_id
            .as_deref()
            .and_then(|p| data.agents.iter().find(|x| x.agent.id == p))
            .map(|p| p.agent.name.clone())
            .unwrap_or_default();
        let kb = card
            .mounts
            .iter()
            .find(|m| m.mount_role == fuli_domain::MountRole::Primary)
            .map(|m| m.kb_id.clone())
            .unwrap_or_default();
        let items: Vec<_> = data.kb_items.iter().filter(|i| i.kb_id == kb).collect();
        let mut body = div().flex().flex_col().gap(px(10.0)).child(
            div()
                .text_size(typography::body_size())
                .text_color(colors::muted())
                .child(l.f("modal.retire_hint", &[("parent", &parent)])),
        );
        if items.is_empty() {
            body = body.child(
                div()
                    .text_size(typography::body_size())
                    .text_color(colors::ink())
                    .child(l.s("modal.retire_empty")),
            );
        } else {
            let rows: Vec<AnyElement> = items
                .iter()
                .enumerate()
                .map(|(i, item)| {
                    let id = item.id.clone();
                    let view = cx.entity().downgrade();
                    fuli_ui_kit::checkbox_item(
                        format!("retire-item-{i}"),
                        item.title.clone(),
                        None,
                        self.retire_keep.contains(&item.id),
                        false,
                        move |checked, _, app| {
                            let id = id.clone();
                            let on = *checked;
                            let _ = view.update(app, |this, cx| {
                                if on {
                                    this.retire_keep.insert(id);
                                } else {
                                    this.retire_keep.remove(&id);
                                }
                                cx.notify();
                            });
                        },
                    )
                })
                .collect();
            body = body.child(fuli_ui_kit::dialog_scroll_body(
                "retire-items",
                320.0,
                div().child(fuli_ui_kit::checkbox_group(false, rows)),
            ));
        }
        body.into_any_element()
    }

    fn render_active_modal(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let l = self.locale();
        if self.active_modal == ActiveModal::None {
            return None;
        }

        let (title, subtitle, body) = match self.active_modal {
            ActiveModal::None => unreachable!(),
            ActiveModal::RetireBot => (
                l.s("modal.retire_title"),
                l.s("modal.retire_subtitle"),
                self.render_retire_body(cx),
            ),
            ActiveModal::NewAgent => (
                l.s("modal.bot_title"),
                l.s("modal.bot_subtitle"),
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(self.render_intake_zone(cx))
                    .child(form_field(
                        l.s("modal.bot_template"),
                        None,
                        self.render_template_picker(cx),
                    ))
                    .child(form_field(
                        l.s("modal.project_name"),
                        None,
                        text_input(&self.form_title, ControlSize::Md).into_any_element(),
                    ))
                    .child(form_field(
                        l.s("modal.short_description"),
                        None,
                        text_input(&self.form_body, ControlSize::Md).into_any_element(),
                    ))
                    .child(form_field(
                        l.s("modal.bot_dir"),
                        Some(
                            if cfg!(windows) {
                                "e.g. D:/workspace/my-app or git@github.com:user/repo.git"
                            } else {
                                "e.g. ~/workspace/my-app or git@github.com:user/repo.git"
                            }
                            .into(),
                        ),
                        text_input(&self.form_extra, ControlSize::Md).into_any_element(),
                    ))
                    .into_any_element(),
            ),
            ActiveModal::ReportIssue => {
                let draft = self.report_draft(cx);
                let check = |id: &'static str, label: &'static str, on: bool, which: u8| {
                    fuli_checkbox(
                        id,
                        label,
                        None,
                        if on {
                            CheckState::Checked
                        } else {
                            CheckState::Unchecked
                        },
                        false,
                        cx.listener(move |this, v: &bool, _, cx| {
                            match which {
                                0 => this.report_attach_version = *v,
                                1 => this.report_attach_os = *v,
                                _ => this.report_attach_log = *v,
                            }
                            cx.notify();
                        }),
                    )
                };
                (
                    l.s("report.dialog_title"),
                    l.s("report.dialog_subtitle"),
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(12.0))
                        .child(form_field(
                            l.s("report.field_title"),
                            None,
                            text_input(&self.form_title, ControlSize::Md).into_any_element(),
                        ))
                        .child(form_field(
                            l.s("report.field_summary"),
                            None,
                            text_input(&self.form_body, ControlSize::Md).into_any_element(),
                        ))
                        .child(form_field(
                            l.s("report.field_log"),
                            Some(l.s("report.log_redacted").into()),
                            text_input(&self.form_extra, ControlSize::Md).into_any_element(),
                        ))
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap(px(16.0))
                                .child(check(
                                    "rep-ver",
                                    l.s("report.attach_version"),
                                    self.report_attach_version,
                                    0,
                                ))
                                .child(check(
                                    "rep-os",
                                    l.s("report.attach_os"),
                                    self.report_attach_os,
                                    1,
                                ))
                                .child(check(
                                    "rep-log",
                                    l.s("report.attach_log"),
                                    self.report_attach_log,
                                    2,
                                )),
                        )
                        .child(form_field(
                            l.s("report.preview"),
                            Some(l.s("report.preview_hint").into()),
                            div()
                                .max_h(px(160.0))
                                .p(px(10.0))
                                .rounded(layout::radius_control())
                                .bg(colors::subtle())
                                .text_size(typography::meta_size())
                                .text_color(colors::ink())
                                .child(draft.body())
                                .into_any_element(),
                        ))
                        .into_any_element(),
                )
            }
            ActiveModal::NewKnowledge => (
                l.s("modal.knowledge_title"),
                l.s("modal.knowledge_subtitle"),
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(self.render_intake_zone(cx))
                    .child(form_field(
                        l.s("modal.title"),
                        None,
                        text_input(&self.form_title, ControlSize::Md).into_any_element(),
                    ))
                    .child(form_field(
                        l.s("modal.knowledge_body"),
                        None,
                        text_input(&self.form_body, ControlSize::Md).into_any_element(),
                    ))
                    .child(form_field(
                        l.s("modal.knowledge_aliases"),
                        Some(l.s("modal.knowledge_aliases_example").into()),
                        text_input(&self.form_extra, ControlSize::Md).into_any_element(),
                    ))
                    .into_any_element(),
            ),
            ActiveModal::NewRule => (
                l.s("modal.rule_title"),
                l.s("modal.rule_subtitle"),
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                segmented_tab(
                                    "m-scope-global",
                                    l.s("modal.scope_global"),
                                    self.rule_scope == RuleScope::PersonalGlobal,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.rule_scope = RuleScope::PersonalGlobal;
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                segmented_tab(
                                    "m-scope-agent",
                                    l.s("modal.scope_project"),
                                    self.rule_scope == RuleScope::Agent,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.rule_scope = RuleScope::Agent;
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                segmented_tab(
                                    "m-class-hard",
                                    l.s("modal.hard_rule"),
                                    self.rule_class == ConstraintClass::HardRule,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.rule_class = ConstraintClass::HardRule;
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                segmented_tab(
                                    "m-class-pref",
                                    l.s("modal.preference"),
                                    self.rule_class == ConstraintClass::Preference,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.rule_class = ConstraintClass::Preference;
                                        cx.notify();
                                    },
                                )),
                            ),
                    )
                    .child(form_field(
                        l.s("modal.rule_key"),
                        Some("e.g. ui.shadows / git.branch / reply.style".into()),
                        text_input(&self.form_title, ControlSize::Md).into_any_element(),
                    ))
                    .child(form_field(
                        l.s("modal.rule_content"),
                        None,
                        text_input(&self.form_body, ControlSize::Md).into_any_element(),
                    ))
                    .child(form_field(
                        l.s("modal.rule_reason"),
                        None,
                        text_input(&self.form_extra, ControlSize::Md).into_any_element(),
                    ))
                    .into_any_element(),
            ),
            ActiveModal::AskRoundtable => (
                l.s("modal.ask_title"),
                l.s("modal.ask_subtitle"),
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(form_field(
                        l.s("modal.target_client"),
                        Some("e.g. claude-code / codex / cursor".into()),
                        text_input(&self.form_title, ControlSize::Md).into_any_element(),
                    ))
                    .child(form_field(
                        l.s("modal.question"),
                        None,
                        text_input(&self.form_body, ControlSize::Md).into_any_element(),
                    ))
                    .child(form_field(
                        l.s("modal.target_session"),
                        Some(l.s("modal.target_session_hint").into()),
                        text_input(&self.form_extra, ControlSize::Md).into_any_element(),
                    ))
                    .into_any_element(),
            ),
        };

        let footer = div()
            .flex()
            .gap(px(8.0))
            .child(
                secondary_button("modal-cancel", l.s("common.cancel"), ControlSize::Md).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.active_modal = ActiveModal::None;
                        cx.notify();
                    }),
                ),
            )
            .child(
                primary_button(
                    "modal-submit",
                    if self.active_modal == ActiveModal::ReportIssue {
                        l.s("report.submit")
                    } else if self.active_modal == ActiveModal::RetireBot {
                        l.s("bots.retire_confirm")
                    } else {
                        l.s("common.save")
                    },
                    ControlSize::Md,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.submit_modal(cx);
                })),
            )
            .into_any_element();

        Some(modal_overlay(title, subtitle, body, footer))
    }
}

impl Render for FuliAppView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let l = self.locale();
        let pending_total = self.pending_total();

        let content = match self.tab {
            NavTab::Today => self.render_today(cx),
            NavTab::Agents => self.render_agents(cx),
            NavTab::Memory => self.render_memory(cx),
            NavTab::Graph => self.render_graph(cx),
            NavTab::Roundtable => self.render_concierge_or_inbox(cx),
            NavTab::Settings => self.render_settings(cx),
            NavTab::RunLog => self.render_run_log(cx),
        };

        let mut top_left_row = div()
            .flex()
            .items_center()
            .gap(px(16.0))
            .child(fuli_brand_lockup("v1.0.0-next", self.status.connected));

        if self.tab == NavTab::Settings {
            let set_idx = match self.settings_sub {
                SettingsSubTab::Clients | SettingsSubTab::General => 0,
                SettingsSubTab::Audit => 1,
                SettingsSubTab::System | SettingsSubTab::Models => 2,
            };
            top_left_row = top_left_row.child(spring_segmented_control(
                "settings-top-spring",
                set_idx,
                104.0,
                vec![
                    spring_segment_slot(
                        "top-sub-clients",
                        l.s("shell.clients"),
                        104.0,
                        self.settings_sub == SettingsSubTab::Clients,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.settings_sub = SettingsSubTab::Clients;
                        cx.notify();
                    }))
                    .into_any_element(),
                    spring_segment_slot(
                        "top-sub-audit",
                        l.s("nav.inspector"),
                        104.0,
                        self.settings_sub == SettingsSubTab::Audit,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.settings_sub = SettingsSubTab::Audit;
                        cx.notify();
                    }))
                    .into_any_element(),
                    spring_segment_slot(
                        "top-sub-sys",
                        l.s("shell.system"),
                        104.0,
                        self.settings_sub == SettingsSubTab::System,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.settings_sub = SettingsSubTab::System;
                        cx.notify();
                    }))
                    .into_any_element(),
                ],
            ));
        }

        let pill_text = if pending_total > 0 {
            l.f("shell.pending_count", &[("count", &pending_total)])
        } else {
            l.s("shell.all_clear").to_string()
        };

        let running_tasks = self.running_concierge_count();
        let mut top_right_row = div().flex().items_center().gap(px(8.0));
        if running_tasks > 0 {
            top_right_row = top_right_row.child(
                div()
                    .id("top-running-pill")
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .h(px(30.0))
                    .px(px(10.0))
                    .rounded(layout::radius_pill())
                    .bg(colors::surface())
                    .border_1()
                    .border_color(colors::gold())
                    .child(orb_mini_indicator("top-bar-orb", true))
                    .child(
                        div()
                            .text_size(typography::meta_size())
                            .font_weight(typography::WEIGHT_MEDIUM)
                            .text_color(colors::ink())
                            .child(l.f("shell.running_count", &[("count", &running_tasks)])),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.concierge_sub = ConciergeSubTab::Commander;
                        this.switch_tab(NavTab::Roundtable, cx);
                    })),
            );
        }

        let top_right =
            top_right_row
                .child(
                    status_pill_button("top-status-pill", pill_text, pending_total > 0).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.switch_tab(NavTab::Today, cx);
                        }),
                    ),
                )
                .child(with_tooltip(
                    top_icon_button("top-guide", "info", self.tour_step.is_some()).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.tour_step = if this.tour_step.is_some() {
                                None
                            } else {
                                Some(0)
                            };
                            cx.notify();
                        }),
                    ),
                    l.s("shell.guide"),
                    None,
                ))
                .child(with_tooltip(
                    top_icon_button(
                        "top-audit",
                        "zap",
                        self.tab == NavTab::Settings && self.settings_sub == SettingsSubTab::Audit,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.settings_sub = SettingsSubTab::Audit;
                        this.switch_tab(NavTab::Settings, cx);
                    })),
                    l.s("nav.inspector"),
                    None,
                ))
                .child(with_tooltip(
                    top_icon_button("top-runlog", "list-clock", self.tab == NavTab::RunLog)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.switch_tab(NavTab::RunLog, cx);
                        })),
                    l.s("runlog.title"),
                    None,
                ))
                .child(with_tooltip(
                    top_icon_button("top-refresh", "refresh-cw", false).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.refresh(cx);
                            let msg = this.locale().s("shell.refreshed");
                            this.push_toast(msg, BadgeTone::Success, cx);
                        },
                    )),
                    l.s("shell.refresh"),
                    None,
                ))
                .child(with_tooltip(
                    top_icon_button("top-settings", "settings", self.tab == NavTab::Settings)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.switch_tab(NavTab::Settings, cx);
                        })),
                    l.s("shell.settings"),
                    None,
                ))
                .into_any_element();

        let dock_idx = match self.tab {
            NavTab::Today => 0,
            NavTab::Agents => 1,
            NavTab::Memory => 2,
            NavTab::Graph => 3,
            NavTab::Roundtable => 4,
            NavTab::Settings => 0,
            NavTab::RunLog => 0,
        };
        // On 今天 the dock stays open; elsewhere it folds to the current page and opens
        // while the pointer is on it (web AppDock.vue, Jevons 11-01).
        let dock_folded = self.tab != NavTab::Today && !self.dock_open;
        let dock = spring_folding_dock(
            "app-dock-spring",
            dock_idx,
            vec![
                spring_dock_slot("dock-today", "sun", self.tab == NavTab::Today)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.switch_tab(NavTab::Today, cx);
                    }))
                    .into_any_element(),
                spring_dock_slot("dock-agents", "users", self.tab == NavTab::Agents)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.switch_tab(NavTab::Agents, cx);
                    }))
                    .into_any_element(),
                spring_dock_slot("dock-memory", "layers", self.tab == NavTab::Memory)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.switch_tab(NavTab::Memory, cx);
                    }))
                    .into_any_element(),
                spring_dock_slot("dock-graph", "network", self.tab == NavTab::Graph)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.switch_tab(NavTab::Graph, cx);
                    }))
                    .into_any_element(),
                spring_dock_slot("dock-roundtable", "orbit", self.tab == NavTab::Roundtable)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.switch_tab(NavTab::Roundtable, cx);
                    }))
                    .into_any_element(),
            ],
            dock_folded,
        );
        let dock = div()
            .id("app-dock-hover")
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                this.dock_hover_seq += 1;
                if *hovered {
                    this.dock_open = true;
                    cx.notify();
                    return;
                }
                // Fold only after the pointer has stayed away a moment, so crossing the
                // gap between the dock and the page doesn't snap it shut.
                let seq = this.dock_hover_seq;
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(DOCK_FOLD_DELAY_MS))
                        .await;
                    let _ = this.update(cx, |view, cx| {
                        if view.dock_hover_seq == seq && view.dock_open {
                            view.dock_open = false;
                            cx.notify();
                        }
                    });
                })
                .detach();
            }))
            .child(dock)
            .into_any_element();

        let mut root = fuli_shell_inset(
            top_left_row.into_any_element(),
            top_right,
            apple_view_transition(
                format!("nav-view-{:?}", self.tab),
                content.into_any_element(),
            ),
            dock,
            // Pages with a left column let the right side run past the dock; the graph
            // goes edge to edge and the dock floats over it (Jevons 11-29).
            match self.tab {
                NavTab::Today | NavTab::Agents | NavTab::Settings => ShellInset::Beside,
                NavTab::Memory if self.memory_sub == MemorySubTab::Knowledge => ShellInset::Beside,
                NavTab::Graph => ShellInset::Full,
                _ => ShellInset::Clear,
            },
        )
        // Drop files or folders anywhere on the window to add them.
        .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
            this.handle_dropped_paths(paths.paths(), window, cx);
        }));

        if let Some((ref msg, tone)) = self.toast {
            let undo_slot = self
                .toast_undo
                .as_ref()
                .filter(|(m, _, _)| m == msg)
                .map(|_| {
                    secondary_button("app-toast-undo", l.s("arrange.undo"), ControlSize::Sm)
                        .on_click(cx.listener(|this, _, _, cx| this.run_undo(cx)))
                        .into_any_element()
                });
            let auto_dur = if tone == BadgeTone::Danger {
                None
            } else if undo_slot.is_some() {
                Some(Duration::from_millis(UNDO_TOAST_MS))
            } else {
                Some(Duration::from_millis(3800))
            };
            root = root.child(floating_toast_overlay(
                format!("app-toast-{}", self.toast_seq),
                ToastPlacement::TopRight,
                tone,
                msg.clone(),
                None,
                auto_dur,
                undo_slot,
                Some(
                    top_icon_button("app-toast-close", "x", false)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.toast = None;
                            cx.notify();
                        }))
                        .into_any_element(),
                ),
            ));
        }

        if let Some(step) = self.tour_step {
            let (anchor, badge, title, desc) = match step {
                0 => (
                    TourAnchor::TopLeft,
                    l.s("tour.step1_title"),
                    l.s("tour.step1_heading"),
                    l.s("tour.step1_body"),
                ),
                1 => (
                    TourAnchor::BottomLeftAboveDock,
                    l.s("tour.step2_title"),
                    l.s("tour.step2_heading"),
                    l.s("tour.step2_body"),
                ),
                _ => (
                    TourAnchor::TopRight,
                    l.s("tour.step3_title"),
                    l.s("tour.step3_heading"),
                    l.s("tour.step3_body"),
                ),
            };
            let mut ctrls = div().flex().items_center().gap(px(6.0));
            if step > 0 {
                ctrls = ctrls.child(
                    ghost_button("app-tour-prev", l.s("tour.back"), ControlSize::Sm).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.tour_step = this.tour_step.map(|s| s.saturating_sub(1));
                            cx.notify();
                        }),
                    ),
                );
            } else {
                ctrls = ctrls.child(
                    ghost_button("app-tour-skip", l.s("tour.skip"), ControlSize::Sm).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.tour_step = None;
                            cx.notify();
                        }),
                    ),
                );
            }
            if step < 2 {
                ctrls = ctrls.child(
                    primary_button("app-tour-next", l.s("tour.next"), ControlSize::Sm).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.tour_step = Some(step + 1);
                            cx.notify();
                        }),
                    ),
                );
            } else {
                ctrls = ctrls.child(
                    primary_button("app-tour-done", l.s("tour.done"), ControlSize::Sm).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.tour_step = None;
                            cx.notify();
                        }),
                    ),
                );
            }

            root = root.child(guided_tour_popover(
                format!("app-tour-{step}"),
                anchor,
                step,
                3,
                badge,
                title,
                desc,
                ctrls.into_any_element(),
            ));
        }

        if let Some(ref detail) = self.detail_item {
            root = root.child(self.render_detail_drawer(detail, cx));
        }

        if let Some(modal) = self.render_active_modal(cx) {
            root = root.child(modal);
        }

        root
    }
}

struct UiArgs {
    endpoint: String,
    close_grace_secs: u64,
    auto_close_ms: Option<u64>,
}

fn parse_args() -> UiArgs {
    let mut ipc_name = None;
    let mut close_grace_secs = 30u64;
    let mut auto_close_ms = None;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--ipc-name" => ipc_name = args.next(),
            "--close-grace-secs" => {
                if let Some(raw) = args.next()
                    && let Ok(parsed) = raw.parse::<u64>()
                {
                    close_grace_secs = parsed;
                }
            }
            "--auto-close-ms" => {
                if let Some(raw) = args.next()
                    && let Ok(parsed) = raw.parse::<u64>()
                {
                    auto_close_ms = Some(parsed);
                }
            }
            _ => {}
        }
    }

    UiArgs {
        endpoint: resolve_ipc_name(ipc_name.as_deref()),
        close_grace_secs,
        auto_close_ms,
    }
}

fn main() {
    let args = parse_args();
    let endpoint = args.endpoint;
    let close_grace_secs = args.close_grace_secs;
    let auto_close_ms = args.auto_close_ms;

    gpui_kit::application()
        .with_assets(FuliAssets)
        .run(move |cx| {
            set_brand_dock_icon();
            gpui_kit::init(cx);
            apply_fuli_theme(cx);

            let close_endpoint = endpoint.clone();
            cx.on_window_closed(move |cx, _window_id| {
                if cx.windows().is_empty() {
                    let _ = send_request(
                        &close_endpoint,
                        &IpcRequest::NotifyUiClosing {
                            grace_secs: close_grace_secs,
                        },
                    );
                    if close_grace_secs == 0 {
                        cx.quit();
                    } else {
                        cx.spawn(async move |cx| {
                            cx.background_executor()
                                .timer(Duration::from_secs(close_grace_secs))
                                .await;
                            cx.update(|cx| {
                                if cx.windows().is_empty() {
                                    cx.quit();
                                }
                            });
                        })
                        .detach();
                    }
                }
            })
            .detach();

            let bounds = Bounds::centered(None, size(px(1180.0), px(780.0)), cx);
            let options = fuli_window_options(bounds, size(px(900.0), px(620.0)));

            let view_endpoint = endpoint.clone();
            let (window_handle, _view) = gpui_kit::open_window(options, cx, move |window, cx| {
                cx.new(|cx| FuliAppView::new(view_endpoint, close_grace_secs, window, cx))
            })
            .expect("failed to open FULI GPUI window");

            if let Some(delay_ms) = auto_close_ms {
                cx.spawn(async move |cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(delay_ms))
                        .await;
                    cx.update(|cx| {
                        let _ = window_handle.update(cx, |_, window, _| {
                            window.remove_window();
                        });
                    });
                })
                .detach();
            }
        });
}

#[cfg(test)]
mod expand_home_tests {
    use super::expand_home;

    #[test]
    fn expands_leading_tilde_only() {
        let home = std::env::var("HOME")
            .or_else(|_| std::env::var("USERPROFILE"))
            .unwrap();
        let home = home.trim_end_matches(['/', '\\']);
        assert_eq!(
            expand_home("~/workspace/app"),
            format!("{home}/workspace/app")
        );
        assert_eq!(expand_home("/abs/path"), "/abs/path");
        assert_eq!(
            expand_home("git@github.com:u/r.git"),
            "git@github.com:u/r.git"
        );
        assert_eq!(expand_home("a/~/b"), "a/~/b");
    }
}
