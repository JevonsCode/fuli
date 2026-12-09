//! 设置 / Settings: plain open cards in one column (tidying, the model, waking bots,
//! clients, the rest). Every change saves the moment a switch flips or a field is left,
//! with a toast naming it. There is no Save button.

use std::collections::HashMap;

use chrono::Utc;
use fuli_ui_kit::{
    ButtonKind, ControlSize, InlineEdit, Tone, badge, button, card, colors, empty_line,
    labelled_row, page, page_header, row_meta, switch, tab, typography,
};
use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement as _, Styled, Window, div, px,
};
use serde_json::{Value, json};

use crate::daemon::{UiError, flag, list, text};
use crate::pages::PageView;
use crate::pages::frame::{body, card_heading, header_right};
use crate::ui::{Loaded, Ui};

pub mod model;

use model::{
    Card, Setting, card_of, is_client_choice, is_on, is_secret, is_switch, last_run_sentence,
    parse_settings, source_sentence, turns_waiting, words,
};

#[derive(Debug, Clone, PartialEq)]
pub struct Client {
    pub id: String,
    pub name: String,
    pub installed: bool,
    pub records_turns: bool,
    pub tools: bool,
    pub can_be_woken: bool,
    pub can_tidy: bool,
}

fn parse_clients(answer: &Value) -> Vec<Client> {
    list(answer, "clients")
        .iter()
        .map(|c| Client {
            id: text(c, "id").to_string(),
            name: text(c, "name").to_string(),
            installed: flag(c, "installed"),
            records_turns: flag(c, "records_turns"),
            tools: flag(c, "tools"),
            can_be_woken: flag(c, "can_be_woken"),
            can_tidy: flag(c, "can_tidy"),
        })
        .filter(|c| !c.id.is_empty())
        .collect()
}

pub struct SettingsData {
    settings: Vec<Setting>,
    status: Value,
    clients: Vec<Client>,
}

pub struct SettingsPage {
    ui: Ui,
    loaded: Loaded<SettingsData>,
    /// Rises with every load, so the fields are rebuilt from the values just read.
    version: u64,
    built: u64,
    edits: HashMap<String, Entity<InlineEdit>>,
    tidy_asked: bool,
}

impl SettingsPage {
    pub fn new(ui: Ui, cx: &mut Context<Self>) -> Self {
        let mut page = Self {
            ui,
            loaded: Loaded::default(),
            version: 0,
            built: 0,
            edits: HashMap::new(),
            tidy_asked: false,
        };
        page.reload(cx);
        page
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let generation = self.loaded.start();
        self.ui.run(
            cx,
            |daemon| -> Result<SettingsData, UiError> {
                Ok(SettingsData {
                    settings: parse_settings(&daemon.manage("settings.list", Value::Null)?),
                    status: daemon.manage("tidy.status", Value::Null)?,
                    clients: parse_clients(&daemon.manage("client.list", Value::Null)?),
                })
            },
            move |page, result, cx| {
                if result.is_ok() {
                    page.version += 1;
                }
                page.loaded.finish(generation, result);
                cx.notify();
            },
        );
        cx.notify();
    }

    fn name_of(&self, key: &str) -> String {
        words(key, self.ui.l).map_or_else(|| key.to_string(), |(name, _)| name.to_string())
    }

    /// Saves one setting and says so. Shown values change at once; a failure reads
    /// everything again so the page never shows a value that did not stick.
    fn save(&mut self, key: String, value: String, cx: &mut Context<Self>) {
        if let Some(data) = &mut self.loaded.data
            && let Some(setting) = data.settings.iter_mut().find(|s| s.key == key)
            && !is_secret(&key)
        {
            setting.value = value.clone();
        }
        let name = self.name_of(&key);
        let l = self.ui.l;
        cx.notify();
        self.ui.run(
            cx,
            move |daemon| daemon.manage("settings.set", json!({ "key": key, "value": value })),
            move |page, result, cx| {
                match result {
                    Ok(_) => page.ui.done(cx, l.f("set.saved", &[("name", &name)])),
                    Err(err) => page.ui.failed(cx, &err),
                }
                page.reload(cx);
            },
        );
    }

