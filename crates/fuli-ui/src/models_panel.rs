//! 设置 › 检索模型：看有哪些本地检索模型、下载、删除、换着用。
//!
//! Self-contained GPUI entity like [`crate::kb_sources::KbSourcesPanel`]: `main.rs`
//! creates it and places it. It talks to `fuli-context` through the `embedding_model*`
//! UI actions and polls while a download or re-embedding pass is running. Text helpers
//! are plain functions so they are unit-tested.

use std::time::Duration;

use fuli_ui_kit::{
    BadgeTone, ControlSize, colors, ghost_button, notice_banner, primary_button, progress_bar,
    secondary_button, section_card, status_badge, typography,
};
use gpui_kit::*;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::state::dispatch_ui_action;

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub struct DownloadInfo {
    pub state: String,
    pub done: u64,
    pub total: u64,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct ModelRow {
    pub id: String,
    pub name: String,
    pub bytes: u64,
    pub license_plain: String,
    #[serde(default)]
    pub license_note: String,
    pub needs_consent: bool,
    pub fit_for: String,
    pub note: String,
    pub is_default: bool,
    pub installed: bool,
    pub deletable: bool,
    pub current: bool,
    #[serde(default)]
    pub download: Option<DownloadInfo>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub struct Reembed {
    pub done: u64,
    pub total: u64,
    pub running: bool,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub struct ModelsData {
    pub models: Vec<ModelRow>,
    #[serde(default)]
    pub active: Option<String>,
    #[serde(default)]
    pub reembed: Option<Reembed>,
}

impl ModelsData {
    /// Something is moving, so the panel keeps refreshing.
    pub fn busy(&self) -> bool {
        self.reembed.as_ref().is_some_and(|r| r.running)
            || self
                .models
                .iter()
                .any(|m| m.download.as_ref().is_some_and(|d| d.state == "running"))
    }
}

/// `123 MB` / `1.2 GB`, rounded the way people read file sizes.
pub fn human_size(bytes: u64) -> String {
    let mb = bytes as f64 / 1_000_000.0;
    if mb >= 1000.0 {
        format!("{:.1} GB", mb / 1000.0)
    } else {
        format!("{:.0} MB", mb.max(1.0))
    }
}

pub fn reembed_line(r: &Reembed) -> String {
    if r.running {
        format!("正在重新整理 {}/{} 条", r.done, r.total)
    } else {
        format!("已整理好 {} 条", r.total)
    }
}

pub fn download_line(d: &DownloadInfo) -> String {
    match d.state.as_str() {
        "running" => format!("正在下载 {} / {}", human_size(d.done), human_size(d.total)),
        "failed" => format!("没下完：{}", d.error.as_deref().unwrap_or("出错了")),
        "cancelled" => "已暂停，再点下载会接着下".to_string(),
        _ => "下载好了".to_string(),
    }
}

pub struct ModelsPanel {
    endpoint: String,
    data: ModelsData,
    notice: Option<(BadgeTone, String)>,
    /// Model whose license terms are open for "我同意".
    consent_for: Option<String>,
    poll: Option<Task<()>>,
}

impl ModelsPanel {
    pub fn new(endpoint: String, cx: &mut Context<Self>) -> Self {
        let mut panel = Self {
            endpoint,
            data: ModelsData::default(),
            notice: None,
            consent_for: None,
            poll: None,
        };
        panel.reload(cx);
        panel
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        match dispatch_ui_action(&self.endpoint, "embedding_models", json!({})) {
            Ok(v) => self.apply(v, cx),
            Err(e) => self.notice = Some((BadgeTone::Danger, format!("读不到模型列表：{e}"))),
        }
        cx.notify();
    }

    fn apply(&mut self, v: Value, cx: &mut Context<Self>) {
        if let Ok(d) = serde_json::from_value::<ModelsData>(v) {
            self.data = d;
        }
        if self.data.busy() && self.poll.is_none() {
            self.poll = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(700))
                        .await;
                    let keep = this
                        .update(cx, |p, cx| {
                            if let Ok(v) =
                                dispatch_ui_action(&p.endpoint, "embedding_models", json!({}))
                                && let Ok(d) = serde_json::from_value::<ModelsData>(v)
                            {
                                p.data = d;
                            }
                            cx.notify();
                            p.data.busy()
                        })
                        .unwrap_or(false);
                    if !keep {
                        break;
                    }
                }
                let _ = this.update(cx, |p, _| p.poll = None);
            }));
        }
    }

    fn finish(&mut self, res: Result<Value, String>, ok: Option<&str>, cx: &mut Context<Self>) {
        match res {
            Ok(v) => {
                self.notice = ok.map(|m| (BadgeTone::Success, m.to_string()));
                self.apply(v, cx);
            }
            Err(e) => self.notice = Some((BadgeTone::Danger, format!("没成功：{e}"))),
        }
        cx.notify();
    }

    fn download(&mut self, id: String, agreed: bool, cx: &mut Context<Self>) {
        self.consent_for = None;
        let payload = json!({ "id": id, "agree_license": agreed });
        let res = dispatch_ui_action(&self.endpoint, "embedding_model_download", payload);
        self.finish(res, None, cx);
    }

    fn cancel(&mut self, id: String, cx: &mut Context<Self>) {
        let res = dispatch_ui_action(
            &self.endpoint,
            "embedding_model_cancel",
            json!({ "id": id }),
        );
        self.finish(res, None, cx);
    }

    fn delete(&mut self, id: String, cx: &mut Context<Self>) {
        let res = dispatch_ui_action(
            &self.endpoint,
            "embedding_model_delete",
            json!({ "id": id }),
        );
        self.finish(res, Some("已删除，空间已经还给电脑"), cx);
    }

    fn use_model(&mut self, id: String, cx: &mut Context<Self>) {
        let res = dispatch_ui_action(&self.endpoint, "embedding_model_use", json!({ "id": id }));
        self.finish(res, Some("换好了，正在用新模型重新整理知识"), cx);
    }

    fn model_card(&self, i: usize, m: &ModelRow, cx: &mut Context<Self>) -> Div {
        let mut badges = div().flex().items_center().gap(px(6.0));
        if m.current {
            badges = badges.child(status_badge("正在用", BadgeTone::Success));
        } else if m.installed {
            badges = badges.child(status_badge("已下载", BadgeTone::Neutral));
        }
        if m.is_default {
            badges = badges.child(status_badge("默认", BadgeTone::Neutral));
        }
        let title = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(
                div()
                    .text_size(typography::card_title_size())
                    .font_weight(typography::WEIGHT_STRONG)
                    .text_color(colors::ink())
                    .child(m.name.clone()),
            )
            .child(badges);
        let facts = div()
            .flex()
            .flex_wrap()
            .gap_x(px(16.0))
            .gap_y(px(2.0))
            .text_size(typography::meta_size())
            .text_color(colors::muted())
            .child(format!("适合：{}", m.fit_for))
            .child(format!("大小：{}", human_size(m.bytes)))
            .child(format!("许可：{}", m.license_plain));

        let downloading = m.download.as_ref().filter(|d| d.state == "running");
        let mut actions = div().flex().items_center().gap(px(8.0));
        let id = m.id.clone();
        if downloading.is_some() {
            actions = actions.child(
                ghost_button(("model-cancel", i), "暂停", ControlSize::Sm)
                    .on_click(cx.listener(move |this, _, _, cx| this.cancel(id.clone(), cx))),
            );
        } else if !m.installed {
            let needs = m.needs_consent;
            let label = if m.download.as_ref().is_some_and(|d| d.state != "done") {
                "继续下载"
            } else {
                "下载"
            };
            actions = actions.child(
                primary_button(("model-download", i), label, ControlSize::Sm).on_click(
                    cx.listener(move |this, _, _, cx| {
                        if needs {
                            this.consent_for = Some(id.clone());
                            cx.notify();
                        } else {
                            this.download(id.clone(), false, cx);
                        }
                    }),
                ),
            );
        } else if !m.current {
            let del = m.id.clone();
            actions = actions.child(
                secondary_button(("model-use", i), "设为当前", ControlSize::Sm)
                    .on_click(cx.listener(move |this, _, _, cx| this.use_model(id.clone(), cx))),
            );
            if m.deletable {
                actions = actions.child(
                    ghost_button(("model-delete", i), "删除", ControlSize::Sm)
                        .on_click(cx.listener(move |this, _, _, cx| this.delete(del.clone(), cx))),
                );
            }
        }

        let mut card = section_card()
            .gap(px(10.0))
            .child(title)
            .child(
                div()
                    .text_size(typography::body_size())
                    .text_color(colors::ink())
                    .child(m.note.clone()),
            )
            .child(facts);

        if let Some(d) = &m.download
            && d.state != "done"
        {
            let ratio = if d.total > 0 {
                d.done as f32 / d.total as f32
            } else {
                0.0
            };
            let tone = if d.state == "failed" {
                BadgeTone::Danger
            } else {
                BadgeTone::Gold
            };
            card = card.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(progress_bar(ratio, tone))
                    .child(
                        div()
                            .text_size(typography::meta_size())
                            .text_color(if d.state == "failed" {
                                colors::danger()
                            } else {
                                colors::muted()
                            })
                            .child(download_line(d)),
                    ),
            );
        }

        if self.consent_for.as_deref() == Some(m.id.as_str()) {
            let yes = m.id.clone();
            let terms = if m.license_note.is_empty() {
                m.license_plain.clone()
            } else {
                m.license_note.clone()
            };
            card = card.child(
                div()
                    .p(px(12.0))
                    .rounded(fuli_ui_kit::layout::radius_control())
                    .bg(colors::subtle())
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_size(typography::control_size())
                            .text_color(colors::ink())
                            .child(format!(
                                "这个模型用的是 {}。下载前请先看一下它的条款：{terms}",
                                m.license_plain
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(8.0))
                            .child(
                                primary_button(
                                    ("model-agree", i),
                                    "我同意，开始下载",
                                    ControlSize::Sm,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| this.download(yes.clone(), true, cx),
                                )),
                            )
                            .child(
                                ghost_button(("model-disagree", i), "先不下", ControlSize::Sm)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.consent_for = None;
                                        cx.notify();
                                    })),
                            ),
                    ),
            );
        } else {
            card = card.child(actions);
        }
        card
    }
}

