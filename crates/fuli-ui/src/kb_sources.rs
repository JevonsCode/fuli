//! 项目页里的“也查这些来源”：连接本地文件夹、Git 仓库、飞书、Notion，只读、按项目挂载。
//!
//! Self-contained GPUI entity so `main.rs` only has to create it and place it:
//! the panel owns its inputs, talks to `fuli-context` through `kb_source*` UI actions,
//! and shows its own inline notices. Plain wizard logic lives in [`Wizard`] (no GPUI) so
//! it is unit-tested.

use fuli_domain::{KbSourceKind, MountScope};
use fuli_ui_kit::{
    BadgeTone, ControlSize, InputState, colors, divider, empty_state, form_field, ghost_button,
    inset_list_row, notice_banner, primary_button, secondary_button, section_card, section_header,
    status_badge, text_input, typography,
};
use gpui_kit::*;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::state::dispatch_ui_action;

#[derive(Debug, Clone, Deserialize)]
pub struct SourceRow {
    pub kb_id: String,
    pub name: String,
    pub kind: KbSourceKind,
    pub kind_label: String,
    pub status_label: String,
    #[serde(default)]
    pub status_note: String,
    pub needs_reauth: bool,
    pub doc_count: Option<i64>,
    pub mounted: bool,
    #[serde(default)]
    pub scope: MountScope,
    pub project_count: usize,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SampleHit {
    pub title: String,
    #[serde(default)]
    pub snippet: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TestReport {
    pub identity: Identity,
    pub samples: Vec<SampleHit>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Identity {
    pub display_name: String,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Pick,
    Connect,
    Scope,
}

/// Wizard state without any GPUI types.
#[derive(Debug, Clone, PartialEq)]
pub struct Wizard {
    pub step: Step,
    pub kind: Option<KbSourceKind>,
    /// Reusing a connection from another project: skip straight to the scope step.
    pub reuse_kb_id: Option<String>,
    pub login_id: Option<String>,
    pub logged_in: bool,
    pub tested: Option<TestSummary>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TestSummary {
    pub ok: bool,
    pub headline: String,
    pub samples: Vec<(String, String)>,
}

impl Default for Wizard {
    fn default() -> Self {
        Self {
            step: Step::Pick,
            kind: None,
            reuse_kb_id: None,
            login_id: None,
            logged_in: false,
            tested: None,
        }
    }
}

pub fn kind_title(kind: KbSourceKind) -> &'static str {
    match kind {
        KbSourceKind::LocalMarkdown => "本地文件夹",
        KbSourceKind::GitRepo => "Git 仓库",
        KbSourceKind::Feishu => "飞书",
        KbSourceKind::Notion => "Notion",
    }
}

pub fn kind_blurb(kind: KbSourceKind) -> &'static str {
    match kind {
        KbSourceKind::LocalMarkdown => "Markdown 笔记或 Obsidian 库，在本机读取",
        KbSourceKind::GitRepo => "仓库里的 README、docs 和设计记录",
        KbSourceKind::Feishu => "飞书云文档和知识库，用时实时查询",
        KbSourceKind::Notion => "Notion 页面，用时实时查询",
    }
}

pub fn scope_hint(kind: KbSourceKind) -> &'static str {
    match kind {
        KbSourceKind::LocalMarkdown => {
            "可选。只看某些子文件夹，比如 Projects/Saturn，多个用逗号隔开"
        }
        KbSourceKind::GitRepo => "可选。只看某些路径，比如 docs/**、adr/*.md，多个用逗号隔开",
        KbSourceKind::Feishu => {
            "可选。只要链接里带这些内容的文档，比如知识空间链接，多个用逗号隔开"
        }
        KbSourceKind::Notion => "可选。只查这些页面和它们下面的页面，填页面链接，多个用逗号隔开",
    }
}

fn is_remote(kind: KbSourceKind) -> bool {
    matches!(kind, KbSourceKind::Feishu | KbSourceKind::Notion)
}

impl Wizard {
    pub fn pick(&mut self, kind: KbSourceKind) {
        *self = Self {
            step: Step::Connect,
            kind: Some(kind),
            ..Default::default()
        };
    }

    pub fn reuse(&mut self, kb_id: String, kind: KbSourceKind) {
        *self = Self {
            step: Step::Scope,
            kind: Some(kind),
            reuse_kb_id: Some(kb_id),
            ..Default::default()
        };
    }