    fn tidy_now(&mut self, cx: &mut Context<Self>) {
        if self.tidy_asked {
            return;
        }
        self.tidy_asked = true;
        let l = self.ui.l;
        cx.notify();
        self.ui.run(
            cx,
            |daemon| daemon.manage("tidy.run", Value::Null),
            move |page, result, cx| {
                page.tidy_asked = false;
                match result {
                    Ok(answer) if answer.get("started") == Some(&Value::Bool(false)) => {
                        page.ui.done(cx, l.s("set.tidy_not_here"))
                    }
                    Ok(_) => page.ui.done(cx, l.s("set.tidy_started")),
                    Err(err) => page.ui.failed(cx, &err),
                }
                page.reload(cx);
            },
        );
    }

    /// Builds the read-first fields from the values just loaded.
    fn build_edits(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(data) = &self.loaded.data else {
            return;
        };
        if self.built == self.version {
            return;
        }
        self.built = self.version;
        let l = self.ui.l;
        let weak = cx.entity().downgrade();
        let mut edits = HashMap::new();
        for setting in &data.settings {
            let key = setting.key.clone();
            if is_switch(&key) || is_client_choice(&key) || key == "tidy.policy" {
                continue;
            }
            let shown = match is_secret(&key) {
                true => String::new(),
                false => setting.value.clone(),
            };
            let is_set = !setting.value.is_empty();
            let page = weak.clone();
            let commit_key = key.clone();
            let edit = cx.new(|cx| {
                let edit = InlineEdit::new(
                    SharedString::from(format!("edit-{key}")),
                    shown,
                    l.s("set.not_set"),
                    window,
                    cx,
                )
                .on_commit(move |value, _, cx| {
                    let key = commit_key.clone();
                    let _ = page.update(cx, |page, cx| page.save(key, value, cx));
                });
                match is_secret(&key) {
                    true => edit.secret(l.s("set.key_is_set"), is_set),
                    false => edit,
                }
            });
            edits.insert(key, edit);
        }
        self.edits = edits;
    }

    /// The control on the right of one setting's row.
    fn control(&self, setting: &Setting, clients: &[Client], cx: &mut Context<Self>) -> AnyElement {
        let l = self.ui.l;
        let key = setting.key.clone();
        if is_switch(&key) {
            return switch(
                SharedString::from(format!("switch-{key}")),
                is_on(&setting.value),
                cx.listener(move |page, on: &bool, _, cx| {
                    page.save(key.clone(), on.to_string(), cx)
                }),
            )
            .into_any_element();
        }
        if key == "tidy.policy" {
            let options = [
                ("auto_routine", l.s("set.policy_auto")),
                ("ask_all", l.s("set.policy_ask")),
            ];
            return self.choice_row(&key, &setting.value, &options, cx);
        }
        if is_client_choice(&key) {
            let fits = |c: &&Client| {
                c.installed
                    && match key.as_str() {
                        "wake.client" => c.can_be_woken,
                        _ => c.can_tidy,
                    }
            };
            let mut options: Vec<(&str, &str)> = vec![("", l.s("set.client_auto"))];
            options.extend(
                clients
                    .iter()
                    .filter(fits)
                    .map(|c| (c.id.as_str(), c.name.as_str())),
            );
            return self.choice_row(&key, &setting.value, &options, cx);
        }
        match self.edits.get(&key) {
            Some(edit) => div().w(px(260.0)).child(edit.clone()).into_any_element(),
            None => div().into_any_element(),
        }
    }

    /// A few options side by side as text tabs; the chosen one is ink and strong.
    fn choice_row(
        &self,
        key: &str,
        value: &str,
        options: &[(&str, &str)],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .flex()
            .items_center()
            .gap(px(12.0))
            .children(options.iter().map(|(option, label)| {
                let (key, option) = (key.to_string(), option.to_string());
                let id = SharedString::from(format!("choice-{key}-{option}"));
                tab(id, label.to_string(), value == option).on_click(
                    cx.listener(move |page, _, _, cx| page.save(key.clone(), option.clone(), cx)),
                )
            }))
            .into_any_element()
    }

    fn setting_rows(
        &self,
        data: &SettingsData,
        which: Card,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        data.settings
            .iter()
            .filter(|s| card_of(&s.key) == which)
            .map(|s| {
                let (name, about) = match words(&s.key, self.ui.l) {
                    Some((name, about)) => (name.to_string(), about.to_string()),
                    None => (s.key.clone(), String::new()),
                };
                labelled_row(name, about, self.control(s, &data.clients, cx)).into_any_element()
            })
            .collect()
    }

