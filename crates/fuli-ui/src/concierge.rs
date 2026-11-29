//! FULI Concierge ("FULI 大管家") Interactive Split Workspace.
//!
//! Single-entry commander inspired by Codex Dot:
//! - Left stage: Living animated FULI Orb + unified command bar + transparent Route Preview card
//!   (auto-detected FULI Bot, 1-click correction pills, seamless client switching with cross-client
//!   Handoff Brief preview, resolved repo `working_dir`, CLI availability, explicit Read-Only vs
//!   Workspace-Write safety toggle, latest `session_id` reuse) + durable conversation & correction feed.
//! - Right stage: Friendly live Running Tasks stack + All-Bot Session Memory Radar with 1-click
//!   "Sync Local Sessions", "Resume Latest Session", "Switch Client", and "Copy Resume CLI".

use std::time::Duration;

use fuli_ui_kit::{
    AvatarPresence, AvatarSize, BadgeTone, ControlSize, Locale, OrbState, StatusKind, chat_bubble,
    colors, control_group, divider, empty_state, fuli_avatar, fuli_concierge_orb, ghost_button,
    handoff_beam, icon_button, layout, orb_mini_indicator, primary_button, primary_icon_button,
    progress_bar_animated, scroll_area, secondary_button, section_header, spring_entrance,
    spring_segment_slot, spring_segmented_control, status_mark, tag_chip, text_input, typography,
    with_tooltip,
};
use gpui_kit::*;
use serde_json::json;

use crate::state::{ConciergeRoutePreviewData, dispatch_ui_action, session_resume_command};
use crate::{ConciergeSubTab, FuliAppView};

fn client_label(l: Locale, client: &str) -> &'static str {
    match client.to_lowercase().as_str() {
        "claude" | "claude-code" | "claude_code" => "Claude Code",
        "codex" => "Codex",
        "opencode" | "open-code" | "open_code" => "OpenCode",
        "cursor" => "Cursor",
        "fuli-concierge" => l.s("concierge.fuli_concierge"),
        _ => l.s("concierge.ai_client"),
    }
}

/// Below this routing confidence (percent) the concierge asks which project to use.
const LOW_CONFIDENCE: u8 = 60;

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

/// Model choices offered per client; `""` = the client's own default.
fn model_presets(client: &str) -> &'static [&'static str] {
    match client {
        "claude-code" => &["", "sonnet", "opus", "haiku"],
        _ => &[""],
    }
}

impl FuliAppView {
    pub(crate) fn running_concierge_count(&self) -> usize {
        self.status
            .data
            .concierge_tasks
            .iter()
            .filter(|t| t.status == "running" || t.status == "queued")
            .count()
    }

    pub(crate) fn request_concierge_preview(&mut self, cx: &mut Context<Self>) {
        let prompt = self.concierge_input.read(cx).value().trim().to_string();
        if prompt.is_empty() {
            let msg = self.locale().s("concierge.need_prompt");
            self.push_toast(msg, BadgeTone::Warning, cx);
            return;
        }
        let mut payload = json!({
            "prompt": prompt,
            "allow_write": self.concierge_allow_write,
        });
        if let Some(ref aid) = self.concierge_override_agent_id {
            payload["override_agent_id"] = json!(aid);
        }
        if let Some(ref cli) = self.concierge_override_client {
            payload["override_client"] = json!(cli);
        }
        if let Some(ref sid) = self.concierge_override_session_id {
            payload["override_session_id"] = json!(sid);
        }
        if let Some(ref mode) = self.concierge_override_mode {
            payload["override_mode"] = json!(mode);
        }

        match dispatch_ui_action(&self.endpoint, "concierge_preview", payload) {
            Ok(val) => match serde_json::from_value::<ConciergeRoutePreviewData>(val) {
                Ok(preview) => {
                    self.concierge_preview = Some(preview);
                    cx.notify();
                }
                Err(err) => {
                    let msg = self
                        .locale()
                        .f("concierge.preview_parse_failed", &[("err", &err)]);
                    self.push_toast(msg, BadgeTone::Danger, cx);
                }
            },
            Err(err) => {
                let msg = self
                    .locale()
                    .f("concierge.preview_failed", &[("err", &err)]);
                self.push_toast(msg, BadgeTone::Danger, cx);
            }
        }
    }