    /// Local sources need a path; remote ones need a login or a pasted token.
    pub fn can_continue(&self, path: &str, token: &str) -> bool {
        match self.kind {
            Some(k) if is_remote(k) => self.logged_in || !token.trim().is_empty(),
            Some(_) => !path.trim().is_empty(),
            None => false,
        }
    }

    pub fn scope_from_text(&self, text: &str) -> MountScope {
        let parts: Vec<String> = text
            .split([',', '，', '\n'])
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        match self.kind {
            Some(k) if is_remote(k) => MountScope {
                path_globs: vec![],
                roots: parts,
            },
            _ => MountScope {
                path_globs: parts,
                roots: vec![],
            },
        }
    }

    /// Payload shared by "测试连接" and "保存".
    pub fn payload(
        &self,
        agent_id: &str,
        name: &str,
        path: &str,
        token: &str,
        scope_text: &str,
        sample_query: &str,
    ) -> Value {
        let kind = self.kind.map(|k| k.as_str()).unwrap_or_default();
        let mut p = json!({
            "agent_id": agent_id,
            "kind": kind,
            "name": name.trim(),
            "scope": self.scope_from_text(scope_text),
            "sample_query": sample_query.trim(),
            "config": {},
        });
        if !path.trim().is_empty() {
            p["config"] = json!({ "path": path.trim() });
        }
        if !token.trim().is_empty() {
            p["token"] = json!(token.trim());
        } else if let Some(id) = &self.login_id {
            p["login_id"] = json!(id);
        }
        if let Some(kb) = &self.reuse_kb_id {
            p["kb_id"] = json!(kb);
        }
        p
    }

