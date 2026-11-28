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
    AvatarPresence, AvatarSize, BadgeTone, ControlSize, Locale, OrbState, apple_stagger_card,
    colors, control_group, empty_state, fuli_avatar, fuli_concierge_orb, fuli_icon, ghost_button,
    inset_panel, layout, orb_mini_indicator, primary_button, progress_bar_animated, scroll_area,
    secondary_button, section_card, section_header, spring_entrance, spring_segment_slot,
    spring_segmented_control, status_badge, tag_chip, text_input, typography,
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

fn short_sess(l: Locale, sid: &str) -> String {
    let s = sid.trim();
    if s.is_empty() || s == "*" || s == "default" {
        l.s("concierge.new_session_auto").to_string()
    } else if s.chars().count() <= 12 {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(10).collect::<String>())
    }
}

fn mode_label(l: Locale, mode: &str) -> &'static str {
    match mode {
        "memory_answer" => l.s("concierge.mode_memory_answer"),
        "resume_latest_session" => l.s("concierge.mode_resume_session"),
        "switch_client_handoff" => l.s("concierge.mode_handoff"),
        _ => l.s("concierge.mode_inbox"),
    }
}

fn pick_alternate_client(current: &str) -> &'static str {
    match current.to_lowercase().as_str() {
        "claude-code" | "claude" => "codex",
        "codex" => "claude-code",
        "opencode" => "claude-code",
        _ => "claude-code",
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
        let prompt = self
            .concierge_preview
            .as_ref()
            .map(|p| p.prompt.clone())
            .unwrap_or_else(|| self.concierge_input.read(cx).value().trim().to_string());
        if prompt.is_empty() {
            let msg = self.locale().s("concierge.need_request");
            self.push_toast(msg, BadgeTone::Warning, cx);
            return;
        }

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
                self.refresh(cx);
                let msg = if is_async {
                    self.locale().s("concierge.dispatched_async")
                } else {
                    self.locale().s("concierge.completed")
                };
                self.push_toast(msg, BadgeTone::Success, cx);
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

    fn render_concierge_main_stage(&self, cx: &mut Context<Self>) -> Div {
        let l = self.locale();
        let data = &self.status.data;
        let running = self.running_concierge_count();

        let orb_state = if running > 0 {
            OrbState::Running
        } else if self.concierge_preview.is_some() {
            OrbState::Attention
        } else {
            OrbState::Idle
        };

        let status_headline = if running > 0 {
            l.f("concierge.status_running", &[("count", &running)])
        } else if self.concierge_preview.is_some() {
            l.s("concierge.status_preview").to_string()
        } else {
            l.f(
                "concierge.status_idle",
                &[
                    ("bots", &data.bot_session_ledgers.len()),
                    ("sessions", &data.sessions.len()),
                ],
            )
        };

        let hero_header = div()
            .flex()
            .items_center()
            .gap(px(16.0))
            .child(fuli_concierge_orb("concierge-hero-orb", orb_state, 74.0))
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
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(px(17.0))
                                    .font_weight(typography::WEIGHT_STRONG)
                                    .text_color(colors::ink())
                                    .child(l.s("concierge.fuli_concierge")),
                            )
                            .child(status_badge(
                                if running > 0 {
                                    l.s("concierge.running")
                                } else if self.concierge_preview.is_some() {
                                    l.s("concierge.preview_ready")
                                } else {
                                    l.s("concierge.ready")
                                },
                                if running > 0 {
                                    BadgeTone::Warning
                                } else if self.concierge_preview.is_some() {
                                    BadgeTone::Gold
                                } else {
                                    BadgeTone::Success
                                },
                            )),
                    )
                    .child(
                        div()
                            .text_size(typography::body_size())
                            .text_color(colors::muted())
                            .child(status_headline),
                    ),
            );

        let preview_btn = secondary_button(
            "btn-concierge-preview",
            l.s("concierge.preview"),
            ControlSize::Lg,
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.concierge_override_agent_id = None;
            this.concierge_override_client = None;
            this.concierge_override_session_id = None;
            this.concierge_override_mode = None;
            this.concierge_was_corrected = false;
            this.request_concierge_preview(cx);
        }));
        let send_btn = primary_button(
            "btn-concierge-send",
            l.s("concierge.dispatch"),
            ControlSize::Lg,
        )
        .on_click(cx.listener(|this, _, window, cx| {
            this.dispatch_concierge_now(window, cx);
        }));
        let composer_row = control_group(
            ControlSize::Lg,
            Some(0),
            vec![
                text_input(&self.concierge_input, ControlSize::Lg).into_any_element(),
                preview_btn.into_any_element(),
                send_btn.into_any_element(),
            ],
        );

        let quick_prompts = div()
            .flex()
            .flex_wrap()
            .items_center()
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
                    "qp-switch-codex",
                    l.s("concierge.quick_switch_codex"),
                    ControlSize::Sm,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    let top_bot = this
                        .status
                        .data
                        .bot_session_ledgers
                        .first()
                        .map(|b| (b.agent_id.clone(), b.agent_name.clone()));
                    let l = this.locale();
                    let (aid, prompt) = match top_bot {
                        Some((id, name)) => (
                            Some(id),
                            l.f("concierge.prompt_switch_codex_bot", &[("name", &name)]),
                        ),
                        None => (None, l.s("concierge.prompt_switch_codex").to_string()),
                    };
                    this.prefill_concierge_prompt(
                        &prompt,
                        aid,
                        Some("codex".to_string()),
                        None,
                        window,
                        cx,
                    );
                })),
            )
            .child(
                ghost_button(
                    "qp-resume-claude",
                    l.s("concierge.quick_resume_claude"),
                    ControlSize::Sm,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    let found = this.status.data.bot_session_ledgers.iter().find_map(|b| {
                        b.recent_sessions
                            .iter()
                            .find(|s| s.client_id.contains("claude"))
                            .map(|s| {
                                (
                                    b.agent_id.clone(),
                                    b.agent_name.clone(),
                                    s.session_id.clone(),
                                )
                            })
                    });
                    let l = this.locale();
                    match found {
                        Some((aid, name, sid)) => {
                            this.prefill_concierge_prompt(
                                &l.f("concierge.prompt_resume_claude_bot", &[("name", &name)]),
                                Some(aid),
                                Some("claude-code".to_string()),
                                Some(sid),
                                window,
                                cx,
                            );
                        }
                        None => {
                            this.prefill_concierge_prompt(
                                l.s("concierge.prompt_check_progress"),
                                None,
                                Some("claude-code".to_string()),
                                None,
                                window,
                                cx,
                            );
                        }
                    }
                })),
            );

        let mut stage_items = div().flex().flex_col().gap(px(12.0)).pb(px(16.0));
        stage_items = stage_items.child(
            section_card()
                .gap(px(12.0))
                .child(hero_header)
                .child(composer_row)
                .child(quick_prompts),
        );

        if let Some(ref preview) = self.concierge_preview {
            stage_items = stage_items.child(spring_entrance(
                "concierge-preview-card",
                0.0,
                8.0,
                self.render_route_preview_card(preview, cx)
                    .into_any_element(),
            ));
        }

        let mut feed_rows = div().flex().flex_col().gap(px(10.0));
        if data.concierge_tasks.is_empty() {
            feed_rows = feed_rows.child(empty_state(
                l.s("concierge.feed_empty"),
                l.s("concierge.feed_empty_hint"),
            ));
        } else {
            for (idx, task) in data.concierge_tasks.iter().enumerate() {
                let is_running = task.status == "running" || task.status == "queued";
                let (st_label, st_tone) = match task.status.as_str() {
                    "running" | "queued" => (l.s("concierge.task_running"), BadgeTone::Warning),
                    "completed" => (l.s("concierge.done"), BadgeTone::Success),
                    "needs_attention" => (l.s("concierge.queued_inbox"), BadgeTone::Gold),
                    _ => (l.s("concierge.failed"), BadgeTone::Danger),
                };
                let task_id = task.id.clone();
                let task_prompt = task.prompt.clone();
                let task_agent = task.agent_id.clone();
                let task_client = task.target_client.clone();
                let is_correcting = self
                    .concierge_correcting_task_id
                    .as_deref()
                    .is_some_and(|cid| cid == task.id);

                let mut meta_bar = div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.0))
                    .child(tag_chip(format!("Bot: {}", task.agent_name)))
                    .child(tag_chip(format!(
                        "{} · {}",
                        client_label(l, &task.target_client),
                        short_sess(l, &task.target_session_id)
                    )))
                    .child(tag_chip(mode_label(l, &task.mode)));

                if let Some(ref prev_cli) = task.switched_from_client {
                    meta_bar = meta_bar.child(status_badge(
                        l.f(
                            "concierge.handoff_from",
                            &[("client", &client_label(l, prev_cli))],
                        ),
                        BadgeTone::Gold,
                    ));
                }
                if task.was_corrected {
                    meta_bar = meta_bar.child(status_badge(
                        l.s("concierge.learned_correction"),
                        BadgeTone::Success,
                    ));
                }

                let mut card = inset_panel()
                    .gap(px(8.0))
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
                                    .gap(px(8.0))
                                    .min_w(px(0.0))
                                    .child(orb_mini_indicator(
                                        format!("feed-orb-{}", task.id),
                                        is_running,
                                    ))
                                    .child(
                                        div()
                                            .text_size(typography::control_size())
                                            .font_weight(typography::WEIGHT_MEDIUM)
                                            .text_color(colors::ink())
                                            .child(task.prompt.clone()),
                                    ),
                            )
                            .child(status_badge(st_label, st_tone)),
                    )
                    .child(meta_bar)
                    .child(
                        div()
                            .text_size(typography::meta_size())
                            .text_color(colors::muted())
                            .child(if task.elapsed_ms > 0 {
                                format!("{} · {} ms", task.step_label, task.elapsed_ms)
                            } else {
                                task.step_label.clone()
                            }),
                    );

                if let Some(ref preview_text) = task.result_preview {
                    card = card.child(
                        div()
                            .p(px(10.0))
                            .rounded(layout::radius_control())
                            .bg(colors::surface())
                            .border_1()
                            .border_color(colors::border())
                            .text_size(typography::body_size())
                            .text_color(colors::ink())
                            .child(preview_text.clone()),
                    );
                }

                if !is_running {
                    let toggle_id = task_id.clone();
                    let retry_prompt = task_prompt.clone();
                    let retry_agent = task_agent.clone();
                    let retry_client = task_client.clone();

                    let mut action_row =
                        div().flex().flex_wrap().items_center().gap(px(6.0)).child(
                            ghost_button(
                                format!("btn-retry-{}", task.id),
                                l.s("concierge.re_run"),
                                ControlSize::Sm,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.prefill_concierge_prompt(
                                        &retry_prompt,
                                        retry_agent.clone(),
                                        Some(retry_client.clone()),
                                        None,
                                        window,
                                        cx,
                                    );
                                },
                            )),
                        );

                    if !data.agents.is_empty() {
                        action_row = action_row.child(
                            ghost_button(
                                format!("btn-corr-toggle-{}", task.id),
                                if is_correcting {
                                    l.s("concierge.hide_correction")
                                } else {
                                    l.s("concierge.correct_route")
                                },
                                ControlSize::Sm,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    if this.concierge_correcting_task_id.as_deref()
                                        == Some(toggle_id.as_str())
                                    {
                                        this.concierge_correcting_task_id = None;
                                    } else {
                                        this.concierge_correcting_task_id = Some(toggle_id.clone());
                                    }
                                    cx.notify();
                                },
                            )),
                        );
                    }

                    if is_correcting {
                        for bot in &data.agents {
                            let bid = bot.agent.id.clone();
                            let bname = bot.agent.name.clone();
                            let p_clone = task_prompt.clone();
                            action_row = action_row.child(
                                secondary_button(
                                    format!("btn-corr-{}-{}", task.id, bot.agent.id),
                                    format!("→ {}", bot.agent.name),
                                    ControlSize::Sm,
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        let _ = dispatch_ui_action(
                                            &this.endpoint,
                                            "concierge_correct_route",
                                            json!({
                                                "prompt": p_clone,
                                                "agent_id": bid,
                                            }),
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
                                    },
                                )),
                            );
                        }
                    }

                    card = card.child(action_row);
                }

                feed_rows = feed_rows.child(apple_stagger_card(
                    format!("concierge-feed-{}", task.id),
                    idx,
                    card.into_any_element(),
                ));
            }
        }

        stage_items = stage_items.child(
            section_card()
                .child(section_header(l.s("concierge.feed_title"), None))
                .child(feed_rows),
        );

        div()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .child(scroll_area("concierge-main-scroll", stage_items))
    }

    fn render_route_preview_card(
        &self,
        preview: &ConciergeRoutePreviewData,
        cx: &mut Context<Self>,
    ) -> Div {
        let l = self.locale();
        let data = &self.status.data;

        let conf_text = if preview.auto_detected {
            l.f(
                "concierge.auto_confidence",
                &[("percent", &preview.confidence)],
            )
        } else {
            l.s("concierge.locked_choice").to_string()
        };

        let mut bot_pills = div().flex().flex_wrap().items_center().gap(px(6.0));
        for bot in &data.agents {
            let is_sel = preview.selected_agent_id.as_deref() == Some(bot.agent.id.as_str());
            let bid = bot.agent.id.clone();
            let auto_id = preview.selected_agent_id.clone();
            let btn = if is_sel {
                primary_button(
                    format!("prev-bot-{}", bot.agent.id),
                    bot.agent.name.clone(),
                    ControlSize::Sm,
                )
            } else {
                secondary_button(
                    format!("prev-bot-{}", bot.agent.id),
                    bot.agent.name.clone(),
                    ControlSize::Sm,
                )
            };
            bot_pills = bot_pills.child(btn.on_click(cx.listener(move |this, _, _, cx| {
                if auto_id.as_deref() != Some(bid.as_str()) {
                    this.concierge_was_corrected = true;
                }
                this.concierge_override_agent_id = Some(bid.clone());
                this.concierge_override_session_id = None;
                this.request_concierge_preview(cx);
            })));
        }

        let mut client_pills = div().flex().flex_wrap().items_center().gap(px(6.0));
        for cli in &preview.available_clients {
            let is_sel = preview.target_client == *cli;
            let cli_owned = cli.clone();
            let cli_ready = data
                .clients
                .iter()
                .find(|c| c.client == *cli)
                .is_some_and(|c| c.cli_available);
            let label = if cli_ready {
                format!("{} ●", client_label(l, cli))
            } else {
                client_label(l, cli).to_string()
            };
            let btn = if is_sel {
                primary_button(format!("prev-cli-{cli}"), label, ControlSize::Sm)
            } else {
                secondary_button(format!("prev-cli-{cli}"), label, ControlSize::Sm)
            };
            client_pills = client_pills.child(btn.on_click(cx.listener(move |this, _, _, cx| {
                this.concierge_override_client = Some(cli_owned.clone());
                this.concierge_override_session_id = None;
                this.concierge_override_mode = None;
                this.request_concierge_preview(cx);
            })));
        }

        let modes = [
            ("memory_answer", l.s("concierge.memory_first")),
            ("resume_latest_session", l.s("concierge.run_cli_session")),
            ("queue_client_inbox", l.s("concierge.queue_inbox")),
        ];
        let mut mode_pills = div().flex().flex_wrap().items_center().gap(px(6.0));
        for (m_key, m_lbl) in modes {
            let is_sel = preview.mode == m_key
                || (m_key == "resume_latest_session" && preview.mode == "switch_client_handoff");
            let m_owned = m_key.to_string();
            let btn = if is_sel {
                primary_button(format!("prev-mode-{m_key}"), m_lbl, ControlSize::Sm)
            } else {
                ghost_button(format!("prev-mode-{m_key}"), m_lbl, ControlSize::Sm)
            };
            mode_pills = mode_pills.child(btn.on_click(cx.listener(move |this, _, _, cx| {
                this.concierge_override_mode = Some(m_owned.clone());
                this.request_concierge_preview(cx);
            })));
        }

        // Explicit human safety control (Read-Only default vs Workspace-Write opt-in)
        let safety_row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.0))
            .child(
                div()
                    .text_size(typography::meta_size())
                    .text_color(colors::muted())
                    .child(l.s("concierge.safety")),
            )
            .child(
                if !self.concierge_allow_write {
                    primary_button("prev-safe-ro", l.s("concierge.read_only"), ControlSize::Sm)
                } else {
                    ghost_button("prev-safe-ro", l.s("concierge.read_only"), ControlSize::Sm)
                }
                .on_click(cx.listener(|this, _, _, cx| {
                    this.concierge_allow_write = false;
                    this.request_concierge_preview(cx);
                })),
            )
            .child(
                if self.concierge_allow_write {
                    primary_button(
                        "prev-safe-rw",
                        l.s("concierge.allow_writes"),
                        ControlSize::Sm,
                    )
                } else {
                    ghost_button(
                        "prev-safe-rw",
                        l.s("concierge.allow_writes"),
                        ControlSize::Sm,
                    )
                }
                .on_click(cx.listener(|this, _, _, cx| {
                    this.concierge_allow_write = true;
                    this.request_concierge_preview(cx);
                })),
            );

        let cli_status_badge = if preview.client_cli_available {
            status_badge(l.s("concierge.cli_ready"), BadgeTone::Success)
        } else {
            status_badge(l.s("concierge.cli_missing"), BadgeTone::Warning)
        };

        let mut session_box = inset_panel()
            .gap(px(4.0))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(typography::meta_size())
                            .font_weight(typography::WEIGHT_MEDIUM)
                            .text_color(colors::ink())
                            .child(format!(
                                "{}：{} ({})",
                                l.s("concierge.target_session"),
                                client_label(l, &preview.target_client),
                                short_sess(l, &preview.target_session_id)
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(cli_status_badge)
                            .child(status_badge(
                                mode_label(l, &preview.mode),
                                if preview.mode == "switch_client_handoff" {
                                    BadgeTone::Warning
                                } else {
                                    BadgeTone::Neutral
                                },
                            )),
                    ),
            )
            .child(
                div()
                    .text_size(typography::meta_size())
                    .text_color(colors::muted())
                    .child(preview.target_session_summary.clone()),
            );

        if let Some(ref wd) = preview.working_dir {
            session_box = session_box.child(
                div()
                    .text_size(typography::meta_size())
                    .text_color(colors::muted())
                    .child(format!("{}：{wd}", l.s("concierge.working_dir"))),
            );
        }

        let mut card = section_card()
            .border_color(colors::gold())
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(fuli_icon("sparkles", 15.0, colors::gold()))
                            .child(
                                div()
                                    .text_size(typography::control_size())
                                    .font_weight(typography::WEIGHT_STRONG)
                                    .text_color(colors::ink())
                                    .child(l.s("concierge.preview_title")),
                            ),
                    )
                    .child(status_badge(
                        conf_text,
                        if preview.auto_detected {
                            BadgeTone::Gold
                        } else {
                            BadgeTone::Success
                        },
                    )),
            )
            .child(
                div()
                    .text_size(typography::meta_size())
                    .text_color(colors::muted())
                    .child(preview.reason.clone()),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(typography::meta_size())
                            .font_weight(typography::WEIGHT_MEDIUM)
                            .text_color(colors::muted())
                            .child(l.s("concierge.step_target_bot")),
                    )
                    .child(bot_pills),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(typography::meta_size())
                            .font_weight(typography::WEIGHT_MEDIUM)
                            .text_color(colors::muted())
                            .child(l.s("concierge.step_client")),
                    )
                    .child(client_pills),
            )
            .child(session_box)
            .child(safety_row);

        if preview.can_answer_from_memory {
            card = card.child(status_badge(
                l.s("concierge.memory_hit"),
                BadgeTone::Success,
            ));
        }

        if let Some(ref brief) = preview.handoff_brief_preview {
            card = card.child(
                div()
                    .p(px(10.0))
                    .rounded(layout::radius_control())
                    .bg(colors::subtle())
                    .border_1()
                    .border_color(colors::gold())
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(typography::meta_size())
                            .font_weight(typography::WEIGHT_STRONG)
                            .text_color(colors::gold())
                            .child(l.s("concierge.handoff_brief")),
                    )
                    .child(
                        div()
                            .text_size(typography::meta_size())
                            .text_color(colors::ink())
                            .child(brief.clone()),
                    ),
            );
        }

        card.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .pt(px(4.0))
                .child(mode_pills)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            ghost_button("btn-prev-cancel", l.s("common.cancel"), ControlSize::Md)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.concierge_preview = None;
                                    this.concierge_was_corrected = false;
                                    this.concierge_allow_write = false;
                                    cx.notify();
                                })),
                        )
                        .child(
                            primary_button(
                                "btn-prev-confirm",
                                l.s("concierge.confirm_dispatch"),
                                ControlSize::Md,
                            )
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.dispatch_concierge_now(window, cx);
                                },
                            )),
                        ),
                ),
        )
    }

    fn render_concierge_task_sidebar(&self, cx: &mut Context<Self>) -> Div {
        let l = self.locale();
        let data = &self.status.data;
        let running_count = self.running_concierge_count();

        let mut active_list = div().flex().flex_col().gap(px(8.0));
        if data.concierge_tasks.is_empty() {
            active_list = active_list.child(
                inset_panel()
                    .gap(px(4.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(orb_mini_indicator("side-idle-orb", false))
                            .child(
                                div()
                                    .text_size(typography::control_size())
                                    .font_weight(typography::WEIGHT_MEDIUM)
                                    .text_color(colors::ink())
                                    .child(l.s("concierge.no_running")),
                            ),
                    )
                    .child(
                        div()
                            .text_size(typography::meta_size())
                            .text_color(colors::muted())
                            .child(l.s("concierge.no_running_hint")),
                    ),
            );
        } else {
            for task in data.concierge_tasks.iter().take(5) {
                let is_running = task.status == "running" || task.status == "queued";
                let ratio = if is_running { 0.62 } else { 1.0 };
                let bar_color = if is_running {
                    colors::gold()
                } else if task.status == "completed" {
                    colors::success()
                } else {
                    colors::warning()
                };

                active_list = active_list.child(
                    inset_panel()
                        .gap(px(6.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .min_w(px(0.0))
                                        .child(orb_mini_indicator(
                                            format!("side-task-orb-{}", task.id),
                                            is_running,
                                        ))
                                        .child(
                                            div()
                                                .text_size(typography::control_size())
                                                .font_weight(typography::WEIGHT_MEDIUM)
                                                .text_color(colors::ink())
                                                .child(task.agent_name.clone()),
                                        ),
                                )
                                .child(tag_chip(client_label(l, &task.target_client))),
                        )
                        .child(
                            div()
                                .text_size(typography::meta_size())
                                .text_color(colors::ink())
                                .child(task.prompt.chars().take(48).collect::<String>()),
                        )
                        .child(progress_bar_animated(
                            format!("side-task-bar-{}", task.id),
                            ratio,
                            bar_color,
                        ))
                        .child(
                            div()
                                .text_size(typography::meta_size())
                                .text_color(colors::muted())
                                .child(task.step_label.clone()),
                        ),
                );
            }
        }

        let mut radar_list = div().flex().flex_col().gap(px(8.0));
        if data.bot_session_ledgers.is_empty() {
            radar_list = radar_list.child(
                div()
                    .text_size(typography::meta_size())
                    .text_color(colors::muted())
                    .child(l.s("concierge.no_bots_hint")),
            );
        } else {
            for ledger in &data.bot_session_ledgers {
                let presence = if ledger.latest_session.is_some() {
                    AvatarPresence::Online
                } else {
                    AvatarPresence::None
                };
                let aid = ledger.agent_id.clone();
                let aname = ledger.agent_name.clone();
                let latest_cli = ledger
                    .latest_session
                    .as_ref()
                    .map(|s| s.client_id.clone())
                    .unwrap_or_else(|| "claude-code".to_string());
                let latest_sid = ledger.latest_session.as_ref().map(|s| s.session_id.clone());

                let session_line = match &ledger.latest_session {
                    Some(s) => format!(
                        "{} ({}) · {}",
                        client_label(l, &s.client_id),
                        short_sess(l, &s.session_id),
                        s.summary
                    ),
                    None => l.s("concierge.no_sessions_yet").to_string(),
                };

                let ws_line = match (
                    &ledger.active_workstream_title,
                    &ledger.active_workstream_state,
                ) {
                    (Some(title), Some(st)) => Some(l.f(
                        "concierge.workstream_state",
                        &[("title", title), ("state", st)],
                    )),
                    (Some(title), None) => {
                        Some(l.f("concierge.workstream_active", &[("title", title)]))
                    }
                    _ => None,
                };

                let aid_resume = aid.clone();
                let aname_resume = aname.clone();
                let cli_resume = latest_cli.clone();
                let sid_resume = latest_sid.clone();

                let aid_switch = aid.clone();
                let aname_switch = aname.clone();
                let alt_cli = pick_alternate_client(&latest_cli).to_string();
                let alt_cli_label = client_label(l, &alt_cli);

                let mut row = inset_panel()
                    .gap(px(6.0))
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
                                    .gap(px(8.0))
                                    .min_w(px(0.0))
                                    .child(fuli_avatar(
                                        format!("radar-av-{}", ledger.agent_id),
                                        &ledger.agent_name,
                                        AvatarSize::Sm,
                                        presence,
                                    ))
                                    .child(
                                        div()
                                            .text_size(typography::control_size())
                                            .font_weight(typography::WEIGHT_STRONG)
                                            .text_color(colors::ink())
                                            .child(ledger.agent_name.clone()),
                                    ),
                            )
                            .child(tag_chip(format!(
                                "{} {}",
                                ledger.recent_sessions.len(),
                                l.s("concierge.session_short")
                            ))),
                    )
                    .child(
                        div()
                            .text_size(typography::meta_size())
                            .text_color(colors::muted())
                            .child(session_line),
                    );

                if let Some(wl) = ws_line {
                    row = row.child(
                        div()
                            .text_size(typography::meta_size())
                            .text_color(colors::ink())
                            .child(wl),
                    );
                }

                let mut btn_row = div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.0))
                    .pt(px(2.0))
                    .child(
                        secondary_button(
                            format!("btn-radar-resume-{}", ledger.agent_id),
                            l.s("concierge.resume_latest"),
                            ControlSize::Sm,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.prefill_concierge_prompt(
                                    &this.locale().f(
                                        "concierge.prompt_resume_bot",
                                        &[("name", &aname_resume)],
                                    ),
                                    Some(aid_resume.clone()),
                                    Some(cli_resume.clone()),
                                    sid_resume.clone(),
                                    window,
                                    cx,
                                );
                            },
                        )),
                    )
                    .child(
                        ghost_button(
                            format!("btn-radar-switch-{}", ledger.agent_id),
                            l.f("concierge.switch_to", &[("client", &alt_cli_label)]),
                            ControlSize::Sm,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.prefill_concierge_prompt(
                                    &this.locale().f(
                                        "concierge.prompt_switch_bot",
                                        &[("client", &alt_cli_label), ("name", &aname_switch)],
                                    ),
                                    Some(aid_switch.clone()),
                                    Some(alt_cli.clone()),
                                    None,
                                    window,
                                    cx,
                                );
                            },
                        )),
                    );

                if let Some(ref sid_for_copy) = latest_sid {
                    let cmd_str = session_resume_command(&latest_cli, sid_for_copy);
                    btn_row = btn_row.child(
                        ghost_button(
                            format!("btn-radar-copy-{}", ledger.agent_id),
                            l.s("concierge.copy_cli"),
                            ControlSize::Sm,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(cmd_str.clone()));
                            let msg = this.locale().s("concierge.resume_copied");
                            this.push_toast(msg, BadgeTone::Success, cx);
                        })),
                    );
                }

                row = row.child(btn_row);
                radar_list = radar_list.child(row);
            }
        }

        let sidebar_col = div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .pb(px(16.0))
            .child(
                section_card()
                    .child(section_header(
                        if running_count > 0 {
                            format!("{} ({running_count})", l.s("concierge.running_tasks"))
                        } else {
                            l.s("concierge.recent_tasks").to_string()
                        },
                        None,
                    ))
                    .child(active_list),
            )
            .child(
                section_card()
                    .child(section_header(
                        l.s("concierge.bot_sessions"),
                        Some(
                            secondary_button(
                                "btn-sync-local-sessions",
                                l.s("concierge.sync_local"),
                                ControlSize::Sm,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.sync_local_sessions_now(cx);
                            }))
                            .into_any_element(),
                        ),
                    ))
                    .child(radar_list),
            );

        div()
            .w(px(360.0))
            .flex_shrink_0()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .child(scroll_area("concierge-side-scroll", sidebar_col))
    }
}
