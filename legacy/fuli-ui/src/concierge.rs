//! FULI Concierge ("FULI 大管家"): one chat box for every project and every AI client.
//!
//! - Nothing to pick up front. While you type, the project is detected live and shown as a chip
//!   under the input (it springs in, and slides out / pops in when the detection changes). The
//!   client and whether to continue the last conversation are decided too, in plain words; each
//!   part opens a searchable dropdown (or a one-click toggle) to change it.
//! - On send the work starts right away in that client's CLI; the reply card shows "正在干活"
//!   with the client's live progress, then the answer rendered as Markdown.
//! - "接着这条说" puts one thread in focus: the rest of the chat fades back and the next message
//!   continues only that thread, until Esc or "退出".
//! - Select text in a reply and a small "引用" action appears next to it.
//! - Attach files and images with the paperclip, by pasting, or by dropping them on the window.
//! - Right column: what is running now, then every project's latest conversation.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use fuli_ui_kit::{
    AvatarPresence, AvatarSize, BadgeTone, CHAT_COLUMN_MAX_W, ControlSize, InputEvent, InputState,
    Locale, OrbState, PickerItem, RuntimeClient, RuntimeModel, StatusKind, attachment_chip,
    attention_cue, chat_bubble, client_badge, client_switch_marker, colors, composer_frame,
    copy_icon_button, detected_chip_swap, divider, empty_state, fly_in_from_composer, focus_frame,
    fuli_avatar, fuli_concierge_orb, fuli_icon, ghost_button, icon_button, layout, picker_chip,
    primary_button, runtime_picker, scroll_area, search_picker, section_header,
    selection_quote_action, send_disc, spring_entrance, spring_segment_slot,
    spring_segmented_control, status_mark, tag_chip, text_input, toolbar_icon, toolbar_pill,
    typography, with_tooltip, working_indicator,
};
use gpui_kit::base::TextSelection;
use gpui_kit::component::input::Input;
use gpui_kit::*;
use serde_json::{Value, json};

use crate::state::{
    AskData, ConciergeRoutePreviewData, ConciergeTaskData, dispatch_ui_action,
    session_resume_command,
};
use crate::{ConciergeSubTab, FuliAppView};

/// Clients the concierge can hand work to, in the order offered when nothing was used yet.
const CLIENTS: [&str; 6] = ["claude-code", "codex", "opencode", "cursor", "kiro", "pi"];
/// Wait this long after the last keystroke before detecting the project again.
const LIVE_PREVIEW_DELAY_MS: u64 = 220;

pub(crate) fn client_label(l: Locale, client: &str) -> &'static str {
    match client.to_lowercase().as_str() {
        "claude" | "claude-code" | "claude_code" => "Claude Code",
        "codex" => "Codex",
        "opencode" | "open-code" | "open_code" => "OpenCode",
        "cursor" | "cursor-agent" => "Cursor",
        "kiro" | "kiro-cli" => "Kiro",
        "pi" => "pi",
        "fuli-concierge" => l.s("concierge.fuli_concierge"),
        _ => l.s("concierge.ai_client"),
    }
}

/// `> ` quote lines for a quoted message (first 3 lines, 160 characters at most).
fn quote_block(text: &str) -> String {
    let short: String = text.chars().take(160).collect();
    short
        .lines()
        .filter(|l| !l.trim().is_empty())
        .take(3)
        .map(|l| format!("> {}", l.trim()))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Split a sent prompt back into (quoted text, own words).
fn split_quote(prompt: &str) -> (Option<String>, String) {
    let mut quoted = Vec::new();
    let mut rest = Vec::new();
    let mut in_quote = true;
    for line in prompt.lines() {
        if in_quote && let Some(q) = line.strip_prefix("> ") {
            quoted.push(q.to_string());
            continue;
        }
        in_quote = false;
        rest.push(line);
    }
    let own = rest.join("\n").trim().to_string();
    if quoted.is_empty() {
        (None, own)
    } else {
        (Some(quoted.join("\n")), own)
    }
}

/// The five states a reply card can be in, read from the task alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LiveStatus {
    Working,
    Done,
    /// It stopped and needs the person: a permission it lacked, or a message left for later.
    Blocked,
    Error,
}

pub(crate) fn live_status(task: &ConciergeTaskData) -> LiveStatus {
    // The client's own stream decides; older records fall back to the task status.
    match task.live.as_str() {
        "working" => return LiveStatus::Working,
        "blocked" => return LiveStatus::Blocked,
        "error" => return LiveStatus::Error,
        "done" if !task.blocked_actions.is_empty() => return LiveStatus::Blocked,
        "done" => return LiveStatus::Done,
        _ => {}
    }
    match task.status.as_str() {
        "running" | "queued" => LiveStatus::Working,
        "completed" if !task.blocked_actions.is_empty() => LiveStatus::Blocked,
        "completed" => LiveStatus::Done,
        "needs_attention" => LiveStatus::Blocked,
        _ => LiveStatus::Error,
    }
}

/// Whether `task` belongs to the thread of `focus`: the same conversation thread, which can
/// move between clients. Older records count as one thread when they share a conversation.
pub(crate) fn in_thread(task: &ConciergeTaskData, focus: &ConciergeTaskData) -> bool {
    if task.id == focus.id || task.thread_key() == focus.thread_key() {
        return true;
    }
    let real_session = |s: &str| !s.is_empty() && s != "*";
    task.agent_id.is_some()
        && task.agent_id == focus.agent_id
        && task.target_client == focus.target_client
        && real_session(&task.target_session_id)
        && task.target_session_id == focus.target_session_id
}

/// The client a thread runs in now: its newest turn that was not a one-off.
pub(crate) fn thread_client(tasks_newest_first: &[ConciergeTaskData], key: &str) -> Option<String> {
    let mut mine = tasks_newest_first.iter().filter(|t| t.thread_key() == key);
    let newest = mine.clone().next()?;
    Some(
        mine.find(|t| !t.one_off)
            .unwrap_or(newest)
            .target_client
            .clone(),
    )
}

/// The newest turn of a thread.
pub(crate) fn thread_latest<'a>(
    tasks_newest_first: &'a [ConciergeTaskData],
    key: &str,
) -> Option<&'a ConciergeTaskData> {
    tasks_newest_first.iter().find(|t| t.thread_key() == key)
}

/// A turn that moved its thread to another client, and from which one.
pub(crate) fn switched_from(task: &ConciergeTaskData) -> Option<&str> {
    (task.mode == "switch_client_handoff")
        .then_some(task.switched_from_client.as_deref())
        .flatten()
        .filter(|from| *from != task.target_client)
}

/// Clients ordered by most recent use in `sessions_newest_first`, then the rest.
pub(crate) fn clients_recent_first<'a>(
    sessions_newest_first: impl Iterator<Item = &'a str>,
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for c in sessions_newest_first {
        let c = if c == "claude" { "claude-code" } else { c };
        if CLIENTS.contains(&c) && !out.iter().any(|x| x == c) {
            out.push(c.to_string());
        }
    }
    for c in CLIENTS {
        if !out.iter().any(|x| x == c) {
            out.push(c.to_string());
        }
    }
    out
}

/// Which dropdown is open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ConciergePicker {
    Project,
    Client,
    /// "派错项目了": move an earlier message to another project.
    Correct(String),
    /// Settings: the default client.
    DefaultClient,
    /// A turn's client chip: switch that thread (by thread key) to another client.
    ThreadClient(String),
    /// The composer's client + model picker.
    Runtime,
}

/// Concierge chat state that lives on the window.
pub(crate) struct ConciergeUi {
    /// Last "where did I work on X" question and its candidate sessions.
    pub finder: Option<(String, Vec<crate::session_finder::SessionMatchData>)>,
    pub finder_seq: u64,
    pub picker: Option<ConciergePicker>,
    pub picker_input: Entity<InputState>,
    pub preview_epoch: u64,
    /// Person's override of the resume-or-new decision for the next send.
    pub session_choice: Option<&'static str>,
    pub chip_epoch: u64,
    pub chip_previous: Option<String>,
    /// Text selected in a reply: (task id, text, where the mouse let go).
    pub selection: Option<(String, String, Point<Pixels>)>,
    /// The turn just sent, whose marker flies in from the composer.
    pub just_sent: Option<String>,
    /// Files and images attached to the next send.
    pub attachments: Vec<String>,
    /// Typed answer for a client's question.
    pub answer_input: Entity<InputState>,
    /// Answers picked so far for a multi-question ask: (ask id, question id → answer).
    pub answers: Option<(String, std::collections::BTreeMap<String, String>)>,
    /// The client whose models the open picker shows (hovered in its rail).
    pub runtime_rail: Option<String>,
}

impl ConciergeUi {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<FuliAppView>, l: Locale) -> Self {
        let picker_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(l.s("concierge.picker_search")));
        let answer_input = cx
            .new(|cx| InputState::new(window, cx).placeholder(l.s("concierge.answer_placeholder")));
        Self {
            finder: None,
            finder_seq: 0,
            picker: None,
            picker_input,
            preview_epoch: 0,
            session_choice: None,
            chip_epoch: 0,
            chip_previous: None,
            selection: None,
            just_sent: None,
            attachments: Vec::new(),
            answer_input,
            answers: None,
            runtime_rail: None,
        }
    }
}