    pub fn record_test(&mut self, result: Result<TestReport, String>) {
        self.tested = Some(match result {
            Ok(r) => TestSummary {
                ok: true,
                headline: if r.samples.is_empty() {
                    format!(
                        "连上了：{} · {}（这个词没找到内容，换个词试试）",
                        r.identity.display_name, r.identity.detail
                    )
                } else {
                    format!(
                        "连上了：{} · {}",
                        r.identity.display_name, r.identity.detail
                    )
                },
                samples: r
                    .samples
                    .into_iter()
                    .map(|s| (s.title, s.snippet))
                    .collect(),
            },
            Err(e) => TestSummary {
                ok: false,
                headline: format!("没连上：{e}"),
                samples: vec![],
            },
        });
    }
}

pub struct KbSourcesPanel {
    endpoint: String,
    agent_id: Option<String>,
    agent_name: String,
    sources: Vec<SourceRow>,
    open: bool,
    wizard: Wizard,
    notice: Option<(BadgeTone, String)>,
    name_input: Entity<InputState>,
    path_input: Entity<InputState>,
    token_input: Entity<InputState>,
    scope_input: Entity<InputState>,
    sample_input: Entity<InputState>,
}

impl KbSourcesPanel {
    pub fn new(endpoint: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = |ph: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(ph))
        };
        Self {
            endpoint,
            agent_id: None,
            agent_name: String::new(),
            sources: Vec::new(),
            open: false,
            wizard: Wizard::default(),
            notice: None,
            name_input: input("给它起个名字，比如“团队 Wiki”", window, cx),
            path_input: input("文件夹路径，比如 ~/Documents/笔记", window, cx),
            token_input: input("或者粘贴访问令牌（不会显示，也不会存进数据库）", window, cx),
            scope_input: input("留空就是全部", window, cx),
            sample_input: input("随便搜一个词试试", window, cx),
        }
    }

    /// Call when the selected project changes.
    pub fn set_agent(
        &mut self,
        agent_id: Option<String>,
        agent_name: &str,
        cx: &mut Context<Self>,
    ) {
        if self.agent_id != agent_id {
            self.open = false;
            self.wizard = Wizard::default();
            self.notice = None;
        }
        self.agent_id = agent_id;
        self.agent_name = agent_name.to_string();
        self.reload(cx);
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        match dispatch_ui_action(
            &self.endpoint,
            "kb_sources_list",
            json!({ "agent_id": self.agent_id }),
        ) {
            Ok(v) => {
                self.sources = serde_json::from_value(v["sources"].clone()).unwrap_or_default()
            }
            Err(e) => self.notice = Some((BadgeTone::Danger, format!("读不到知识来源：{e}"))),
        }
        cx.notify();
    }

    fn text(&self, input: &Entity<InputState>, cx: &Context<Self>) -> String {
        input.read(cx).value().trim().to_string()
    }

    fn act(
        &mut self,
        action: &str,
        payload: Value,
        ok: &str,
        cx: &mut Context<Self>,
    ) -> Option<Value> {
        let res = dispatch_ui_action(&self.endpoint, action, payload);
        match &res {
            Ok(_) => self.notice = Some((BadgeTone::Success, ok.to_string())),
            Err(e) => self.notice = Some((BadgeTone::Danger, format!("没成功：{e}"))),
        }
        self.reload(cx);
        res.ok()
    }

    fn current_payload(&self, cx: &Context<Self>) -> Value {
        let mut name = self.text(&self.name_input, cx);
        if name.is_empty()
            && let Some(k) = self.wizard.kind
        {
            name = kind_title(k).to_string();
        }
        self.wizard.payload(
            self.agent_id.as_deref().unwrap_or_default(),
            &name,
            &self.text(&self.path_input, cx),
            &self.text(&self.token_input, cx),
            &self.text(&self.scope_input, cx),
            &self.text(&self.sample_input, cx),
        )
    }

    fn reset_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for i in [
            &self.name_input,
            &self.path_input,
            &self.token_input,
            &self.scope_input,
            &self.sample_input,
        ] {
            i.update(cx, |s, cx| s.set_value("", window, cx));
        }
        let name = self.agent_name.clone();
        self.sample_input
            .update(cx, |s, cx| s.set_value(&name, window, cx));
    }

    fn test(&mut self, cx: &mut Context<Self>) {
        let payload = self.current_payload(cx);
        let result = match &self.wizard.reuse_kb_id {
            // Reused connections are already known to work; nothing to test here.
            Some(_) => return,
            None => dispatch_ui_action(&self.endpoint, "kb_source_test", payload)
                .and_then(|v| serde_json::from_value::<TestReport>(v).map_err(|e| e.to_string())),
        };
        self.wizard.record_test(result);
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let payload = self.current_payload(cx);
        let done = if let Some(kb_id) = self.wizard.reuse_kb_id.clone() {
            self.act(
                "kb_source_attach",
                json!({ "agent_id": payload["agent_id"], "kb_id": kb_id, "scope": payload["scope"] }),
                "已加到这个项目",
                cx,
            )
        } else {
            let local = !matches!(
                self.wizard.kind,
                Some(KbSourceKind::Feishu | KbSourceKind::Notion)
            );
            self.act(
                "kb_source_add",
                payload,
                if local {
                    "已保存，正在后台读取内容"
                } else {
                    "已保存，用的时候会实时去查"
                },
                cx,
            )
        };
        if done.is_some() {
            self.open = false;
            self.wizard = Wizard::default();
        }
    }

    fn login(&mut self, cx: &mut Context<Self>) {
        let Some(kind) = self.wizard.kind else { return };
        match dispatch_ui_action(
            &self.endpoint,
            "kb_source_login",
            json!({ "kind": kind.as_str() }),
        ) {
            Ok(v) => {
                self.wizard.login_id = v["login_id"].as_str().map(str::to_string);
                self.notice = Some((
                    BadgeTone::Neutral,
                    "已在浏览器打开登录页，登录完回来点“我登录好了”".into(),
                ));
            }
            Err(e) => self.notice = Some((BadgeTone::Danger, format!("打不开登录：{e}"))),
        }
        cx.notify();
    }

    fn check_login(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.wizard.login_id.clone() else {
            return;
        };
        let state = dispatch_ui_action(
            &self.endpoint,
            "kb_source_login_status",
            json!({ "login_id": id }),
        )
        .map(|v| {
            (
                v["state"].as_str().unwrap_or("").to_string(),
                v["message"].as_str().unwrap_or("").to_string(),
            )
        });
        self.notice = Some(match state {
            Ok((s, _)) if s == "ok" => {
                self.wizard.logged_in = true;
                (BadgeTone::Success, "登录好了".into())
            }
            Ok((s, _)) if s == "waiting" => {
                (BadgeTone::Neutral, "还在等你在浏览器里完成登录".into())
            }
            Ok((_, m)) => (BadgeTone::Danger, format!("登录没完成：{m}")),
            Err(e) => (BadgeTone::Danger, e),
        });
        cx.notify();
    }

    // ---- render ---------------------------------------------------------

    fn render_list(&self, cx: &mut Context<Self>) -> Div {
        let mut list = div().flex().flex_col().gap(px(8.0));
        let mounted: Vec<&SourceRow> = self.sources.iter().filter(|s| s.mounted).collect();
        if mounted.is_empty() {
            list = list.child(empty_state(
                "还没有别的来源",
                "把团队 Wiki、笔记或仓库文档接进来，这个项目的 AI 就能一起查。",
            ));
        }
        for (i, s) in mounted.into_iter().enumerate() {
            let mut sub = format!("{} · {}", s.kind_label, s.status_label);
            if let Some(n) = s.doc_count {
                sub.push_str(&format!(" · {n} 篇"));
            }
            if !s.scope.is_empty() {
                sub.push_str(" · 只看部分内容");
            }
            if s.project_count > 1 {
                sub.push_str(&format!(" · {} 个项目在用", s.project_count));
            }
            let kb_id = s.kb_id.clone();
            let kb_id2 = s.kb_id.clone();
            let mut actions = div().flex().gap(px(6.0)).items_center();
            if s.needs_reauth {
                actions = actions.child(status_badge("需要重新授权", BadgeTone::Warning));
            }
            if s.doc_count.is_some() {
                actions = actions.child(
                    ghost_button(("src-sync", i), "立即更新", ControlSize::Sm).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.act(
                                "kb_source_sync",
                                json!({ "kb_id": kb_id }),
                                "正在后台更新",
                                cx,
                            );
                        }),
                    ),
                );
            }
            let agent = self.agent_id.clone();
            actions = actions.child(
                ghost_button(("src-detach", i), "不再查", ControlSize::Sm).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.act(
                            "kb_source_detach",
                            json!({ "agent_id": agent, "kb_id": kb_id2 }),
                            "这个项目不再查它了（连接还在，别的项目照常用）",
                            cx,
                        );
                    },
                )),
            );
            list = list.child(inset_list_row(
                ("src-row", i),
                s.name.clone(),
                sub,
                false,
                Some(actions.into_any_element()),
            ));
            if !s.status_note.is_empty() && !s.needs_reauth {
                list = list.child(
                    div()
                        .text_size(typography::meta_size())
                        .text_color(colors::muted())
                        .child(s.status_note.clone()),
                );
            }
        }
        list
    }

    fn render_pick(&self, cx: &mut Context<Self>) -> Div {
        let mut col = div().flex().flex_col().gap(px(8.0));
        for (i, kind) in [
            KbSourceKind::LocalMarkdown,
            KbSourceKind::GitRepo,
            KbSourceKind::Feishu,
            KbSourceKind::Notion,
        ]
        .into_iter()
        .enumerate()
        {
            col = col.child(
                inset_list_row(
                    ("src-kind", i),
                    kind_title(kind),
                    kind_blurb(kind),
                    false,
                    None,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.wizard.pick(kind);
                    this.reset_inputs(window, cx);
                    cx.notify();
                })),
            );
        }
        let reusable: Vec<&SourceRow> = self.sources.iter().filter(|s| !s.mounted).collect();
        if !reusable.is_empty() {
            col = col.child(divider()).child(
                div()
                    .text_size(typography::meta_size())
                    .text_color(colors::muted())
                    .child("或者用已经连好的："),
            );
            for (i, s) in reusable.into_iter().enumerate() {
                let (kb_id, kind) = (s.kb_id.clone(), s.kind);
                col = col.child(
                    inset_list_row(
                        ("src-reuse", i),
                        s.name.clone(),
                        format!("{} · {} 个项目在用", s.kind_label, s.project_count),
                        false,
                        None,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.wizard.reuse(kb_id.clone(), kind);
                        this.reset_inputs(window, cx);
                        cx.notify();
                    })),
                );
            }
        }
        col
    }

    fn render_connect(&self, kind: KbSourceKind, cx: &mut Context<Self>) -> Div {
        let mut col = div().flex().flex_col().gap(px(12.0));
        if is_remote(kind) {
            let mut row = div().flex().gap(px(8.0)).child(
                primary_button("src-login", "在浏览器里登录", ControlSize::Md)
                    .on_click(cx.listener(|this, _, _, cx| this.login(cx))),
            );
            if self.wizard.login_id.is_some() && !self.wizard.logged_in {
                row = row.child(
                    secondary_button("src-login-check", "我登录好了", ControlSize::Md)
                        .on_click(cx.listener(|this, _, _, cx| this.check_login(cx))),
                );
            }
            if self.wizard.logged_in {
                row = row.child(status_badge("已登录", BadgeTone::Success));
            }
            col = col.child(row).child(form_field(
                "访问令牌（可选）",
                Some("登录不方便时再用。令牌只存在系统钥匙串里。".into()),
                text_input(&self.token_input, ControlSize::Md).into_any_element(),
            ));
        } else {
            col = col.child(form_field(
                if kind == KbSourceKind::GitRepo {
                    "仓库所在文件夹"
                } else {
                    "文件夹"
                },
                Some(if kind == KbSourceKind::GitRepo {
                    "填本机上已经克隆好的仓库。只读已提交的文档，不读代码。".into()
                } else {
                    "会跳过 .obsidian 和 .gitignore 里忽略的文件。".into()
                }),
                text_input(&self.path_input, ControlSize::Md).into_any_element(),
            ));
        }
        col
    }

    fn render_scope(&self, kind: KbSourceKind, cx: &mut Context<Self>) -> Div {
        let mut col = div().flex().flex_col().gap(px(12.0));
        if self.wizard.reuse_kb_id.is_none() {
            col = col.child(form_field(
                "名字",
                None,
                text_input(&self.name_input, ControlSize::Md).into_any_element(),
            ));
        }
        col = col.child(form_field(
            "这个项目只看哪些",
            Some(scope_hint(kind).into()),
            text_input(&self.scope_input, ControlSize::Md).into_any_element(),
        ));
        if self.wizard.reuse_kb_id.is_none() {
            col = col.child(
                div()
                    .flex()
                    .gap(px(8.0))
                    .items_end()
                    .child(div().flex_1().child(form_field(
                        "试搜一下",
                        None,
                        text_input(&self.sample_input, ControlSize::Md).into_any_element(),
                    )))
                    .child(
                        secondary_button("src-test", "测试连接", ControlSize::Md)
                            .on_click(cx.listener(|this, _, _, cx| this.test(cx))),
                    ),
            );
        }
        if let Some(t) = &self.wizard.tested {
            let mut detail = div().flex().flex_col().gap(px(4.0));
            for (title, snip) in t.samples.iter().take(3) {
                detail = detail.child(
                    div()
                        .text_size(typography::meta_size())
                        .text_color(colors::ink())
                        .child(if snip.is_empty() {
                            title.clone()
                        } else {
                            format!("{title} — {snip}")
                        }),
                );
            }
            col = col
                .child(notice_banner(
                    if t.ok {
                        BadgeTone::Success
                    } else {
                        BadgeTone::Danger
                    },
                    t.headline.clone(),
                    "",
                ))
                .child(detail);
        }
        col
    }

    fn render_wizard(&self, cx: &mut Context<Self>) -> Div {
        let kind = self.wizard.kind;
        let title = match (self.wizard.step, kind) {
            (Step::Pick, _) | (_, None) => "添加知识来源".to_string(),
            (_, Some(k)) => format!("添加知识来源 · {}", kind_title(k)),
        };
        let body = match (self.wizard.step, kind) {
            (Step::Pick, _) | (_, None) => self.render_pick(cx),
            (Step::Connect, Some(k)) => self.render_connect(k, cx),
            (Step::Scope, Some(k)) => self.render_scope(k, cx),
        };
        let mut footer = div().flex().justify_end().gap(px(8.0)).child(
            ghost_button("src-cancel", "取消", ControlSize::Md).on_click(cx.listener(
                |this, _, _, cx| {
                    this.open = false;
                    this.wizard = Wizard::default();
                    cx.notify();
                },
            )),
        );
        match self.wizard.step {
            Step::Pick => {}
            Step::Connect => {
                footer = footer.child(
                    primary_button("src-next", "下一步", ControlSize::Md).on_click(cx.listener(
                        |this, _, _, cx| {
                            let (path, token) = (
                                this.text(&this.path_input, cx),
                                this.text(&this.token_input, cx),
                            );
                            if this.wizard.can_continue(&path, &token) {
                                this.wizard.step = Step::Scope;
                                this.notice = None;
                            } else {
                                this.notice =
                                    Some((BadgeTone::Warning, "先选好位置或者登录".into()));
                            }
                            cx.notify();
                        },
                    )),
                );
            }
            Step::Scope => {
                footer = footer.child(
                    primary_button("src-save", "保存", ControlSize::Md)
                        .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                );
            }
        }
        section_card()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(section_header(title, None))
            .child(body)
            .child(footer)
    }
}

