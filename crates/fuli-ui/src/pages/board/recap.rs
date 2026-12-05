//! 回顾 / Looking back: what was done today, yesterday or lately, in every client. Read
//! from `summary.facts` and shown in a drawer over the board, one block per project.

use chrono::{DateTime, Utc};
use fuli_domain::WorkStatus;
use fuli_ui_kit::{
    Locale, Tone, badge, colors, divider, empty_line, group_label, row_meta, row_title, typography,
};
use gpui_kit::{AnyElement, IntoElement, ParentElement, Styled, div, px};
use serde_json::Value;

use crate::daemon::{count, list, text};
use crate::when::ago;

/// How far back to look.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stretch {
    Today,
    Yesterday,
    Week,
    Month,
}

impl Stretch {
    pub const ALL: [Stretch; 4] = [
        Stretch::Today,
        Stretch::Yesterday,
        Stretch::Week,
        Stretch::Month,
    ];

    /// The word `summary.facts` takes as `since`.
    pub fn since(self) -> &'static str {
        match self {
            Stretch::Today => "today",
            Stretch::Yesterday => "yesterday",
            Stretch::Week => "week",
            Stretch::Month => "month",
        }
    }

    pub fn label(self, l: Locale) -> &'static str {
        match self {
            Stretch::Today => l.s("recap.today"),
            Stretch::Yesterday => l.s("recap.yesterday"),
            Stretch::Week => l.s("recap.week"),
            Stretch::Month => l.s("recap.month"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RecapSession {
    pub client: String,
    pub bot: String,
    pub turns: u64,
    pub last_at: String,
    pub asked: String,
    /// What was asked last, when it differs from the first.
    pub then: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RecapWork {
    pub title: String,
    pub status: WorkStatus,
    pub state: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RecapProject {
    /// Empty for work outside any project.
    pub name: String,
    pub turns: u64,
    pub session_count: u64,
    pub sessions: Vec<RecapSession>,
    pub work: Vec<RecapWork>,
    /// Titles of knowledge recorded, then habits.
    pub learned: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Recap {
    pub sessions: u64,
    pub turns: u64,
    pub projects: Vec<RecapProject>,
}

fn strings(value: &Value, field: &str) -> Vec<String> {
    list(value, field)
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
}

pub fn parse(answer: &Value) -> Recap {
    Recap {
        sessions: count(answer, "sessions"),
        turns: count(answer, "turns"),
        projects: list(answer, "projects")
            .iter()
            .map(|p| RecapProject {
                name: text(p, "project").to_string(),
                turns: count(p, "turns"),
                session_count: count(p, "session_count"),
                sessions: list(p, "sessions")
                    .iter()
                    .map(|s| RecapSession {
                        client: text(s, "client").to_string(),
                        bot: text(s, "bot").to_string(),
                        turns: count(s, "turns"),
                        last_at: text(s, "to").to_string(),
                        asked: text(s, "asked").to_string(),
                        then: text(s, "then").to_string(),
                    })
                    .collect(),
                work: list(p, "work")
                    .iter()
                    .map(|w| RecapWork {
                        title: text(w, "title").to_string(),
                        status: WorkStatus::parse(text(w, "status")).unwrap_or(WorkStatus::Doing),
                        state: text(w, "state").to_string(),
                    })
                    .collect(),
                learned: [strings(p, "learned"), strings(p, "habits")].concat(),
            })
            .collect(),
    }
}

fn status_badge(status: WorkStatus, l: Locale) -> AnyElement {
    let (label, tone) = match status {
        WorkStatus::WaitingYou => (l.s("board.status_waiting"), Tone::Gold),
        WorkStatus::Doing => (l.s("board.status_doing"), Tone::Success),
        WorkStatus::Paused => (l.s("board.status_paused"), Tone::Neutral),
        WorkStatus::Done => (l.s("board.status_done"), Tone::Neutral),
    };
    badge(label, tone).into_any_element()
}

/// A line of body text that wraps.
fn line(text_: impl Into<gpui_kit::SharedString>) -> gpui_kit::Div {
    div()
        .w_full()
        .min_w(px(0.0))
        .text_size(typography::body_size())
        .text_color(colors::ink())
        .child(text_.into())
}

fn session(s: &RecapSession, now: DateTime<Utc>, l: Locale) -> AnyElement {
    let turns = l.f("recap.turns", &[("n", &s.turns)]);
    let when = ago(&s.last_at, now, l);
    let meta = [s.client.as_str(), s.bot.as_str(), &turns, &when]
        .iter()
        .filter(|part| !part.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join(" · ");
    let asked = match s.asked.is_empty() {
        true => l.s("recap.no_words").to_string(),
        false => s.asked.clone(),
    };
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(line(asked))
        .children(
            (!s.then.is_empty()).then(|| {
                line(l.f("recap.then", &[("what", &s.then)])).text_color(colors::secondary())
            }),
        )
        .child(row_meta(meta))
        .into_any_element()
}

fn project(p: &RecapProject, now: DateTime<Utc>, l: Locale) -> AnyElement {
    let name = match p.name.is_empty() {
        true => l.s("board.unnamed_project").to_string(),
        false => p.name.clone(),
    };
    let mut block = div().w_full().flex().flex_col().gap(px(12.0)).child(
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(row_title(name))
            .child(row_meta(l.f(
                "recap.total",
                &[("sessions", &p.session_count), ("turns", &p.turns)],
            ))),
    );
    if !p.work.is_empty() {
        block = block
            .child(group_label(l.s("recap.work")))
            .children(p.work.iter().map(|w| {
                div()
                    .w_full()
                    .flex()
                    .items_start()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(line(w.title.clone()).font_weight(typography::WEIGHT_MEDIUM))
                            .children(
                                (!w.state.is_empty())
                                    .then(|| line(w.state.clone()).text_color(colors::secondary())),
                            ),
                    )
                    .child(div().flex_shrink_0().child(status_badge(w.status, l)))
            }));
    }
    if !p.sessions.is_empty() {
        block = block
            .child(group_label(l.s("recap.asked")))
            .children(p.sessions.iter().map(|s| session(s, now, l)));
        let hidden = p.session_count.saturating_sub(p.sessions.len() as u64);
        if hidden > 0 {
            block = block.child(row_meta(l.f("recap.more_sessions", &[("n", &hidden)])));
        }
    }
    if !p.learned.is_empty() {
        block = block
            .child(group_label(l.s("recap.learned")))
            .children(p.learned.iter().map(|title| line(title.clone())));
    }
    block.into_any_element()
}

/// The drawer's body under the stretch tabs.
pub fn body(recap: &Recap, now: DateTime<Utc>, l: Locale) -> AnyElement {
    if recap.projects.is_empty() {
        return empty_line(l.s("recap.empty")).into_any_element();
    }
    let mut blocks = div().w_full().flex().flex_col().gap(px(16.0));
    for (index, p) in recap.projects.iter().enumerate() {
        if index > 0 {
            blocks = blocks.child(divider());
        }
        blocks = blocks.child(project(p, now, l));
    }
    blocks
        .child(divider())
        .child(row_meta(l.s("recap.hint")))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_facts_read_into_projects_sessions_and_work() {
        let recap = parse(&json!({
            "sessions": 3, "turns": 12,
            "projects": [
                {"project": "Shop", "turns": 10, "session_count": 9,
                 "sessions": [{"client": "Codex", "bot": "Mira", "turns": 7,
                               "to": "2026-12-05T09:00:00Z", "asked": "Build the checkout",
                               "then": "Add PayPal"}],
                 "work": [{"title": "Checkout page", "status": "done", "state": "Shipped"}],
                 "learned": ["Test port"], "habits": ["Run tests first"]},
                {"project": "", "turns": 2, "session_count": 1,
                 "sessions": [{"client": "Cursor", "turns": 2, "asked": "What is a monad?"}]},
            ],
        }));
        assert_eq!((recap.sessions, recap.turns), (3, 12));
        let shop = &recap.projects[0];
        assert_eq!(shop.session_count, 9, "more sessions than the ones listed");
        assert_eq!(shop.sessions[0].then, "Add PayPal");
        assert_eq!(shop.work[0].status, WorkStatus::Done);
        assert_eq!(shop.learned, ["Test port", "Run tests first"]);
        assert_eq!(recap.projects[1].name, "");
        assert_eq!(recap.projects[1].sessions[0].bot, "");
        assert_eq!(parse(&json!({})), Recap::default());
    }

    #[test]
    fn every_stretch_has_a_word_for_the_service_and_a_label() {
        for stretch in Stretch::ALL {
            assert!(!stretch.since().is_empty());
            for l in Locale::ALL {
                assert!(!stretch.label(l).contains('.'), "{stretch:?}");
            }
        }
    }
}