impl Render for ModelsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut col = div().w_full().flex().flex_col().gap(px(12.0)).child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .text_size(typography::section_size())
                        .font_weight(typography::WEIGHT_STRONG)
                        .text_color(colors::ink())
                        .child("检索模型"),
                )
                .child(
                    div()
                        .text_size(typography::meta_size())
                        .text_color(colors::muted())
                        .child("找知识时用来理解意思的小模型，全在本机运行。不用时会自动从内存里卸掉。"),
                ),
        );
        if let Some((tone, msg)) = &self.notice {
            col = col.child(notice_banner(*tone, msg.clone(), ""));
        }
        if let Some(r) = self.data.reembed.as_ref().filter(|r| r.running) {
            let ratio = if r.total > 0 {
                r.done as f32 / r.total as f32
            } else {
                0.0
            };
            col = col.child(
                section_card()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(typography::control_size())
                            .text_color(colors::ink())
                            .child(reembed_line(r)),
                    )
                    .child(progress_bar(ratio, BadgeTone::Gold))
                    .child(
                        div()
                            .text_size(typography::meta_size())
                            .text_color(colors::muted())
                            .child(
                                "换了模型，旧的整理结果不能混用。整理完之前，查找会先按关键词来。",
                            ),
                    ),
            );
        }
        if self.data.models.is_empty() && self.notice.is_none() {
            col = col.child(
                div()
                    .text_size(typography::control_size())
                    .text_color(colors::muted())
                    .child("正在读取…"),
            );
        }
        let models = self.data.models.clone();
        for (i, m) in models.iter().enumerate() {
            col = col.child(self.model_card(i, m, cx));
        }
        col
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: the gpui glob would shadow `#[test]` with gpui's test macro.
    use super::{DownloadInfo, ModelsData, Reembed, download_line, human_size, reembed_line};

    #[test]
    fn sizes_read_like_file_sizes() {
        assert_eq!(human_size(123_549_550), "124 MB");
        assert_eq!(human_size(624_951_244), "625 MB");
        assert_eq!(human_size(1_260_000_000), "1.3 GB");
        assert_eq!(human_size(10), "1 MB");
    }

    #[test]
    fn progress_lines_are_plain() {
        let r = Reembed {
            done: 120,
            total: 287,
            running: true,
        };
        assert_eq!(reembed_line(&r), "正在重新整理 120/287 条");
        let d = DownloadInfo {
            state: "running".into(),
            done: 45_000_000,
            total: 123_000_000,
            error: None,
        };
        assert_eq!(download_line(&d), "正在下载 45 MB / 123 MB");
        let f = DownloadInfo {
            state: "failed".into(),
            error: Some("断网了".into()),
            ..d.clone()
        };
        assert!(download_line(&f).contains("断网了"));
    }

    #[test]
    fn parses_daemon_list_and_knows_when_busy() {
        let v = r#"{"models": [{
            "id": "a", "name": "A", "bytes": 1, "license": "MIT", "license_plain": "MIT，可以自由使用",
            "license_note": "", "needs_consent": false, "fit_for": "大多数人", "note": "默认",
            "is_default": true, "installed": false, "deletable": false, "current": false, "chosen": true,
            "download": { "state": "running", "done": 1, "total": 2, "error": null }
        }], "active": null, "reembed": null}"#;
        let d: ModelsData = serde_json::from_str(v).unwrap();
        assert!(d.busy());
        let idle = ModelsData {
            reembed: Some(Reembed {
                done: 3,
                total: 3,
                running: false,
            }),
            ..Default::default()
        };
        assert!(!idle.busy());
    }
}