impl Render for KbSourcesPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let add = primary_button("src-add", "添加知识来源", ControlSize::Sm).on_click(cx.listener(
            |this, _, _, cx| {
                this.open = true;
                this.wizard = Wizard::default();
                this.notice = None;
                cx.notify();
            },
        ));
        let mut root = section_card()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(section_header(
                "也查这些来源",
                (!self.open && self.agent_id.is_some()).then(|| add.into_any_element()),
            ))
            .child(
                div()
                    .text_size(typography::meta_size())
                    .text_color(colors::muted())
                    .child("只读。FULI 只会去查，不会改动这些地方；查到的内容不会自动存成本项目的知识。"),
            );
        if let Some((tone, msg)) = &self.notice {
            root = root.child(notice_banner(*tone, msg.clone(), ""));
        }
        if self.open {
            root = root.child(self.render_wizard(cx));
        } else {
            root = root.child(self.render_list(cx));
        }
        root
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: the gpui glob would shadow `#[test]` with gpui's test macro.
    use super::{Identity, SampleHit, Step, TestReport, Wizard};
    use fuli_domain::KbSourceKind;
    use serde_json::json;

    #[test]
    fn local_flow_needs_path_and_builds_glob_scope() {
        let mut w = Wizard::default();
        w.pick(KbSourceKind::LocalMarkdown);
        assert_eq!(w.step, Step::Connect);
        assert!(!w.can_continue("", "token-ignored"));
        assert!(w.can_continue("/vault", ""));
        let p = w.payload(
            "a1",
            "笔记",
            "/vault",
            "",
            "Projects/Saturn， docs/**",
            "发版",
        );
        assert_eq!(p["kind"], "local_markdown");
        assert_eq!(p["config"]["path"], "/vault");
        assert_eq!(
            p["scope"]["path_globs"],
            json!(["Projects/Saturn", "docs/**"])
        );
        assert!(p.get("token").is_none());
    }

    #[test]
    fn remote_flow_uses_login_or_token_and_root_scope() {
        let mut w = Wizard::default();
        w.pick(KbSourceKind::Notion);
        assert!(!w.can_continue("", ""));
        w.login_id = Some("n1".into());
        w.logged_in = true;
        assert!(w.can_continue("", ""));
        let p = w.payload("a1", "Notion", "", "", "https://www.notion.so/Team-1", "");
        assert_eq!(p["login_id"], "n1");
        assert_eq!(p["scope"]["roots"], json!(["https://www.notion.so/Team-1"]));
        let p = w.payload("a1", "Notion", "", "pasted", "", "");
        assert_eq!(p["token"], "pasted");
        assert!(p.get("login_id").is_none());
    }

    #[test]
    fn reuse_skips_to_scope_and_test_summary_reads_plainly() {
        let mut w = Wizard::default();
        w.reuse("kb9".into(), KbSourceKind::Feishu);
        assert_eq!(w.step, Step::Scope);
        assert_eq!(w.payload("a2", "", "", "", "", "")["kb_id"], "kb9");

        w.record_test(Ok(TestReport {
            identity: Identity {
                display_name: "笔记".into(),
                detail: "Obsidian 库 · 3 篇笔记".into(),
            },
            samples: vec![SampleHit {
                title: "发版".into(),
                snippet: "先跑单测".into(),
            }],
        }));
        let t = w.tested.clone().unwrap();
        assert!(t.ok && t.headline.starts_with("连上了"));
        w.record_test(Err("找不到文件夹 /x".into()));
        assert_eq!(w.tested.unwrap().headline, "没连上：找不到文件夹 /x");
    }
}