impl FuliAppView {
    /// Live detection while typing, and live filtering in the open dropdown.
    pub(crate) fn concierge_subscriptions(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Subscription> {
        let typing = cx.subscribe_in(
            &self.concierge_input,
            window,
            |this, _state, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.schedule_live_preview(LIVE_PREVIEW_DELAY_MS, cx);
                }
            },
        );
        let filter = cx.subscribe_in(
            &self.cz.picker_input,
            window,
            |_, _state, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            },
        );
        vec![typing, filter]
    }

    pub(crate) fn running_concierge_count(&self) -> usize {
        self.status
            .data
            .concierge_tasks
            .iter()
            .filter(|t| t.status == "running" || t.status == "queued")
            .count()
    }

    fn focus_task(&self) -> Option<&ConciergeTaskData> {
        let id = self.concierge_reply_to.as_deref()?;
        self.status.data.concierge_tasks.iter().find(|t| t.id == id)
    }

    /// What the next send carries: overrides, the focused thread, attachments.
    fn concierge_payload(&self, prompt: String) -> Value {
        let mut agent = self.concierge_override_agent_id.clone();
        let client = self.concierge_override_client.clone();
        let session = self.concierge_override_session_id.clone();
        let mut payload = json!({
            "prompt": prompt,
            "allow_write": self.concierge_allow_write,
            "attachments": self.cz.attachments,
        });
        // A focused thread continues the same conversation: the background service knows its
        // turns and picks the client and conversation (or hands over when the client changes).
        if let Some(t) = self.focus_task() {
            agent = agent.or_else(|| t.agent_id.clone());
            let tasks = &self.status.data.concierge_tasks;
            let key = t.thread_key().to_string();
            let latest = thread_latest(tasks, &key).unwrap_or(t);
            payload["thread_id"] = json!(key);
            payload["thread_hint"] = json!({
                "client": thread_client(tasks, &key),
                "last_client": latest.target_client,
                "session": latest.target_session_id,
            });
        }
        if let Some(a) = agent {
            payload["override_agent_id"] = json!(a);
        }
        if let Some(c) = client {
            payload["override_client"] = json!(c);
        }
        if let Some(s) = session {
            payload["override_session_id"] = json!(s);
        }
        if let Some(ref m) = self.concierge_override_mode {
            payload["override_mode"] = json!(m);
        }
        if let Some(ref m) = self.concierge_override_model {
            payload["model"] = json!(m);
        }
        if let Some(choice) = self.cz.session_choice {
            payload["session_choice"] = json!(choice);
        }
        payload
    }

    /// Detect project / client / conversation for what is typed, off the UI thread.
    pub(crate) fn schedule_live_preview(&mut self, delay_ms: u64, cx: &mut Context<Self>) {
        self.cz.preview_epoch += 1;
        let epoch = self.cz.preview_epoch;
        let prompt = self.concierge_input.read(cx).value().trim().to_string();
        if prompt.is_empty() {
            if self.concierge_preview.take().is_some() {
                self.cz.chip_previous = None;
                cx.notify();
            }
            return;
        }
        let payload = self.concierge_payload(prompt);
        let endpoint = self.endpoint.clone();
        cx.spawn(async move |this, cx| {
            if delay_ms > 0 {
                cx.background_executor()
                    .timer(Duration::from_millis(delay_ms))
                    .await;
            }
            let still_current = this
                .update(cx, |v, _| v.cz.preview_epoch == epoch)
                .unwrap_or(false);
            if !still_current {
                return;
            }
            let res = cx
                .background_executor()
                .spawn(async move { dispatch_ui_action(&endpoint, "concierge_preview", payload) })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.cz.preview_epoch != epoch {
                    return;
                }
                if let Ok(val) = res
                    && let Ok(p) = serde_json::from_value::<ConciergeRoutePreviewData>(val)
                {
                    view.apply_concierge_preview(p, cx);
                }
            });
        })
        .detach();
    }

    fn apply_concierge_preview(&mut self, p: ConciergeRoutePreviewData, cx: &mut Context<Self>) {
        let old = self
            .concierge_preview
            .as_ref()
            .map(|x| x.selected_agent_name.clone());
        if old.as_deref() != Some(p.selected_agent_name.as_str()) {
            self.cz.chip_previous = old;
            self.cz.chip_epoch += 1;
        }
        self.concierge_preview = Some(p);
        cx.notify();
    }

    pub(crate) fn request_concierge_preview(&mut self, cx: &mut Context<Self>) {
        self.schedule_live_preview(0, cx);
    }

    pub(crate) fn dispatch_concierge_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.concierge_input.read(cx).value().trim().to_string();
        if typed.is_empty() && self.cz.attachments.is_empty() {
            let msg = self.locale().s("concierge.need_request");
            self.push_toast(msg, BadgeTone::Warning, cx);
            return;
        }
        let prompt = match &self.concierge_quote {
            Some((_, quoted)) => format!("{}\n\n{typed}", quote_block(quoted)),
            None => typed,
        };
        // "之前我在哪做的 xxx": answer with the sessions it was probably in, no dispatch.
        if self.concierge_quote.is_none()
            && self.cz.attachments.is_empty()
            && let Ok(found) = dispatch_ui_action(
                &self.endpoint,
                "find_sessions_for_prompt",
                json!({ "prompt": prompt }),
            )
            && found["find"].as_bool().unwrap_or(false)
        {
            let matches = serde_json::from_value(found["matches"].clone()).unwrap_or_default();
            self.cz.finder_seq += 1;
            self.cz.finder = Some((prompt, matches));
            self.concierge_input
                .update(cx, |s, cx| s.set_value("", window, cx));
            cx.notify();
            return;
        }
        let mut payload = self.concierge_payload(prompt);
        payload["was_corrected"] = json!(self.concierge_was_corrected);

        match dispatch_ui_action(&self.endpoint, "concierge_dispatch", payload) {
            Ok(val) if val["needs_choice"].as_bool().unwrap_or(false) => {
                // Close call: show the choices under the input instead of guessing.
                if let Ok(p) =
                    serde_json::from_value::<ConciergeRoutePreviewData>(val["preview"].clone())
                {
                    self.apply_concierge_preview(p, cx);
                }
                let msg = self.locale().s("concierge.pick_project_first");
                self.push_toast(msg, BadgeTone::Warning, cx);
            }
            Ok(val) => {
                let is_async = val.get("async").and_then(Value::as_bool).unwrap_or(false);
                self.cz.just_sent = val["task"]["id"].as_str().map(ToOwned::to_owned);
                self.cz.preview_epoch += 1;
                self.concierge_input
                    .update(cx, |s, cx| s.set_value("", window, cx));
                self.concierge_preview = None;
                self.cz.chip_previous = None;
                self.concierge_override_agent_id = None;
                self.concierge_override_client = None;
                self.concierge_override_session_id = None;
                self.concierge_override_mode = None;
                self.concierge_allow_write = false;
                self.concierge_was_corrected = false;
                self.concierge_quote = None;
                self.cz.session_choice = None;
                self.cz.attachments.clear();
                // A focused thread stays in focus: the next message continues it too.
                self.refresh(cx);
                if is_async || self.running_concierge_count() > 0 {
                    self.ensure_concierge_polling(cx);
                }
            }
            Err(err) => {
                let msg = self
                    .locale()
                    .f("concierge.dispatch_failed", &[("err", &err)]);
                self.push_toast(msg, BadgeTone::Danger, cx);
            }
        }
    }

    pub(crate) fn sync_local_sessions_now(&mut self, cx: &mut Context<Self>) {
        match dispatch_ui_action(
            &self.endpoint,
            "sync_local_sessions",
            json!({ "limit": 40 }),
        ) {
            Ok(val) => {
                let scanned = val["scanned"].as_u64().unwrap_or(0);
                let imported = val["imported"].as_u64().unwrap_or(0);
                let matched = val["matched_bots"].as_u64().unwrap_or(0);
                self.refresh(cx);
                let msg = self.locale().f(
                    "concierge.sync_result",
                    &[
                        ("scanned", &scanned),
                        ("imported", &imported),
                        ("matched", &matched),
                    ],
                );
                self.push_toast(msg, BadgeTone::Success, cx);
            }
            Err(err) => {
                let msg = self.locale().f("concierge.sync_failed", &[("err", &err)]);
                self.push_toast(msg, BadgeTone::Danger, cx);
            }
        }
    }

    /// Refresh while anything runs (a task can take many minutes).
    pub(crate) fn ensure_concierge_polling(&mut self, cx: &mut Context<Self>) {
        if self.concierge_polling_active {
            return;
        }
        self.concierge_polling_active = true;
        cx.spawn(async move |this, cx| {
            // 30 minutes at most, the longest a task may run.
            for _ in 0..4000 {
                cx.background_executor()
                    .timer(Duration::from_millis(450))
                    .await;
                let keep_going = this
                    .update(cx, |view, cx| {
                        view.refresh(cx);
                        view.running_concierge_count() > 0
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
            let _ = this.update(cx, |view, _| {
                view.concierge_polling_active = false;
            });
        })
        .detach();
    }

    pub(crate) fn prefill_concierge_prompt(
        &mut self,
        prompt: &str,
        override_agent: Option<String>,
        override_client: Option<String>,
        override_session: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.concierge_override_agent_id = override_agent;
        self.concierge_override_client = override_client;
        self.concierge_override_session_id = override_session;
        self.concierge_override_mode = None;
        self.concierge_was_corrected = false;
        self.concierge_input
            .update(cx, |s, cx| s.set_value(prompt, window, cx));
        self.request_concierge_preview(cx);
    }

    /// Files dropped on the window while the concierge is open become attachments.
    /// Returns false when the drop is not for the concierge.
    pub(crate) fn concierge_take_dropped(
        &mut self,
        paths: &[PathBuf],
        cx: &mut Context<Self>,
    ) -> bool {
        if self.concierge_sub != ConciergeSubTab::Commander {
            return false;
        }
        let mut added = false;
        for p in paths.iter().filter(|p| p.is_file()) {
            let s = p.display().to_string();
            if !self.cz.attachments.contains(&s) {
                self.cz.attachments.push(s);
                added = true;
            }
        }
        if added {
            cx.notify();
        }
        added
    }

    fn attach_with_dialog(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                let _ = this.update(cx, |view, cx| {
                    view.concierge_take_dropped(&paths, cx);
                });
            }
        })
        .detach();
    }

    /// Paste: an image on the clipboard is saved under FULI's own data folder (never the
    /// project) and attached; anything else pastes into the input as usual.
    fn paste_image_attachment(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(item) = cx.read_from_clipboard() else {
            return false;
        };
        let Some(image) = item.entries().iter().find_map(|e| match e {
            ClipboardEntry::Image(img) => Some(img.clone()),
            _ => None,
        }) else {
            return false;
        };
        let dir = attachments_dir(&self.status.db_path);
        if std::fs::create_dir_all(&dir).is_err() {
            return false;
        }
        let ext = match image.format {
            ImageFormat::Png => "png",
            ImageFormat::Jpeg => "jpg",
            ImageFormat::Gif => "gif",
            ImageFormat::Webp => "webp",
            _ => "png",
        };
        let path = dir.join(format!("paste-{}.{ext}", image.id));
        if std::fs::write(&path, &image.bytes).is_err() {
            return false;
        }
        self.cz.attachments.push(path.display().to_string());
        cx.notify();
        true
    }

    pub(crate) fn render_concierge_or_inbox(&self, cx: &mut Context<Self>) -> Div {
        let l = self.locale();
        let unread_inbox = self
            .status
            .data
            .roundtable
            .iter()
            .filter(|e| e.wake_status == fuli_domain::WakeStatus::QueuedInbox)
            .count();

        let sub_idx = match self.concierge_sub {
            ConciergeSubTab::Commander => 0,
            ConciergeSubTab::Inbox => 1,
        };
        let inbox_label = if unread_inbox > 0 {
            l.f("concierge.inbox_unread", &[("count", &unread_inbox)])
        } else {
            l.s("concierge.roundtable_inbox").to_string()
        };

        let header_bar = div()
            .flex()
            .items_center()
            .justify_between()
            .mb(px(12.0))
            .child(spring_segmented_control(
                "concierge-sub-spring",
                sub_idx,
                132.0,
                vec![
                    spring_segment_slot(
                        "concierge-tab-main",
                        l.s("concierge.fuli_concierge"),
                        132.0,
                        self.concierge_sub == ConciergeSubTab::Commander,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.concierge_sub = ConciergeSubTab::Commander;
                        cx.notify();
                    }))
                    .into_any_element(),
                    spring_segment_slot(
                        "concierge-tab-inbox",
                        inbox_label,
                        132.0,
                        self.concierge_sub == ConciergeSubTab::Inbox,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.concierge_sub = ConciergeSubTab::Inbox;
                        cx.notify();
                    }))
                    .into_any_element(),
                ],
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(tag_chip(format!(
                        "{} {}",
                        self.status.data.bot_session_ledgers.len(),
                        l.s("concierge.bots_unit")
                    )))
                    .child(tag_chip(format!(
                        "{} {}",
                        self.status.data.sessions.len(),
                        l.s("concierge.sessions_unit")
                    ))),
            );

        if self.concierge_sub == ConciergeSubTab::Inbox {
            return div()
                .flex_1()
                .min_h(px(0.0))
                .flex()
                .flex_col()
                .child(header_bar)
                .child(self.render_roundtable(cx));
        }

        div()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .child(header_bar)
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .flex()
                    .gap(px(16.0))
                    .child(self.render_concierge_main_stage(cx))
                    .child(self.render_concierge_task_sidebar(cx)),
            )
    }

    pub(crate) fn set_concierge_client(&mut self, client: &str, cx: &mut Context<Self>) {
        let msg = self.locale().s("settings.setting_saved");
        self.run_action(
            "update_setting",
            json!({ "key": "concierge_client", "value": client }),
            msg,
            cx,
        );
    }

    fn open_picker(&mut self, which: ConciergePicker, window: &mut Window, cx: &mut Context<Self>) {
        if self.cz.picker.as_ref() == Some(&which) {
            self.cz.picker = None;
        } else {
            self.cz.picker = Some(which);
            self.cz.picker_input.update(cx, |s, cx| {
                s.set_value("", window, cx);
                s.focus(window, cx);
            });
        }
        cx.notify();
    }

    /// Projects for the dropdown, most recently active first.
    fn project_items(&self) -> Vec<PickerItem> {
        let l = self.locale();
        self.status
            .data
            .bot_session_ledgers
            .iter()
            .map(|b| {
                let detail = match &b.latest_session {
                    Some(s) => format!("{} · {}", client_label(l, &s.client_id), s.summary),
                    None => l.s("concierge.no_sessions_yet").to_string(),
                };
                PickerItem::new(b.agent_id.clone(), b.agent_name.clone()).detail(detail)
            })
            .collect()
    }

    /// Clients for the dropdown, most recently used first; not-installed ones greyed out.
    fn client_items(&self) -> Vec<PickerItem> {
        let l = self.locale();
        let data = &self.status.data;
        let mut sessions: Vec<_> = data.sessions.iter().collect();
        sessions.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        clients_recent_first(sessions.iter().map(|s| s.client_id.as_str()))
            .into_iter()
            .map(|c| {
                let installed = data
                    .concierge_clients
                    .iter()
                    .find(|o| o.id == c)
                    .map(|o| o.installed)
                    .unwrap_or_else(|| {
                        data.clients
                            .iter()
                            .any(|s| s.client == c && s.cli_available)
                    });
                let item = PickerItem::new(c.clone(), client_label(l, &c));
                if installed {
                    item
                } else {
                    item.detail(l.s("concierge.cli_absent"))
                }
            })
            .collect()
    }

    fn render_picker(
        &self,
        which: ConciergePicker,
        trigger: AnyElement,
        selected: Option<&str>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let l = self.locale();
        let items = match which {
            ConciergePicker::Client
            | ConciergePicker::DefaultClient
            | ConciergePicker::ThreadClient(_) => self.client_items(),
            _ => self.project_items(),
        };
        let open = self.cz.picker.as_ref() == Some(&which);
        let view = cx.entity().downgrade();
        let picked = which.clone();
        let on_pick: fuli_ui_kit::PickHandler = Rc::new(move |id, window, cx| {
            let id = id.to_string();
            let which = picked.clone();
            let _ = view.update(cx, |this, cx| this.on_picked(which, id, window, cx));
        });
        let view = cx.entity().downgrade();
        let on_dismiss: fuli_ui_kit::DismissHandler = Rc::new(move |_, cx| {
            let _ = view.update(cx, |this, cx| {
                this.cz.picker = None;
                cx.notify();
            });
        });
        search_picker(
            format!("picker-{which:?}"),
            trigger,
            open,
            &self.cz.picker_input,
            &items,
            selected,
            l.s("concierge.picker_empty"),
            on_pick,
            on_dismiss,
            cx,
        )
    }

    fn on_picked(
        &mut self,
        which: ConciergePicker,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cz.picker = None;
        match which {
            ConciergePicker::Project => {
                let auto = self
                    .concierge_preview
                    .as_ref()
                    .and_then(|p| p.selected_agent_id.clone());
                let close_call = self
                    .concierge_preview
                    .as_ref()
                    .is_some_and(|p| p.needs_choice);
                if close_call || auto.as_deref() != Some(id.as_str()) {
                    // Remembered on send, so the same kind of message goes there next time.
                    self.concierge_was_corrected = true;
                }
                self.concierge_override_agent_id = Some(id);
                self.concierge_override_session_id = None;
                self.request_concierge_preview(cx);
            }
            ConciergePicker::Client => {
                self.concierge_override_client = Some(id);
                self.concierge_override_session_id = None;
                self.concierge_override_mode = None;
                self.request_concierge_preview(cx);
            }
            ConciergePicker::DefaultClient => self.set_concierge_client(&id, cx),
            // Handled by `on_runtime_picked`, which knows the model too.
            ConciergePicker::Runtime => {}
            ConciergePicker::ThreadClient(key) => {
                // Same conversation, another client: the next message in this thread goes there
                // with a short handoff of what happened so far.
                let tasks = &self.status.data.concierge_tasks;
                let current = thread_client(tasks, &key);
                if let Some(latest) = thread_latest(tasks, &key) {
                    self.concierge_reply_to = Some(latest.id.clone());
                }
                if current.as_deref() == Some(id.as_str()) {
                    self.concierge_override_client = None;
                } else {
                    let l = self.locale();
                    let msg = l.f(
                        "concierge.switch_next",
                        &[("client", &client_label(l, &id))],
                    );
                    self.concierge_override_client = Some(id);
                    self.push_toast(msg, BadgeTone::Success, cx);
                }
                self.concierge_override_session_id = None;
                self.concierge_override_mode = None;
                self.concierge_input.update(cx, |s, cx| s.focus(window, cx));
                self.request_concierge_preview(cx);
            }
            ConciergePicker::Correct(task_id) => {
                let prompt = self
                    .status
                    .data
                    .concierge_tasks
                    .iter()
                    .find(|t| t.id == task_id)
                    .map(|t| split_quote(&t.prompt).1)
                    .unwrap_or_default();
                let _ = dispatch_ui_action(
                    &self.endpoint,
                    "concierge_correct_route",
                    json!({ "prompt": prompt, "agent_id": id }),
                );
                let name = self
                    .status
                    .data
                    .bot_session_ledgers
                    .iter()
                    .find(|b| b.agent_id == id)
                    .map(|b| b.agent_name.clone())
                    .unwrap_or_default();
                self.concierge_reply_to = None;
                self.concierge_override_agent_id = Some(id);
                self.concierge_override_client = None;
                self.concierge_override_session_id = None;
                self.concierge_was_corrected = true;
                self.concierge_input
                    .update(cx, |s, cx| s.set_value(&prompt, window, cx));
                self.request_concierge_preview(cx);
                let msg = self
                    .locale()
                    .f("concierge.correction_learned", &[("bot", &name)]);
                self.push_toast(msg, BadgeTone::Success, cx);
            }
        }
        cx.notify();
    }

    /// Settings row: the one default client, used for projects that never ran anywhere.
    pub(crate) fn render_concierge_default_client(&self, cx: &mut Context<Self>) -> AnyElement {
        let l = self.locale();
        let current = self.status.data.concierge_client.clone();
        let label = if current == "auto" || current.is_empty() {
            l.s("concierge.client_auto").to_string()
        } else {
            client_label(l, &current).to_string()
        };
        let trigger = picker_chip("set-concierge-client", "terminal", label)
            .on_click(cx.listener(|this, _, window, cx| {
                this.open_picker(ConciergePicker::DefaultClient, window, cx);
            }))
            .into_any_element();
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .py(px(8.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w(px(0.0))
                    .child(
                        div()
                            .text_size(typography::control_size())
                            .font_weight(typography::WEIGHT_MEDIUM)
                            .text_color(colors::ink())
                            .child(l.s("concierge.default_client")),
                    )
                    .child(
                        div()
                            .text_size(typography::meta_size())
                            .text_color(colors::muted())
                            .child(l.s("concierge.default_client_hint")),
                    ),
            )
            .child(self.render_picker(
                ConciergePicker::DefaultClient,
                trigger,
                Some(current.as_str()),
                cx,
            ))
            .into_any_element()
    }

    /// Settings: per client, every conversation or only the projects switched on.
    pub(crate) fn render_hook_scope_setting(&self, cx: &mut Context<Self>) -> AnyElement {
        let l = self.locale();
        let scopes = &self.status.data.hook_scope.scopes;
        let mut rows = div().flex().flex_col().gap(px(6.0));
        for client in ["claude-code", "codex", "cursor", "opencode"] {
            let current = scopes.get(client).map(String::as_str).unwrap_or("all");
            let mut opts = div().flex().gap(px(6.0));
            for (value, label) in [
                ("all", l.s("settings.hook_all")),
                ("selected", l.s("settings.hook_selected")),
            ] {
                let on = current == value;
                opts = opts.child(
                    div()
                        .id(SharedString::from(format!("hook-scope-{client}-{value}")))
                        .px(px(10.0))
                        .py(px(4.0))
                        .rounded(layout::radius_pill())
                        .border_1()
                        .cursor_pointer()
                        .border_color(if on { colors::ink() } else { colors::border() })
                        .bg(if on { colors::ink() } else { colors::surface() })
                        .text_color(if on { colors::surface() } else { colors::ink() })
                        .text_size(typography::meta_size())
                        .hover(|st| st.opacity(0.85))
                        .child(label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.run_action(
                                "set_hook_scope",
                                json!({ "client": client, "scope": value }),
                                this.locale().s("common.saved"),
                                cx,
                            );
                        })),
                );
            }
            rows = rows.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(typography::body_size())
                            .text_color(colors::ink())
                            .child(client_label(l, client).to_string()),
                    )
                    .child(opts),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .py(px(8.0))
            .child(
                div()
                    .text_size(typography::control_size())
                    .font_weight(typography::WEIGHT_MEDIUM)
                    .text_color(colors::ink())
                    .child(l.s("settings.hook_scope")),
            )
            .child(
                div()
                    .text_size(typography::meta_size())
                    .text_color(colors::muted())
                    .child(l.s("settings.hook_scope_hint")),
            )
            .child(rows)
            .into_any_element()
    }

    /// Settings: which client the concierge thinks with, or rules only.
    pub(crate) fn render_concierge_brain_setting(&self, cx: &mut Context<Self>) -> AnyElement {
        let l = self.locale();
        let current = self.status.data.concierge_brain.clone();
        let mut options = div().flex().flex_wrap().gap(px(6.0));
        let choices: [(&'static str, String); 5] = [
            ("auto", l.s("concierge.brain_auto").to_string()),
            ("claude-code", client_label(l, "claude-code").to_string()),
            ("codex", client_label(l, "codex").to_string()),
            ("opencode", client_label(l, "opencode").to_string()),
            ("off", l.s("concierge.brain_off").to_string()),
        ];
        for (value, label) in choices {
            let on = current == value;
            options = options.child(
                div()
                    .id(SharedString::from(format!("brain-opt-{value}")))
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded(layout::radius_pill())
                    .border_1()
                    .cursor_pointer()
                    .border_color(if on { colors::ink() } else { colors::border() })
                    .bg(if on { colors::ink() } else { colors::surface() })
                    .text_color(if on { colors::surface() } else { colors::ink() })
                    .text_size(typography::meta_size())
                    .hover(|st| st.opacity(0.85))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.run_action(
                            "update_setting",
                            json!({ "key": "concierge_brain", "value": value }),
                            this.locale().s("common.saved"),
                            cx,
                        );
                    })),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .py(px(8.0))
            .child(
                div()
                    .text_size(typography::control_size())
                    .font_weight(typography::WEIGHT_MEDIUM)
                    .text_color(colors::ink())
                    .child(l.s("concierge.brain_setting")),
            )
            .child(
                div()
                    .text_size(typography::meta_size())
                    .text_color(colors::muted())
                    .child(l.s("concierge.brain_setting_hint")),
            )
            .child(options)
            .into_any_element()
    }

    fn render_concierge_main_stage(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let l = self.locale();
        let data = &self.status.data;
        let running = self.running_concierge_count();

        let orb_state = if running > 0 {
            OrbState::Running
        } else {
            OrbState::Idle
        };
        let status_line = if running > 0 {
            l.f("concierge.status_running", &[("count", &running)])
        } else {
            l.f(
                "concierge.status_idle",
                &[
                    ("bots", &data.bot_session_ledgers.len()),
                    ("sessions", &data.sessions.len()),
                ],
            )
        };

        let header = div()
            .flex()
            .items_center()
            .gap(px(12.0))
            .pb(px(12.0))
            .child(fuli_concierge_orb("concierge-hero-orb", orb_state, 40.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w(px(0.0))
                    .child(
                        div()
                            .text_size(px(15.0))
                            .font_weight(typography::WEIGHT_STRONG)
                            .text_color(colors::ink())
                            .child(l.s("concierge.fuli_concierge")),
                    )
                    .child(
                        div()
                            .text_size(typography::meta_size())
                            .text_color(colors::muted())
                            .child(status_line),
                    ),
            );

        // Thread: oldest at the top, newest just above the composer.
        let focus = self.focus_task().cloned();
        let mut thread = div()
            .flex()
            .flex_col()
            .gap(px(28.0))
            .py(px(16.0))
            .px(px(4.0));
        if data.concierge_tasks.is_empty() {
            thread = thread.child(empty_state(
                l.s("concierge.feed_empty"),
                l.s("concierge.feed_empty_hint"),
            ));
        }
        for task in data.concierge_tasks.iter().rev() {
            let turn = self.render_concierge_turn(task, cx);
            let el = match &focus {
                Some(f) => {
                    let mine = in_thread(task, f);
                    let tid = task.id.clone();
                    let frame = focus_frame(format!("focus-{}", task.id), mine, !mine, turn);
                    if mine {
                        frame
                    } else {
                        // Clicking a faded turn moves the focus to it.
                        div()
                            .id(SharedString::from(format!("turn-dim-{}", task.id)))
                            .cursor_pointer()
                            .child(frame)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.concierge_reply_to = Some(tid.clone());
                                this.request_concierge_preview(cx);
                                cx.notify();
                            }))
                            .into_any_element()
                    }
                }
                None => turn,
            };
            thread = thread.child(el);
        }
        if let Some(card) = self.session_finder_card(cx) {
            thread = thread.child(card);
        }

        let mut stage = div()
            .id("concierge-stage")
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                if ev.keystroke.key == "escape" {
                    if this.cz.picker.take().is_some() || this.cz.selection.take().is_some() {
                        cx.notify();
                    } else if this.concierge_reply_to.take().is_some() {
                        this.request_concierge_preview(cx);
                        cx.notify();
                    }
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.cz.selection.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .child(header)
            .child(divider())
            .child(
                div().flex_1().min_h(px(0.0)).child(scroll_area(
                    "concierge-thread-scroll",
                    div()
                        .w_full()
                        .flex()
                        .justify_center()
                        .child(div().w_full().max_w(px(CHAT_COLUMN_MAX_W)).child(thread)),
                )),
            )
            .child(
                div().w_full().flex().justify_center().child(
                    div()
                        .w_full()
                        .max_w(px(CHAT_COLUMN_MAX_W))
                        .child(self.render_concierge_composer(cx)),
                ),
            );

        if let Some((task_id, text, at)) = self.cz.selection.clone() {
            let view = cx.entity().downgrade();
            stage = stage.child(selection_quote_action(
                "concierge-quote-selection",
                at,
                l.s("concierge.quote"),
                Rc::new(move |window, cx| {
                    let _ = view.update(cx, |this, cx| {
                        this.concierge_quote = Some((task_id.clone(), text.clone()));
                        this.cz.selection = None;
                        TextSelection::clear(window, cx);
                        this.concierge_input.update(cx, |s, cx| s.focus(window, cx));
                        cx.notify();
                    });
                }),
            ));
        }
        stage
    }

    /// Slot for an answer card from the session finder (built separately in
    /// `session_finder.rs`); it renders at the end of the thread when present.
    fn session_finder_card(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (question, matches) = self.cz.finder.as_ref()?;
        let key = format!("finder-{}", self.cz.finder_seq);
        Some(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(
                    div().w_full().flex().justify_end().child(
                        div()
                            .max_w(px(560.0))
                            .px(px(14.0))
                            .py(px(10.0))
                            .rounded(layout::radius_card())
                            .bg(colors::ink())
                            .text_color(colors::surface())
                            .text_size(typography::body_size())
                            .child(question.clone()),
                    ),
                )
                .child(self.render_session_finder_card(&key, matches, cx))
                .into_any_element(),
        )
    }

    /// One exchange, laid out like T3 Code: the person's message as a soft bubble on the right,
    /// the reply as plain text on the page, and one quiet line under it saying who answered
    /// (project · client) with the turn's actions, which show on hover.
    fn render_concierge_turn(
        &self,
        task: &ConciergeTaskData,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let l = self.locale();
        let status = live_status(task);
        let working = status == LiveStatus::Working;
        let newest = self
            .status
            .data
            .concierge_tasks
            .first()
            .is_some_and(|t| t.id == task.id);
        let (quoted, own) = split_quote(&task.prompt);

        let mut mine = chat_bubble(true).max_w(relative(0.8));
        if let Some(q) = quoted {
            mine = mine.child(
                div()
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(6.0))
                    .bg(colors::surface().opacity(0.7))
                    .text_size(typography::meta_size())
                    .text_color(colors::muted())
                    .child(q),
            );
        }
        mine = mine.child(own.clone());
        if !task.attachments.is_empty() {
            let mut files = div().flex().flex_wrap().gap(px(6.0));
            for (i, a) in task.attachments.iter().enumerate() {
                files = files.child(attachment_chip(
                    format!("turn-att-{}-{i}", task.id),
                    a,
                    None,
                ));
            }
            mine = mine.child(files);
        }
        let user_row = div().w_full().flex().justify_end().child(mine);

        let (st_label, st_kind) = match status {
            LiveStatus::Working => (l.s("concierge.working"), StatusKind::Running),
            LiveStatus::Done => (l.s("concierge.done"), StatusKind::Done),
            LiveStatus::Blocked => (
                match task.blocked_on.as_deref() {
                    Some("permission") => l.s("concierge.wait_permission"),
                    Some("question") => l.s("concierge.wait_question"),
                    Some("auth") => l.s("concierge.wait_login"),
                    _ => l.s("concierge.needs_you"),
                },
                StatusKind::Waiting,
            ),
            LiveStatus::Error => (l.s("concierge.failed"), StatusKind::Failed),
        };

        // The reply: plain text on the page. While it works: what it did lately, then the text
        // as it streams in.
        let tid = task.id.clone();
        let mut reply = div()
            .id(SharedString::from(format!("turn-reply-body-{}", task.id)))
            .w_full()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .text_size(typography::body_size())
            .text_color(colors::ink())
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseUpEvent, window, cx| {
                    let text = TextSelection::selected_text(window, cx).trim().to_string();
                    this.cz.selection =
                        (!text.is_empty()).then(|| (tid.clone(), text, ev.position));
                    cx.notify();
                }),
            );
        let waiting = status == LiveStatus::Blocked && task.status == "running";
        if working || waiting {
            if working {
                reply = reply.child(working_indicator(
                    format!("turn-work-{}", task.id),
                    l.s("concierge.working"),
                ));
            }
            let n = task.steps.len();
            for (i, step) in task.steps.iter().enumerate().skip(n.saturating_sub(3)) {
                reply = reply.child(
                    div()
                        .h(px(24.0))
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .text_size(typography::meta_size())
                        .text_color(if i + 1 == n {
                            colors::ink()
                        } else {
                            colors::muted()
                        })
                        .child(fuli_icon("dot", 12.0, colors::muted()))
                        .child(div().truncate().child(step.clone())),
                );
            }
            if let Some(live) = task
                .result_preview
                .as_deref()
                .filter(|s| !s.trim().is_empty())
            {
                let tail: String = {
                    let n = live.chars().count();
                    live.chars().skip(n.saturating_sub(600)).collect()
                };
                reply = reply.child(div().child(tail));
            }
            if let Some(ask) = &task.pending_ask {
                reply = reply.child(self.render_ask(task, ask, cx));
            }
        } else {
            let text = task
                .result_preview
                .clone()
                .unwrap_or_else(|| task.step_label.clone());
            // Mermaid fences become diagrams; everything else stays one Markdown view.
            reply = reply.child(fuli_ui_kit::render_markdown_with_diagrams(
                format!("turn-md-{}", task.id),
                &text,
                |tv| {
                    tv.selectable(true)
                        .code_block_actions(|block, _, _| {
                            let code = block.code().to_string();
                            copy_icon_button("md-copy", false, ControlSize::Sm).on_click(
                                move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(code.clone()));
                                },
                            )
                        })
                        .on_link_click(|url, _, _, cx| cx.open_url(url))
                },
            ));
        }

        // It wanted to do something a read-only run can't: one click lets it and carries on.
        let blocked = (!working && !task.blocked_actions.is_empty()).then(|| {
            let what = task.blocked_actions.join("、");
            let tid = task.id.clone();
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(typography::meta_size())
                        .text_color(colors::ink())
                        .child(l.f("concierge.blocked", &[("what", &what)])),
                )
                .child(
                    ghost_button(
                        format!("turn-allow-{}", task.id),
                        l.s("concierge.allow_and_continue"),
                        ControlSize::Sm,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.concierge_reply_to = Some(tid.clone());
                        this.concierge_allow_write = true;
                        let go_on = this.locale().s("concierge.prompt_continue_allowed");
                        this.concierge_input
                            .update(cx, |s, cx| s.set_value(go_on, window, cx));
                        this.dispatch_concierge_now(window, cx);
                    })),
                )
        });

        // Actions: continue this thread, quote, move to another project, run again.
        let quote_id = task.id.clone();
        let quote_text = task.result_preview.clone().unwrap_or_default();
        let reply_id = task.id.clone();
        let mut actions = div().flex().items_center().gap(px(2.0)).child(with_tooltip(
            icon_button(format!("turn-reply-{}", task.id), "reply", ControlSize::Sm).on_click(
                cx.listener(move |this, _, window, cx| {
                    this.concierge_reply_to = Some(reply_id.clone());
                    this.concierge_input.update(cx, |s, cx| s.focus(window, cx));
                    this.request_concierge_preview(cx);
                    cx.notify();
                }),
            ),
            l.s("concierge.reply"),
            None,
        ));
        if !quote_text.is_empty() {
            actions = actions.child(with_tooltip(
                icon_button(format!("turn-quote-{}", task.id), "quote", ControlSize::Sm).on_click(
                    cx.listener(move |this, _, window, cx| {
                        this.concierge_quote = Some((quote_id.clone(), quote_text.clone()));
                        this.concierge_input.update(cx, |s, cx| s.focus(window, cx));
                        cx.notify();
                    }),
                ),
                l.s("concierge.quote_all"),
                None,
            ));
        }
        if !working && !self.status.data.bot_session_ledgers.is_empty() {
            let which = ConciergePicker::Correct(task.id.clone());
            let w = which.clone();
            let trigger = with_tooltip(
                icon_button(
                    format!("turn-correct-{}", task.id),
                    "route",
                    ControlSize::Sm,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_picker(w.clone(), window, cx);
                })),
                l.s("concierge.correct_route"),
                None,
            );
            actions =
                actions.child(self.render_picker(which, trigger, task.agent_id.as_deref(), cx));
        }
        if !working {
            let retry_prompt = own;
            let retry_agent = task.agent_id.clone();
            let retry_client = task.target_client.clone();
            actions = actions.child(with_tooltip(
                icon_button(
                    format!("turn-retry-{}", task.id),
                    "rotate-cw",
                    ControlSize::Sm,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.prefill_concierge_prompt(
                        &retry_prompt,
                        retry_agent.clone(),
                        Some(retry_client.clone()),
                        None,
                        window,
                        cx,
                    );
                })),
                l.s("concierge.re_run"),
                None,
            ));
        }
        let group = SharedString::from(format!("turn-{}", task.id));
        let actions = if newest || working {
            actions
        } else {
            actions
                .opacity(0.0)
                .group_hover(group.clone(), |s| s.opacity(1.0))
        };

        // Who answered, in one muted line: [avatar] 复利 (Fuli) · [CC] Claude Code · 状态.
        let meta = div()
            .h(px(28.0))
            .flex()
            .items_center()
            .gap(px(6.0))
            .text_size(typography::meta_size())
            .text_color(colors::muted())
            .child(fuli_avatar(
                format!("turn-bot-{}", task.id),
                &task.agent_name,
                AvatarSize::Sm,
                AvatarPresence::None,
            ))
            .child(div().truncate().child(task.agent_name.clone()))
            .child("·")
            .child(client_badge(&task.target_client, 14.0, true))
            .child(client_label(l, &task.target_client))
            .children(task.one_off.then(|| tag_chip(l.s("concierge.one_off"))))
            .child(status_mark(
                format!("turn-mark-{}", task.id),
                st_kind,
                st_label,
            ))
            .child(div().flex_1())
            .child(actions);

        let assistant = div()
            .id(SharedString::from(format!("turn-answer-{}", task.id)))
            .group(group)
            .w_full()
            .px(px(4.0))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(reply)
            .children(blocked)
            .child(meta);
        let assistant = if self.cz.just_sent.as_deref() == Some(task.id.as_str()) {
            fly_in_from_composer(
                format!("turn-fly-{}", task.id),
                assistant.into_any_element(),
            )
        } else {
            assistant.into_any_element()
        };

        let switch = switched_from(task).map(|from| {
            client_switch_marker(
                SharedString::from(format!("turn-switch-{}", task.id)),
                from,
                &task.target_client,
                l.f(
                    "concierge.switched_client",
                    &[
                        ("from", &client_label(l, from)),
                        ("to", &client_label(l, &task.target_client)),
                    ],
                ),
                self.cz.just_sent.as_deref() == Some(task.id.as_str()),
            )
        });

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .children(switch)
            .child(user_row)
            .child(assistant)
            .into_any_element()
    }

    /// Send the person's answer to the client that asked, then keep watching it.
    fn send_concierge_answer(
        &mut self,
        task_id: &str,
        ask_id: &str,
        answer: Value,
        cx: &mut Context<Self>,
    ) {
        self.cz.answers = None;
        let res = dispatch_ui_action(
            &self.endpoint,
            "concierge_answer",
            json!({ "task_id": task_id, "ask_id": ask_id, "answer": answer }),
        );
        if !res.is_ok_and(|v| v["delivered"].as_bool().unwrap_or(false)) {
            let msg = self.locale().s("concierge.answer_failed");
            self.push_toast(msg, BadgeTone::Warning, cx);
        }
        self.refresh(cx);
        self.ensure_concierge_polling(cx);
    }

    /// A permission or question the running client is waiting on, inline in its reply card.
    fn render_ask(
        &self,
        task: &ConciergeTaskData,
        ask: &AskData,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let l = self.locale();
        let mut col = div()
            .mt(px(6.0))
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .px(px(10.0))
            .py(px(8.0))
            .rounded(layout::radius_control())
            .bg(colors::warning_bg())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(attention_cue(SharedString::from(format!(
                        "ask-cue-{}",
                        task.id
                    ))))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .text_size(typography::control_size())
                            .font_weight(typography::WEIGHT_MEDIUM)
                            .text_color(colors::ink())
                            .child(ask.title.clone()),
                    ),
            );
        if let Some(d) = ask.detail.as_deref().filter(|d| !d.trim().is_empty()) {
            col = col.child(
                div()
                    .text_size(typography::meta_size())
                    .text_color(colors::muted())
                    .child(d.to_string()),
            );
        }
        if !ask.options.is_empty() {
            let mut row = div().flex().flex_wrap().gap(px(6.0));
            for o in &ask.options {
                let (tid, aid, oid) = (task.id.clone(), ask.id.clone(), o.id.clone());
                let id = SharedString::from(format!("ask-{}-{}", task.id, o.id));
                let btn = if o.allow && row_is_first_allow(&ask.options, &o.id) {
                    primary_button(id, o.label.clone(), ControlSize::Sm)
                } else {
                    ghost_button(id, o.label.clone(), ControlSize::Sm)
                };
                row = row.child(btn.on_click(cx.listener(move |this, _, _, cx| {
                    this.send_concierge_answer(
                        &tid,
                        &aid,
                        json!({ "kind": "choose", "value": oid }),
                        cx,
                    );
                })));
            }
            col = col.child(row);
        }
        let picked = self
            .cz
            .answers
            .as_ref()
            .filter(|(id, _)| *id == ask.id)
            .map(|(_, m)| m.clone())
            .unwrap_or_default();
        for q in &ask.questions {
            col = col.child(
                div()
                    .text_size(typography::control_size())
                    .text_color(colors::ink())
                    .child(q.question.clone()),
            );
            let mut row = div().flex().flex_wrap().gap(px(6.0));
            for opt in &q.options {
                let (tid, aid, qid, val) =
                    (task.id.clone(), ask.id.clone(), q.id.clone(), opt.clone());
                let total = ask.questions.len();
                let chosen = picked.get(&q.id) == Some(opt);
                let id = SharedString::from(format!("ask-{}-{}-{}", task.id, q.id, opt));
                let btn = if chosen {
                    primary_button(id, opt.clone(), ControlSize::Sm)
                } else {
                    ghost_button(id, opt.clone(), ControlSize::Sm)
                };
                row = row.child(btn.on_click(cx.listener(move |this, _, _, cx| {
                    let mut map = this
                        .cz
                        .answers
                        .take()
                        .filter(|(id, _)| *id == aid)
                        .map(|(_, m)| m)
                        .unwrap_or_default();
                    map.insert(qid.clone(), val.clone());
                    if map.len() >= total {
                        this.send_concierge_answer(
                            &tid,
                            &aid,
                            json!({ "kind": "reply", "value": map }),
                            cx,
                        );
                    } else {
                        this.cz.answers = Some((aid.clone(), map));
                        cx.notify();
                    }
                })));
            }
            col = col.child(row);
        }
        if !ask.questions.is_empty() {
            // Or write an answer: it goes to every question not picked yet.
            let (tid, aid) = (task.id.clone(), ask.id.clone());
            let qids: Vec<String> = ask.questions.iter().map(|q| q.id.clone()).collect();
            let send = primary_button(
                SharedString::from(format!("ask-send-{}", task.id)),
                l.s("concierge.answer_send"),
                ControlSize::Sm,
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                let typed = this.cz.answer_input.read(cx).value().trim().to_string();
                let mut map = this
                    .cz
                    .answers
                    .clone()
                    .filter(|(id, _)| *id == aid)
                    .map(|(_, m)| m)
                    .unwrap_or_default();
                for q in &qids {
                    if !typed.is_empty() {
                        map.entry(q.clone()).or_insert_with(|| typed.clone());
                    }
                }
                if map.is_empty() {
                    return;
                }
                this.cz
                    .answer_input
                    .update(cx, |s, cx| s.set_value("", window, cx));
                this.send_concierge_answer(
                    &tid,
                    &aid,
                    json!({ "kind": "reply", "value": map }),
                    cx,
                );
            }));
            col = col.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex_1()
                            .child(text_input(&self.cz.answer_input, ControlSize::Sm)),
                    )
                    .child(send),
            );
        }
        col.into_any_element()
    }

    /// The client the next message goes to, as the composer chip shows it.
    fn next_client(&self) -> String {
        if let Some(c) = &self.concierge_override_client {
            return c.clone();
        }
        if let Some(p) = &self.concierge_preview
            && !p.is_global_overview
        {
            return p.target_client.clone();
        }
        let data = &self.status.data;
        if let Some(t) = self.focus_task()
            && let Some(c) = thread_client(&data.concierge_tasks, t.thread_key())
        {
            return c;
        }
        if data.concierge_client != "auto" && !data.concierge_client.is_empty() {
            return data.concierge_client.clone();
        }
        data.concierge_clients
            .iter()
            .find(|o| o.installed)
            .map(|o| o.id.clone())
            .unwrap_or_else(|| CLIENTS[0].to_string())
    }

    /// Models the concierge can ask a client for. The first row is always the client's own
    /// setting; only clients whose driver passes a model through list more.
    fn client_models(&self, client: &str) -> Vec<RuntimeModel> {
        let l = self.locale();
        let mut models = vec![RuntimeModel {
            id: String::new(),
            label: l.s("concierge.model_default").to_string(),
            detail: Some(l.s("concierge.model_default_hint").to_string()),
        }];
        if client == "claude-code" {
            for (id, label) in [("opus", "Opus"), ("sonnet", "Sonnet"), ("haiku", "Haiku")] {
                models.push(RuntimeModel {
                    id: id.to_string(),
                    label: label.to_string(),
                    detail: None,
                });
            }
        }
        models
    }

    /// The picker's rail: "自动" first, then every client, recently used first.
    fn runtime_clients(&self) -> Vec<RuntimeClient> {
        let l = self.locale();
        let mut out = vec![RuntimeClient {
            id: "auto".to_string(),
            label: l.s("concierge.runtime_auto").to_string(),
            unavailable: None,
            models: vec![RuntimeModel {
                id: String::new(),
                label: l.s("concierge.runtime_auto_pick").to_string(),
                detail: Some(l.s("concierge.runtime_auto_pick_hint").to_string()),
            }],
        }];
        for item in self.client_items() {
            out.push(RuntimeClient {
                models: self.client_models(&item.id),
                unavailable: item.detail.clone(),
                label: item.label,
                id: item.id,
            });
        }
        out
    }

    /// Which (client, model) the picker shows as chosen: "auto" until the person picks one.
    fn runtime_selection(&self) -> (String, String) {
        let client = self
            .concierge_override_client
            .clone()
            .unwrap_or_else(|| "auto".to_string());
        (
            client,
            self.concierge_override_model.clone().unwrap_or_default(),
        )
    }

    fn on_runtime_picked(
        &mut self,
        client: String,
        model: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cz.picker = None;
        self.cz.runtime_rail = None;
        self.concierge_override_model = (!model.is_empty()).then_some(model);
        if client == "auto" {
            self.concierge_override_client = None;
            self.concierge_override_session_id = None;
            self.request_concierge_preview(cx);
        } else if let Some(t) = self.focus_task() {
            // In a focused thread, another client continues the same conversation.
            let key = t.thread_key().to_string();
            self.on_picked(ConciergePicker::ThreadClient(key), client, window, cx);
            return;
        } else {
            self.on_picked(ConciergePicker::Client, client, window, cx);
            return;
        }
        self.concierge_input.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    fn render_runtime_picker(&self, trigger: AnyElement, cx: &mut Context<Self>) -> AnyElement {
        let l = self.locale();
        let clients = self.runtime_clients();
        let (sel_client, sel_model) = self.runtime_selection();
        let rail = self
            .cz
            .runtime_rail
            .clone()
            .unwrap_or_else(|| sel_client.clone());
        let open = self.cz.picker.as_ref() == Some(&ConciergePicker::Runtime);
        let view = cx.entity().downgrade();
        let on_rail: fuli_ui_kit::RuntimeRailHandler = Rc::new(move |id, _, cx| {
            let id = id.to_string();
            let _ = view.update(cx, |this, cx| {
                if this.cz.runtime_rail.as_deref() != Some(id.as_str()) {
                    this.cz.runtime_rail = Some(id);
                    cx.notify();
                }
            });
        });
        let view = cx.entity().downgrade();
        let on_pick: fuli_ui_kit::RuntimePickHandler = Rc::new(move |client, model, window, cx| {
            let (client, model) = (client.to_string(), model.to_string());
            let _ = view.update(cx, |this, cx| {
                this.on_runtime_picked(client, model, window, cx)
            });
        });
        let view = cx.entity().downgrade();
        let on_dismiss: fuli_ui_kit::DismissHandler = Rc::new(move |_, cx| {
            let _ = view.update(cx, |this, cx| {
                this.cz.picker = None;
                this.cz.runtime_rail = None;
                cx.notify();
            });
        });
        runtime_picker(
            "composer-runtime-picker",
            trigger,
            Anchor::BottomRight,
            open,
            &self.cz.picker_input,
            &clients,
            &rail,
            (sel_client.as_str(), sel_model.as_str()),
            (
                l.s("concierge.model_none").into(),
                l.s("concierge.install_first").into(),
            ),
            on_rail,
            on_pick,
            on_dismiss,
            cx,
        )
    }

    fn render_concierge_composer(&self, cx: &mut Context<Self>) -> Div {
        let l = self.locale();
        let data = &self.status.data;
        let mut col = div().w_full().flex().flex_col().pt(px(8.0));

        // In focus: one quiet line says which thread the next message continues.
        if let Some(t) = self.focus_task() {
            col = col.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .px(px(8.0))
                    .pb(px(6.0))
                    .child(fuli_icon("corner-down-right", 13.0, colors::muted()))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .text_size(typography::meta_size())
                            .text_color(colors::muted())
                            .child(l.f(
                                "concierge.replying_to",
                                &[
                                    ("bot", &t.agent_name),
                                    ("client", &client_label(l, &t.target_client)),
                                ],
                            )),
                    )
                    .child(
                        ghost_button(
                            "composer-exit-focus",
                            l.s("concierge.exit_focus"),
                            ControlSize::Sm,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.concierge_reply_to = None;
                            this.request_concierge_preview(cx);
                            cx.notify();
                        })),
                    ),
            );
        }
        if let Some(ref preview) = self.concierge_preview
            && preview.needs_choice
            && preview.brain_client.is_none()
        {
            col = col.child(
                div()
                    .px(px(8.0))
                    .pb(px(6.0))
                    .child(self.render_choices(preview, cx)),
            );
        }
        if data.concierge_tasks.is_empty() && self.concierge_preview.is_none() {
            col = col.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.0))
                    .px(px(4.0))
                    .pb(px(8.0))
                    .child(
                        ghost_button(
                            "qp-overview",
                            l.s("concierge.quick_overview"),
                            ControlSize::Sm,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            let prompt = this.locale().s("concierge.prompt_overview");
                            this.prefill_concierge_prompt(prompt, None, None, None, window, cx);
                        })),
                    )
                    .child(
                        ghost_button(
                            "qp-progress",
                            l.s("concierge.quick_progress"),
                            ControlSize::Sm,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            let prompt = this.locale().s("concierge.prompt_check_progress");
                            this.prefill_concierge_prompt(prompt, None, None, None, window, cx);
                        })),
                    ),
            );
        }

        // Inside the card, above the text: the quote and the attachments.
        let mut top: Vec<AnyElement> = Vec::new();
        if let Some((_, q)) = &self.concierge_quote {
            top.push(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(layout::radius_control())
                    .bg(colors::subtle())
                    .child(fuli_icon_el("quote"))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .text_size(typography::meta_size())
                            .text_color(colors::muted())
                            .child(q.chars().take(120).collect::<String>()),
                    )
                    .child(
                        icon_button("composer-clear-quote", "x", ControlSize::Sm).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.concierge_quote = None;
                                cx.notify();
                            }),
                        ),
                    )
                    .into_any_element(),
            );
        }
        if !self.cz.attachments.is_empty() {
            let mut files = div().flex().flex_wrap().gap(px(6.0));
            for (i, a) in self.cz.attachments.iter().enumerate() {
                let view = cx.entity().downgrade();
                let path = a.clone();
                files = files.child(spring_entrance(
                    SharedString::from(format!("composer-att-in-{a}")),
                    0.0,
                    6.0,
                    attachment_chip(
                        format!("composer-att-{i}"),
                        a,
                        Some(Rc::new(move |_, cx| {
                            let _ = view.update(cx, |this, cx| {
                                this.cz.attachments.retain(|x| x != &path);
                                cx.notify();
                            });
                        })),
                    ),
                ));
            }
            top.push(files.into_any_element());
        }

        let attach = with_tooltip(
            toolbar_icon("btn-concierge-attach", "paperclip")
                .on_click(cx.listener(|this, _, _, cx| this.attach_with_dialog(cx))),
            l.s("concierge.attach"),
            None,
        );

        // Client and model, like T3 Code's model picker: badge, name, model, caret.
        let next = self.next_client();
        let (_, model) = self.runtime_selection();
        let model_label = self
            .client_models(&next)
            .into_iter()
            .find(|m| !model.is_empty() && m.id == model)
            .map(|m| m.label);
        let label = match model_label {
            Some(m) => format!("{} · {m}", client_label(l, &next)),
            None => client_label(l, &next).to_string(),
        };
        let client_reason = self
            .concierge_preview
            .as_ref()
            .map(|p| p.client_reason.clone())
            .filter(|r| !r.is_empty())
            .unwrap_or_else(|| l.s("concierge.runtime_tip").to_string());
        let runtime = self.render_runtime_picker(
            with_tooltip(
                toolbar_pill(
                    "composer-runtime",
                    Some(client_badge(&next, 16.0, false)),
                    label,
                    true,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.cz.runtime_rail = None;
                    this.open_picker(ConciergePicker::Runtime, window, cx);
                })),
                client_reason,
                Some(l.s("concierge.switch_client_hint").into()),
            ),
            cx,
        );

        let write = self.concierge_allow_write;
        let safety = toolbar_pill(
            "composer-safety",
            Some(fuli_icon(
                if write { "pencil" } else { "eye" },
                15.0,
                colors::muted(),
            )),
            if write {
                l.s("concierge.allow_writes")
            } else {
                l.s("concierge.read_only")
            },
            false,
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.concierge_allow_write = !this.concierge_allow_write;
            this.request_concierge_preview(cx);
        }))
        .into_any_element();

        let has_text = !self.concierge_input.read(cx).value().trim().is_empty()
            || !self.cz.attachments.is_empty();
        let send = with_tooltip(
            send_disc("btn-concierge-send", has_text).on_click(cx.listener(
                |this, _, window, cx| {
                    this.dispatch_concierge_now(window, cx);
                },
            )),
            l.s("concierge.send"),
            Some("Enter".into()),
        );

        let card = composer_frame(
            false,
            top,
            Input::new(&self.concierge_input)
                .appearance(false)
                .into_any_element(),
            attach,
            vec![runtime, safety],
            send,
        )
        .capture_action(cx.listener(
            |this, _: &gpui_kit::component::input::Paste, _, cx| {
                if !this.paste_image_attachment(cx) {
                    cx.propagate();
                }
            },
        ));
        col = col.child(card);

        // Under the card, quietly: which project it goes to and how.
        if let Some(ref preview) = self.concierge_preview {
            col = col.child(self.render_route_line(preview, cx));
        }
        col
    }

    /// "交给 [复利 (Fuli) ▾] · [接着上次的对话] · [只看不改]"; the client is the chip left of the
    /// input.
    fn render_route_line(
        &self,
        preview: &ConciergeRoutePreviewData,
        cx: &mut Context<Self>,
    ) -> Div {
        let l = self.locale();
        let muted = |t: &str| {
            div()
                .text_size(typography::meta_size())
                .text_color(colors::muted())
                .child(t.to_string())
        };
        let mut row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.0))
            .px(px(8.0))
            .pt(px(8.0));
        if preview.is_global_overview {
            return row.child(muted(&preview.reason));
        }
        // The concierge reads the message and decides; picking a project here still overrides.
        if let Some(brain) = &preview.brain_client {
            return row
                .child(muted(&l.f(
                    "concierge.brain_decides",
                    &[("client", &client_label(l, brain))],
                )))
                .child(
                    picker_chip("route-project-chip", "bot", l.s("concierge.pick_myself"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_picker(ConciergePicker::Project, window, cx);
                        })),
                );
        }

        // Project chip: springs in; slides out / pops in when the detection changes.
        let chip_for = |name: &str, id: &str| {
            picker_chip(SharedString::from(id.to_string()), "bot", name.to_string())
        };
        let current = chip_for(&preview.selected_agent_name, "route-project-chip")
            .on_click(cx.listener(|this, _, window, cx| {
                this.open_picker(ConciergePicker::Project, window, cx);
            }))
            .into_any_element();
        let previous = self
            .cz
            .chip_previous
            .as_deref()
            .map(|n| chip_for(n, "route-project-chip-old").into_any_element());
        let swap = detected_chip_swap("route-project", self.cz.chip_epoch, current, previous);
        let project = self.render_picker(
            ConciergePicker::Project,
            with_tooltip(
                div().id("route-project-tip").child(swap),
                preview.reason.clone(),
                None,
            ),
            preview.selected_agent_id.as_deref(),
            cx,
        );

        let resume = preview.session_decision.resume;
        let session = with_tooltip(
            ghost_button(
                "route-session",
                if resume {
                    l.s("concierge.session_resume")
                } else {
                    l.s("concierge.session_new")
                },
                ControlSize::Sm,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.cz.session_choice = Some(if resume { "new" } else { "resume" });
                this.concierge_override_session_id = None;
                this.request_concierge_preview(cx);
            })),
            preview.session_decision.reason.clone(),
            Some(l.s("concierge.session_toggle_hint").into()),
        );

        row = row
            .child(muted(l.s("concierge.will_hand_to")))
            .child(project)
            .children(preview.one_off.then(|| {
                tag_chip(l.f(
                    "concierge.one_off_to",
                    &[("client", &client_label(l, &preview.target_client))],
                ))
            }))
            .children(preview.switched_from_client.as_deref().map(|from| {
                muted(&l.f(
                    "concierge.will_switch",
                    &[
                        ("from", &client_label(l, from)),
                        ("to", &client_label(l, &preview.target_client)),
                    ],
                ))
            }))
            .child(session);
        if !preview.client_cli_available {
            row = row.child(status_mark(
                "route-cli-missing",
                StatusKind::Waiting,
                l.s("concierge.cli_missing_short"),
            ));
        } else if preview.can_answer_from_memory {
            row = row.child(status_mark(
                "prev-memory-hit",
                StatusKind::Done,
                l.s("concierge.memory_hit_short"),
            ));
        }
        row
    }

    /// Close call: the top 2–3 projects as one-click choices, plus "其他" for the full list.
    fn render_choices(&self, preview: &ConciergeRoutePreviewData, cx: &mut Context<Self>) -> Div {
        let l = self.locale();
        let mut row = div().flex().flex_wrap().items_center().gap(px(6.0)).child(
            div()
                .text_size(typography::meta_size())
                .text_color(colors::ink())
                .child(l.s("concierge.which_project")),
        );
        for c in preview.candidate_bots.iter().take(3) {
            let id = c.agent_id.clone();
            row = row.child(with_tooltip(
                ghost_button(
                    SharedString::from(format!("choice-{}", c.agent_id)),
                    c.agent_name.clone(),
                    ControlSize::Sm,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.on_picked(ConciergePicker::Project, id.clone(), window, cx);
                })),
                c.reason.clone(),
                None,
            ));
        }
        let other = ghost_button(
            "choice-other",
            l.s("concierge.other_project"),
            ControlSize::Sm,
        )
        .on_click(cx.listener(|this, _, window, cx| {
            this.open_picker(ConciergePicker::Project, window, cx);
        }));
        row.child(other)
    }

    /// Right column: what is running now (new ones slide in from the chat side), then each
    /// project's latest conversation. Rows sit on the page with dividers, no boxes.
    fn render_concierge_task_sidebar(&self, cx: &mut Context<Self>) -> Div {
        let l = self.locale();
        let data = &self.status.data;
        let running: Vec<_> = data
            .concierge_tasks
            .iter()
            .filter(|t| live_status(t) == LiveStatus::Working)
            .collect();
        let recent: Vec<_> = data
            .concierge_tasks
            .iter()
            .filter(|t| live_status(t) != LiveStatus::Working)
            .take(4)
            .collect();

        let mut col = div().flex().flex_col().gap(px(10.0)).pb(px(16.0));
        col = col.child(section_header(
            if running.is_empty() {
                l.s("concierge.running_tasks").to_string()
            } else {
                format!("{} ({})", l.s("concierge.running_tasks"), running.len())
            },
            None,
        ));
        if running.is_empty() {
            col = col.child(empty_state(
                l.s("concierge.no_running"),
                l.s("concierge.no_running_hint"),
            ));
        }
        for task in &running {
            let tid = task.id.clone();
            col = col.child(spring_entrance(
                format!("side-run-{}", task.id),
                -48.0,
                0.0,
                div()
                    .id(SharedString::from(format!("side-run-row-{}", task.id)))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.concierge_reply_to = Some(tid.clone());
                        cx.notify();
                    }))
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .py(px(4.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(fuli_avatar(
                                format!("side-run-av-{}", task.id),
                                &task.agent_name,
                                AvatarSize::Sm,
                                AvatarPresence::Online,
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .text_size(typography::control_size())
                                    .font_weight(typography::WEIGHT_MEDIUM)
                                    .text_color(colors::ink())
                                    .child(task.agent_name.clone()),
                            )
                            .child(tag_chip(client_label(l, &task.target_client))),
                    )
                    .child(
                        div()
                            .text_size(typography::meta_size())
                            .text_color(colors::muted())
                            .child(
                                split_quote(&task.prompt)
                                    .1
                                    .chars()
                                    .take(48)
                                    .collect::<String>(),
                            ),
                    )
                    .child(working_indicator(
                        format!("side-run-work-{}", task.id),
                        l.s("concierge.working"),
                    ))
                    .into_any_element(),
            ));
        }
        if !recent.is_empty() {
            col = col.child(divider()).child(
                div()
                    .text_size(typography::meta_size())
                    .text_color(colors::muted())
                    .child(l.s("concierge.recent_done")),
            );
            for task in recent {
                let kind = match live_status(task) {
                    LiveStatus::Done => StatusKind::Done,
                    LiveStatus::Blocked => StatusKind::Waiting,
                    _ => StatusKind::Failed,
                };
                col = col.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(status_mark(format!("side-done-{}", task.id), kind, ""))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .text_size(typography::meta_size())
                                .text_color(colors::ink())
                                .child(format!(
                                    "{} · {}",
                                    task.agent_name,
                                    split_quote(&task.prompt)
                                        .1
                                        .chars()
                                        .take(28)
                                        .collect::<String>()
                                )),
                        ),
                );
            }
        }

        col = col.child(divider()).child(section_header(
            l.s("concierge.bot_sessions"),
            Some(
                with_tooltip(
                    icon_button("btn-sync-local-sessions", "refresh-cw", ControlSize::Sm).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.sync_local_sessions_now(cx);
                        }),
                    ),
                    l.s("concierge.sync_local"),
                    None,
                )
                .into_any_element(),
            ),
        ));
        if data.bot_session_ledgers.is_empty() {
            col = col.child(empty_state(
                l.s("bots.empty"),
                l.s("concierge.no_bots_hint"),
            ));
        }
        for (idx, ledger) in data.bot_session_ledgers.iter().enumerate() {
            if idx > 0 {
                col = col.child(divider());
            }
            let latest_cli = ledger
                .latest_session
                .as_ref()
                .map(|s| s.client_id.clone())
                .unwrap_or_else(|| "claude-code".to_string());
            let latest_sid = ledger.latest_session.as_ref().map(|s| s.session_id.clone());
            let session_line = match &ledger.latest_session {
                Some(s) => format!("{} · {}", client_label(l, &s.client_id), s.summary),
                None => l.s("concierge.no_sessions_yet").to_string(),
            };
            let aid = ledger.agent_id.clone();
            let aname = ledger.agent_name.clone();
            let cli_resume = latest_cli.clone();
            let sid_resume = latest_sid.clone();
            let mut buttons = div().flex().items_center().gap(px(2.0)).child(with_tooltip(
                icon_button(
                    format!("btn-radar-resume-{}", ledger.agent_id),
                    "play",
                    ControlSize::Sm,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    let prompt = this
                        .locale()
                        .f("concierge.prompt_resume_bot", &[("name", &aname)]);
                    this.prefill_concierge_prompt(
                        &prompt,
                        Some(aid.clone()),
                        Some(cli_resume.clone()),
                        sid_resume.clone(),
                        window,
                        cx,
                    );
                })),
                l.s("concierge.resume_latest"),
                None,
            ));
            if let Some(ref sid) = latest_sid {
                let cmd = session_resume_command(&latest_cli, sid);
                buttons = buttons.child(with_tooltip(
                    icon_button(
                        format!("btn-radar-copy-{}", ledger.agent_id),
                        "copy",
                        ControlSize::Sm,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(cmd.clone()));
                        let msg = this.locale().s("concierge.resume_copied");
                        this.push_toast(msg, BadgeTone::Success, cx);
                    })),
                    l.s("concierge.copy_cli"),
                    None,
                ));
            }
            col = col.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(fuli_avatar(
                        format!("radar-av-{}", ledger.agent_id),
                        &ledger.agent_name,
                        AvatarSize::Sm,
                        if ledger.latest_session.is_some() {
                            AvatarPresence::Online
                        } else {
                            AvatarPresence::None
                        },
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_size(typography::control_size())
                                    .font_weight(typography::WEIGHT_MEDIUM)
                                    .text_color(colors::ink())
                                    .child(ledger.agent_name.clone()),
                            )
                            .child(
                                div()
                                    .text_size(typography::meta_size())
                                    .text_color(colors::muted())
                                    .child(session_line.chars().take(40).collect::<String>()),
                            ),
                    )
                    .child(buttons),
            );
        }

        div()
            .w(px(320.0))
            .flex_shrink_0()
            .min_h(px(0.0))
            .pl(px(16.0))
            .border_l_1()
            .border_color(colors::border())
            .flex()
            .flex_col()
            .child(scroll_area("concierge-side-scroll", col))
    }
}