    fn tidy_card(&self, data: &SettingsData, cx: &mut Context<Self>) -> AnyElement {
        let l = self.ui.l;
        let status = &data.status;
        let run_now = button(
            "tidy-now",
            ButtonKind::Secondary,
            l.s("set.tidy_now"),
            ControlSize::Sm,
        )
        .opacity(if self.tidy_asked { 0.5 } else { 1.0 })
        .on_click(cx.listener(|page, _, _, cx| page.tidy_now(cx)));
        let waiting = turns_waiting(status);
        let facts = [
            (
                l.s("set.source_label"),
                source_sentence(status.get("source").unwrap_or(&Value::Null), l),
            ),
            (
                l.s("set.last_run_label"),
                last_run_sentence(
                    status.get("last_run").unwrap_or(&Value::Null),
                    Utc::now(),
                    l,
                ),
            ),
            (
                l.s("set.waiting_label"),
                match waiting {
                    0 => l.s("set.nothing_waiting").to_string(),
                    n => l.f("set.turns_waiting", &[("n", &n)]),
                },
            ),
        ];
        card()
            .child(card_heading(
                l.s("set.card_tidy"),
                Some(run_now.into_any_element()),
            ))
            .children(facts.into_iter().map(|(label, said)| {
                labelled_row(
                    label,
                    "",
                    div()
                        .text_size(typography::body_size())
                        .text_color(colors::ink())
                        .child(said),
                )
            }))
            .children(self.setting_rows(data, Card::Tidy, cx))
            .into_any_element()
    }

    fn plain_card(
        &self,
        title: &'static str,
        data: &SettingsData,
        which: Card,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let rows = self.setting_rows(data, which, cx);
        (!rows.is_empty()).then(|| {
            card()
                .child(card_heading(title, None))
                .children(rows)
                .into_any_element()
        })
    }

    fn clients_card(&self, data: &SettingsData) -> AnyElement {
        let l = self.ui.l;
        let rows = data.clients.iter().map(|c| {
            let can: Vec<&str> = [
                (c.records_turns, l.s("set.can_record")),
                (c.tools, l.s("set.can_tools")),
                (c.can_be_woken, l.s("set.can_wake")),
                (c.can_tidy, l.s("set.can_tidy")),
            ]
            .into_iter()
            .filter_map(|(yes, word)| yes.then_some(word))
            .collect();
            let (word, tone) = match c.installed {
                true => (l.s("set.installed"), Tone::Success),
                false => (l.s("set.not_installed"), Tone::Neutral),
            };
            labelled_row(c.name.clone(), can.join(" · "), badge(word, tone))
        });
        card()
            .child(card_heading(l.s("set.card_clients"), None))
            .children(rows)
            .children(
                data.clients
                    .is_empty()
                    .then(|| row_meta(l.s("set.no_clients"))),
            )
            .into_any_element()
    }
}

impl PageView for SettingsPage {
    #[cfg(test)]
    fn ready(&self) -> bool {
        self.loaded.data.is_some() && self.loaded.error.is_none()
    }

    fn overlay(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> Option<AnyElement> {
        None
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.load(cx);
    }
}

impl Render for SettingsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let l = self.ui.l;
        self.build_edits(window, cx);
        let header = page_header(
            l.s("nav.settings"),
            Some(header_right(self.loaded.pending, None)),
        );
        let content = match &self.loaded.data {
            Some(data) => div()
                .flex()
                .flex_col()
                .gap(px(16.0))
                .child(self.tidy_card(data, cx))
                .children(self.plain_card(l.s("set.card_model"), data, Card::Model, cx))
                .children(self.plain_card(l.s("set.card_wake"), data, Card::Wake, cx))
                .child(self.clients_card(data))
                .children(self.plain_card(l.s("set.card_more"), data, Card::More, cx))
                .into_any_element(),
            None => body(
                &self.loaded,
                l,
                l.s("set.loading"),
                cx.listener(|page, _, _, cx| page.reload(cx)),
                |_| empty_line("").into_any_element(),
            ),
        };
        page("settings-scroll", header, None, content)
    }
}