    pub(crate) fn dispatch_concierge_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Rules first, guessing last: when the concierge is not sure which project this is
        // for, show the choices instead of sending it to the wrong one.
        if self.concierge_preview.is_none()
            && self.concierge_override_agent_id.is_none()
            && self.concierge_reply_to.is_none()
            && !self.concierge_input.read(cx).value().trim().is_empty()
        {
            self.request_concierge_preview(cx);
            let unsure = self.concierge_preview.as_ref().is_some_and(|p| {
                p.auto_detected
                    && !p.is_global_overview
                    && p.confidence < LOW_CONFIDENCE
                    && p.candidate_bots.len() > 1
            });
            if unsure {
                let msg = self.locale().s("concierge.pick_project");
                self.push_toast(msg, BadgeTone::Warning, cx);
                return;
            }
        }
        let typed = self
            .concierge_preview
            .as_ref()
            .map(|p| p.prompt.clone())
            .unwrap_or_else(|| self.concierge_input.read(cx).value().trim().to_string());
        if typed.is_empty() {
            let msg = self.locale().s("concierge.need_request");
            self.push_toast(msg, BadgeTone::Warning, cx);
            return;
        }

        // "回复" continues the same bot, client and session as the message replied to.
        if let Some(reply_id) = self.concierge_reply_to.clone()
            && let Some(t) = self
                .status
                .data
                .concierge_tasks
                .iter()
                .find(|t| t.id == reply_id)
        {
            if self.concierge_override_agent_id.is_none() {
                self.concierge_override_agent_id = t.agent_id.clone();
            }
            if self.concierge_override_client.is_none() {
                self.concierge_override_client = Some(t.target_client.clone());
            }
            if self.concierge_override_session_id.is_none() {
                self.concierge_override_session_id = Some(t.target_session_id.clone());
            }
        }
        let prompt = match &self.concierge_quote {
            Some((_, quoted)) => format!("{}\n\n{typed}", quote_block(quoted)),
            None => typed,
        };
        let mut payload = json!({
            "prompt": prompt,
            "was_corrected": self.concierge_was_corrected,
            "allow_write": self.concierge_allow_write,
        });
        if let Some(ref aid) = self.concierge_override_agent_id {
            payload["override_agent_id"] = json!(aid);
        }
        if let Some(ref cli) = self.concierge_override_client {
            payload["override_client"] = json!(cli);
        }
        if let Some(ref sid) = self.concierge_override_session_id {
            payload["override_session_id"] = json!(sid);
        }
        if let Some(ref mode) = self.concierge_override_mode {
            payload["override_mode"] = json!(mode);
        }