/// The first "allow" option is the one-click default; the others stay quiet.
fn row_is_first_allow(options: &[crate::state::AskOptionData], id: &str) -> bool {
    options.iter().find(|o| o.allow).is_some_and(|o| o.id == id)
}

fn fuli_icon_el(name: &str) -> AnyElement {
    fuli_ui_kit::fuli_icon(name, 13.0, colors::muted())
}

/// Pasted images live next to FULI's database, never in a project folder.
fn attachments_dir(db_path: &str) -> PathBuf {
    Path::new(db_path)
        .parent()
        .filter(|p| !p.as_os_str().is_empty() && p.is_dir())
        .map(|p| p.join("attachments"))
        .unwrap_or_else(|| std::env::temp_dir().join("fuli-attachments"))
}

#[cfg(test)]
mod tests {
    use super::{
        ConciergeTaskData, LiveStatus, attachments_dir, clients_recent_first, in_thread,
        live_status, quote_block, split_quote, switched_from, thread_client, thread_latest,
    };
    use serde_json::json;

    fn task(
        id: &str,
        agent: Option<&str>,
        client: &str,
        session: &str,
        status: &str,
    ) -> ConciergeTaskData {
        serde_json::from_value(json!({
            "id": id,
            "prompt": "p",
            "agent_id": agent,
            "agent_name": "复利 (Fuli)",
            "target_client": client,
            "target_session_id": session,
            "mode": "resume_latest_session",
            "status": status,
        }))
        .unwrap()
    }

    #[test]
    fn focus_thread_is_the_same_project_client_and_conversation() {
        let focus = task("t1", Some("a"), "claude-code", "s1", "completed");
        assert!(in_thread(
            &task("t2", Some("a"), "claude-code", "s1", "running"),
            &focus
        ));
        assert!(!in_thread(
            &task("t3", Some("a"), "codex", "s1", "completed"),
            &focus
        ));
        assert!(!in_thread(
            &task("t4", Some("b"), "claude-code", "s1", "completed"),
            &focus
        ));
        // A brand-new conversation has no id yet: only the turn itself is in its thread.
        let fresh = task("t5", Some("a"), "claude-code", "*", "running");
        assert!(in_thread(&fresh, &fresh));
        assert!(!in_thread(
            &task("t6", Some("a"), "claude-code", "*", "running"),
            &fresh
        ));
    }

    #[test]
    fn reply_card_state_comes_from_the_task_alone() {
        assert_eq!(
            live_status(&task("a", None, "codex", "s", "running")),
            LiveStatus::Working
        );
        assert_eq!(
            live_status(&task("a", None, "codex", "s", "completed")),
            LiveStatus::Done
        );
        assert_eq!(
            live_status(&task("a", None, "codex", "s", "failed")),
            LiveStatus::Error
        );
        assert_eq!(
            live_status(&task("a", None, "codex", "s", "needs_attention")),
            LiveStatus::Blocked
        );
        let mut t = task("a", None, "claude-code", "s", "completed");
        t.blocked_actions = vec!["改文件".into()];
        assert_eq!(live_status(&t), LiveStatus::Blocked, "it wanted to edit");
    }