        match dispatch_ui_action(&self.endpoint, "concierge_dispatch", payload) {
            Ok(val) => {
                let is_async = val.get("async").and_then(|v| v.as_bool()).unwrap_or(false);
                self.concierge_input
                    .update(cx, |s, cx| s.set_value("", window, cx));
                self.concierge_preview = None;
                self.concierge_override_agent_id = None;
                self.concierge_override_client = None;
                self.concierge_override_session_id = None;
                self.concierge_override_mode = None;
                self.concierge_allow_write = false;
                self.concierge_was_corrected = false;
                self.concierge_quote = None;
                self.concierge_reply_to = None;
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

    pub(crate) fn ensure_concierge_polling(&mut self, cx: &mut Context<Self>) {
        if self.concierge_polling_active {
            return;
        }
        self.concierge_polling_active = true;
        cx.spawn(async move |this, cx| {
            for _ in 0..90 {
                cx.background_executor()
                    .timer(Duration::from_millis(450))
                    .await;
                let keep_going = this
                    .update(cx, |view, cx| {
                        view.refresh(cx);
                        let active = view.running_concierge_count() > 0;
                        if !active {
                            view.concierge_polling_active = false;
                        }
                        active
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

    pub(crate) fn set_concierge_model(&mut self, model: &str, cx: &mut Context<Self>) {
        let msg = self.locale().s("settings.setting_saved");
        self.run_action(
            "update_setting",
            json!({ "key": "concierge_model", "value": model }),
            msg,
            cx,
        );
    }

    /// Where the concierge itself runs: "自动 · 默认模型" or "Codex · gpt-5.5". Click to change.
    fn render_concierge_switcher(&self, cx: &mut Context<Self>) -> Div {
        let l = self.locale();
        let data = &self.status.data;
        let client = data.concierge_client.as_str();
        let client_name = if client == "auto" {
            l.s("concierge.client_auto")
        } else {
            client_label(l, client)
        };
        let model_name = if data.concierge_model.is_empty() {
            l.s("concierge.model_default").to_string()
        } else {
            data.concierge_model.clone()
        };
        let open = self.concierge_switcher_open;
        let trigger = secondary_button(
            "concierge-switcher",
            format!("{client_name} · {model_name}"),
            ControlSize::Sm,
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.concierge_switcher_open = !this.concierge_switcher_open;
            cx.notify();
        }));

        let mut col = div()
            .flex()
            .flex_col()
            .items_end()
            .gap(px(8.0))
            .child(trigger);
        if !open {
            return col;
        }

        let mut client_row = div().flex().flex_wrap().gap(px(6.0));
        for c in fuli_ui_kit_clients() {
            let ready = c == "auto"
                || data
                    .clients
                    .iter()
                    .any(|s| s.client == c && s.cli_available);
            let label = if c == "auto" {
                l.s("concierge.client_auto").to_string()
            } else if ready {
                client_label(l, c).to_string()
            } else {
                format!("{} · {}", client_label(l, c), l.s("concierge.cli_absent"))
            };
            let id = format!("concierge-client-{c}");
            let btn = if c == client {
                primary_button(id, label, ControlSize::Sm)
            } else {
                ghost_button(id, label, ControlSize::Sm)
            };
            let owned = c.to_string();
            client_row = client_row.child(btn.on_click(cx.listener(move |this, _, _, cx| {
                this.set_concierge_client(&owned, cx);
            })));
        }

        let mut model_row = div().flex().flex_wrap().items_center().gap(px(6.0));
        for m in model_presets(client) {
            let label = if m.is_empty() {
                l.s("concierge.model_default").to_string()
            } else {
                (*m).to_string()
            };
            let id = format!(
                "concierge-model-{}",
                if m.is_empty() { "default" } else { m }
            );
            let btn = if *m == data.concierge_model {
                primary_button(id, label, ControlSize::Sm)
            } else {
                ghost_button(id, label, ControlSize::Sm)
            };
            let owned = (*m).to_string();
            model_row = model_row.child(btn.on_click(cx.listener(move |this, _, _, cx| {
                this.set_concierge_model(&owned, cx);
            })));
        }

        let label = |t: &'static str| {
            div()
                .text_size(typography::meta_size())
                .text_color(colors::muted())
                .child(t)
        };
        col = col.child(spring_entrance(
            "concierge-switcher-pop",
            0.0,
            -6.0,
            div()
                .w(px(340.0))
                .p(px(14.0))
                .rounded(layout::radius_card())
                .bg(colors::surface())
                .border_1()
                .border_color(colors::border())
                .shadow(vec![BoxShadow {
                    inset: false,
                    color: hsla(0.08, 0.14, 0.10, 0.12),
                    offset: point(px(0.0), px(8.0)),
                    blur_radius: px(24.0),
                    spread_radius: px(0.0),
                }])
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(label(l.s("concierge.runs_in")))
                .child(client_row)
                .child(label(l.s("concierge.model")))
                .child(model_row)
                .child(text_input(&self.concierge_model_input, ControlSize::Sm))
                .child(label(l.s("concierge.switch_hint")))
                .into_any_element(),
        ));
        col
    }

    fn render_concierge_main_stage(&self, cx: &mut Context<Self>) -> Div {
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
            .items_start()
            .justify_between()
            .gap(px(12.0))
            .pb(px(12.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .min_w(px(0.0))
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
                    ),
            )
            .child(self.render_concierge_switcher(cx));

        // Thread: oldest at the top, newest just above the composer.
        let mut thread = div().flex().flex_col().gap(px(14.0)).py(px(8.0));
        if data.concierge_tasks.is_empty() {
            thread = thread.child(empty_state(
                l.s("concierge.feed_empty"),
                l.s("concierge.feed_empty_hint"),
            ));
        }
        for task in data.concierge_tasks.iter().rev() {
            thread = thread.child(self.render_concierge_turn(task, cx));
        }

        div()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .child(header)
            .child(divider())
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .child(scroll_area("concierge-thread-scroll", thread)),
            )
            .child(self.render_concierge_composer(cx))
    }

    /// One exchange: the person's message on the right, then the concierge handing it to a
    /// FULI Bot (animated while running) and the reply on the left.
    fn render_concierge_turn(
        &self,
        task: &crate::state::ConciergeTaskData,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let l = self.locale();
        let is_running = task.status == "running" || task.status == "queued";
        let (quoted, own) = split_quote(&task.prompt);

        let mut mine = chat_bubble(true);
        if let Some(q) = quoted {
            mine = mine.child(
                div()
                    .pl(px(8.0))
                    .border_l_2()
                    .border_color(colors::surface().opacity(0.4))
                    .text_size(typography::meta_size())
                    .text_color(colors::surface().opacity(0.72))
                    .child(q),
            );
        }
        mine = mine.child(own.clone());
        let user_row = div().flex().justify_end().child(mine);

        let (st_label, st_kind) = match task.status.as_str() {
            "running" | "queued" => (l.s("concierge.task_running"), StatusKind::Running),
            "completed" => (l.s("concierge.done"), StatusKind::Done),
            "needs_attention" => (l.s("concierge.queued_inbox"), StatusKind::Waiting),
            _ => (l.s("concierge.failed"), StatusKind::Failed),
        };
        // concierge orb ──•──▶ bot avatar · client
        let handoff = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(orb_mini_indicator(
                format!("turn-orb-{}", task.id),
                is_running,
            ))
            .child(handoff_beam(
                format!("turn-beam-{}", task.id),
                56.0,
                is_running,
            ))
            .child(fuli_avatar(
                format!("turn-bot-{}", task.id),
                &task.agent_name,
                AvatarSize::Sm,
                if is_running {
                    AvatarPresence::Online
                } else {
                    AvatarPresence::None
                },
            ))
            .child(
                div()
                    .text_size(typography::meta_size())
                    .text_color(colors::muted())
                    .child(l.f(
                        "concierge.handed_to",
                        &[
                            ("bot", &task.agent_name),
                            ("client", &client_label(l, &task.target_client)),
                        ],
                    )),
            )
            .child(status_mark(
                format!("turn-mark-{}", task.id),
                st_kind,
                st_label,
            ));

        let reply_text = task
            .result_preview
            .clone()
            .unwrap_or_else(|| task.step_label.clone());
        let mut reply = chat_bubble(false).child(reply_text.clone());
        if is_running {
            reply = reply.child(progress_bar_animated(
                format!("turn-bar-{}", task.id),
                0.62,
                colors::gold(),
            ));
        }

        let quote_id = task.id.clone();
        let quote_text = reply_text.clone();
        let reply_id = task.id.clone();
        let retry_prompt = own;
        let retry_agent = task.agent_id.clone();
        let retry_client = task.target_client.clone();
        let mut actions =
            div()
                .flex()
                .items_center()
                .gap(px(4.0))
                .child(with_tooltip(
                    icon_button(format!("turn-quote-{}", task.id), "quote", ControlSize::Sm)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.concierge_quote = Some((quote_id.clone(), quote_text.clone()));
                            this.concierge_input.update(cx, |s, cx| s.focus(window, cx));
                            cx.notify();
                        })),
                    l.s("concierge.quote"),
                    None,
                ))
                .child(with_tooltip(
                    icon_button(format!("turn-reply-{}", task.id), "reply", ControlSize::Sm)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.concierge_reply_to = Some(reply_id.clone());
                            this.concierge_input.update(cx, |s, cx| s.focus(window, cx));
                            cx.notify();
                        })),
                    l.s("concierge.reply"),
                    None,
                ));
        let correcting = self.concierge_correcting_task_id.as_deref() == Some(task.id.as_str());
        if !is_running && !self.status.data.agents.is_empty() {
            let toggle_id = task.id.clone();
            actions = actions.child(with_tooltip(
                icon_button(
                    format!("turn-correct-{}", task.id),
                    "route",
                    ControlSize::Sm,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.concierge_correcting_task_id =
                        if this.concierge_correcting_task_id.as_deref() == Some(&toggle_id) {
                            None
                        } else {
                            Some(toggle_id.clone())
                        };
                    cx.notify();
                })),
                l.s("concierge.correct_route"),
                None,
            ));
        }
        if !is_running {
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

        let mut correction = div().flex().flex_wrap().items_center().gap(px(6.0));
        if correcting {
            let prompt = split_quote(&task.prompt).1;
            for bot in &self.status.data.agents {
                let bid = bot.agent.id.clone();
                let bname = bot.agent.name.clone();
                let p_clone = prompt.clone();
                correction = correction.child(
                    ghost_button(
                        format!("btn-corr-{}-{}", task.id, bot.agent.id),
                        format!("→ {}", bot.agent.name),
                        ControlSize::Sm,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let _ = dispatch_ui_action(
                            &this.endpoint,
                            "concierge_correct_route",
                            json!({ "prompt": p_clone, "agent_id": bid }),
                        );
                        this.concierge_correcting_task_id = None;
                        this.concierge_override_agent_id = Some(bid.clone());
                        this.concierge_override_client = None;
                        this.concierge_override_session_id = None;
                        this.concierge_was_corrected = true;
                        this.concierge_input
                            .update(cx, |s, cx| s.set_value(&p_clone, window, cx));
                        this.request_concierge_preview(cx);
                        let msg = this
                            .locale()
                            .f("concierge.correction_learned", &[("bot", &bname)]);
                        this.push_toast(msg, BadgeTone::Success, cx);
                    })),
                );
            }
        }

        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(user_row)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(6.0))
                    .child(handoff)
                    .child(reply)
                    .child(actions)
                    .child(correction),
            )
            .into_any_element()
    }

    fn render_concierge_composer(&self, cx: &mut Context<Self>) -> Div {
        let l = self.locale();
        let data = &self.status.data;
        let mut col = div().flex().flex_col().gap(px(8.0)).pt(px(10.0));

        // What the next send carries: a quote and/or "continue that conversation".
        let reply_task = self
            .concierge_reply_to
            .as_deref()
            .and_then(|id| data.concierge_tasks.iter().find(|t| t.id == id));
        if self.concierge_quote.is_some() || reply_task.is_some() {
            let text = match (&self.concierge_quote, reply_task) {
                (Some((_, q)), _) => l.f(
                    "concierge.quoting",
                    &[("text", &q.chars().take(60).collect::<String>())],
                ),
                (None, Some(t)) => l.f(
                    "concierge.replying_to",
                    &[
                        ("bot", &t.agent_name),
                        ("client", &client_label(l, &t.target_client)),
                    ],
                ),
                _ => String::new(),
            };
            col = col.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .pl(px(10.0))
                    .border_l_2()
                    .border_color(colors::gold())
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .text_size(typography::meta_size())
                            .text_color(colors::muted())
                            .child(text),
                    )
                    .child(
                        icon_button("composer-clear-quote", "x", ControlSize::Sm).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.concierge_quote = None;
                                this.concierge_reply_to = None;
                                cx.notify();
                            }),
                        ),
                    ),
            );
        }

        if data.concierge_tasks.is_empty() {
            col = col.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.0))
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

        if let Some(ref preview) = self.concierge_preview {
            col = col.child(self.render_route_line(preview, cx));
        }

        let route_btn = with_tooltip(
            icon_button("btn-concierge-preview", "route", ControlSize::Lg).on_click(cx.listener(
                |this, _, _, cx| {
                    if this.concierge_preview.is_some() {
                        this.concierge_preview = None;
                        cx.notify();
                    } else {
                        this.request_concierge_preview(cx);
                    }
                },
            )),
            l.s("concierge.preview"),
            None,
        );
        let send_btn = primary_icon_button("btn-concierge-send", "send", ControlSize::Lg).on_click(
            cx.listener(|this, _, window, cx| {
                this.dispatch_concierge_now(window, cx);
            }),
        );
        col.child(control_group(
            ControlSize::Lg,
            Some(0),
            vec![
                text_input(&self.concierge_input, ControlSize::Lg).into_any_element(),
                route_btn.into_any_element(),
                send_btn.into_any_element(),
            ],
        ))
    }

    /// "交给 [Bot] 在 [客户端] · [只读|可改]" — one line, each part a click to change.
    fn render_route_line(
        &self,
        preview: &ConciergeRoutePreviewData,
        cx: &mut Context<Self>,
    ) -> Div {
        let l = self.locale();
        let data = &self.status.data;
        let mut row = div().flex().flex_wrap().items_center().gap(px(6.0)).child(
            div()
                .text_size(typography::meta_size())
                .text_color(colors::muted())
                .child(l.s("concierge.will_hand_to")),
        );
        for bot in &data.agents {
            let is_sel = preview.selected_agent_id.as_deref() == Some(bot.agent.id.as_str());
            let bid = bot.agent.id.clone();
            let auto_id = preview.selected_agent_id.clone();
            let id = format!("prev-bot-{}", bot.agent.id);
            let btn = if is_sel {
                primary_button(id, bot.agent.name.clone(), ControlSize::Sm)
            } else {
                ghost_button(id, bot.agent.name.clone(), ControlSize::Sm)
            };
            row = row.child(btn.on_click(cx.listener(move |this, _, _, cx| {
                if auto_id.as_deref() != Some(bid.as_str()) {
                    this.concierge_was_corrected = true;
                }
                this.concierge_override_agent_id = Some(bid.clone());
                this.concierge_override_session_id = None;
                this.request_concierge_preview(cx);
            })));
        }
        row = row.child(
            div()
                .text_size(typography::meta_size())
                .text_color(colors::muted())
                .child(l.s("concierge.in_client")),
        );
        for cli in &preview.available_clients {
            let is_sel = preview.target_client == *cli;
            let owned = cli.clone();
            let id = format!("prev-cli-{cli}");
            let btn = if is_sel {
                primary_button(id, client_label(l, cli), ControlSize::Sm)
            } else {
                ghost_button(id, client_label(l, cli), ControlSize::Sm)
            };
            row = row.child(btn.on_click(cx.listener(move |this, _, _, cx| {
                this.concierge_override_client = Some(owned.clone());
                this.concierge_override_session_id = None;
                this.concierge_override_mode = None;
                this.request_concierge_preview(cx);
            })));
        }
        let write = self.concierge_allow_write;
        row = row.child(
            if write {
                primary_button("prev-safe", l.s("concierge.allow_writes"), ControlSize::Sm)
            } else {
                ghost_button("prev-safe", l.s("concierge.read_only"), ControlSize::Sm)
            }
            .on_click(cx.listener(|this, _, _, cx| {
                this.concierge_allow_write = !this.concierge_allow_write;
                this.request_concierge_preview(cx);
            })),
        );
        if preview.can_answer_from_memory {
            row = row.child(status_mark(
                "prev-memory-hit",
                StatusKind::Done,
                l.s("concierge.memory_hit_short"),
            ));
        }
        row
    }

    /// Right column: what is running now (new ones slide in from the chat side), then each
    /// Bot's latest session. Rows sit on the page with dividers, no boxes.
    fn render_concierge_task_sidebar(&self, cx: &mut Context<Self>) -> Div {
        let l = self.locale();
        let data = &self.status.data;
        let running: Vec<_> = data
            .concierge_tasks
            .iter()
            .filter(|t| t.status == "running" || t.status == "queued")
            .collect();
        let recent: Vec<_> = data
            .concierge_tasks
            .iter()
            .filter(|t| t.status != "running" && t.status != "queued")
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
            col = col.child(spring_entrance(
                format!("side-run-{}", task.id),
                -48.0,
                0.0,
                div()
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
                    .child(progress_bar_animated(
                        format!("side-run-bar-{}", task.id),
                        0.62,
                        colors::gold(),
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
                let kind = match task.status.as_str() {
                    "completed" => StatusKind::Done,
                    "needs_attention" => StatusKind::Waiting,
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

fn fuli_ui_kit_clients() -> [&'static str; 4] {
    ["auto", "claude-code", "codex", "opencode"]
}