    #[test]
    fn client_dropdown_lists_recently_used_clients_first() {
        let order = clients_recent_first(["codex", "claude", "codex"].into_iter());
        assert_eq!(
            order,
            vec!["codex", "claude-code", "opencode", "cursor", "kiro", "pi"]
        );
        assert_eq!(clients_recent_first(std::iter::empty()).len(), 6);
    }

    #[test]
    fn quotes_round_trip_through_a_sent_prompt() {
        let sent = format!("{}\n\n再解释一下", quote_block("第一行\n第二行"));
        let (q, own) = split_quote(&sent);
        assert_eq!(q.as_deref(), Some("第一行\n第二行"));
        assert_eq!(own, "再解释一下");
    }

    #[test]
    fn pasted_images_are_kept_out_of_project_folders() {
        let d = attachments_dir("/nonexistent-dir/fuli.db");
        assert!(d.ends_with("fuli-attachments"));
        let tmp = std::env::temp_dir();
        let db = tmp.join("fuli.db");
        assert_eq!(
            attachments_dir(db.to_str().unwrap()),
            tmp.join("attachments")
        );
    }

    fn in_thread_turn(id: &str, thread: &str, client: &str, one_off: bool) -> ConciergeTaskData {
        let mut t = task(id, Some("a"), client, "s", "completed");
        t.thread_id = thread.into();
        t.one_off = one_off;
        t
    }

    #[test]
    fn a_thread_keeps_its_turns_across_clients_and_ignores_one_offs() {
        // Newest first, as the window receives them.
        let tasks = vec![
            in_thread_turn("t3", "t1", "claude-code", true),
            in_thread_turn("t2", "t1", "codex", false),
            in_thread_turn("t1", "t1", "claude-code", false),
            in_thread_turn("x1", "x1", "kiro", false),
        ];
        assert_eq!(
            thread_client(&tasks, "t1").as_deref(),
            Some("codex"),
            "one-off does not move it"
        );
        assert_eq!(thread_latest(&tasks, "t1").unwrap().id, "t3");
        assert!(
            in_thread(&tasks[1], &tasks[2]),
            "a switched turn is still the same thread"
        );
        assert!(!in_thread(&tasks[3], &tasks[2]));
        assert_eq!(thread_client(&tasks, "nope"), None);
    }

    #[test]
    fn the_switch_marker_shows_only_on_turns_that_changed_client() {
        let mut t = in_thread_turn("t2", "t1", "codex", false);
        assert_eq!(switched_from(&t), None);
        t.mode = "switch_client_handoff".into();
        t.switched_from_client = Some("claude-code".into());
        assert_eq!(switched_from(&t), Some("claude-code"));
        t.switched_from_client = Some("codex".into());
        assert_eq!(switched_from(&t), None);
    }

    #[test]
    fn card_state_follows_the_stream_when_it_has_one() {
        let mut t = task("a", None, "codex", "s", "running");
        t.live = "blocked".into();
        t.blocked_on = Some("permission".into());
        assert_eq!(live_status(&t), LiveStatus::Blocked);
        t.live = "working".into();
        assert_eq!(live_status(&t), LiveStatus::Working);
        t.live = "error".into();
        assert_eq!(live_status(&t), LiveStatus::Error);
        let parsed: ConciergeTaskData = serde_json::from_value(json!({
            "id": "z", "prompt": "p", "agent_name": "a", "target_client": "codex",
            "target_session_id": "s", "mode": "resume_latest_session", "status": "running",
            "live": "blocked", "blocked_on": "question",
            "pending_ask": { "id": "q", "reason": "question", "title": "它想问你",
                "questions": [{ "id": "q1", "question": "用哪个？", "options": ["A", "B"] }] }
        }))
        .unwrap();
        assert_eq!(parsed.pending_ask.unwrap().questions[0].options, ["A", "B"]);
    }
}
