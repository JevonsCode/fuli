//! Words quoted from a conversation and who said them, as the pages show them: the
//! person's own words and a bot's words never share one label.

use fuli_ui_kit::{Locale, group_label, quote};
use gpui_kit::{Div, ParentElement, Styled, div, px};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaidBy {
    Person,
    Bot,
    /// The turn it came from is no longer kept, or the service did not say.
    Unknown,
}

impl SaidBy {
    const ORDER: [SaidBy; 3] = [SaidBy::Person, SaidBy::Bot, SaidBy::Unknown];

    fn label(self, l: Locale) -> &'static str {
        match self {
            SaidBy::Person => l.s("nods.your_words"),
            SaidBy::Bot => l.s("nods.bot_words"),
            SaidBy::Unknown => l.s("nods.said_words"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Quoted {
    pub text: String,
    pub by: SaidBy,
}

/// The quotes of an answer. Each is `{text, said_by}`; a bare string carries no speaker.
pub fn read(rows: &[Value]) -> Vec<Quoted> {
    rows.iter()
        .filter_map(|row| {
            let text = row
                .as_str()
                .or_else(|| row.get("text").and_then(Value::as_str))?;
            let by = match row.get("said_by").and_then(Value::as_str) {
                Some("person") => SaidBy::Person,
                Some("bot") => SaidBy::Bot,
                _ => SaidBy::Unknown,
            };
            Some(Quoted {
                text: text.to_string(),
                by,
            })
        })
        .collect()
}

/// The quotes under one label per speaker, the person's own words first.
pub fn groups(quotes: &[Quoted], l: Locale) -> Vec<Div> {
    SaidBy::ORDER
        .into_iter()
        .filter(|by| quotes.iter().any(|q| q.by == *by))
        .map(|by| labelled(by.label(l), quotes.iter().filter(|q| q.by == by)))
        .collect()
}

/// One quote for a list row, cut to `shown`. The person's own words need no label there;
/// anyone else's are labelled so they are not taken for the person's.
pub fn in_row(q: &Quoted, shown: String, l: Locale) -> Div {
    match q.by {
        SaidBy::Person => quote(shown),
        by => labelled(
            by.label(l),
            std::iter::once(&Quoted {
                text: shown,
                by: q.by,
            }),
        ),
    }
}

fn labelled<'a>(label: &'static str, quotes: impl Iterator<Item = &'a Quoted>) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(group_label(label))
        .children(quotes.map(|q| quote(q.text.clone())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn each_quote_keeps_who_said_it_and_a_bare_string_has_no_speaker() {
        let read = read(&[
            json!({"text": "the test db is on 17699", "said_by": "bot"}),
            json!({"text": "never push to main", "said_by": "person"}),
            json!({"text": "from a turn that is gone"}),
            json!("an older answer"),
            json!(7),
        ]);
        let by: Vec<SaidBy> = read.iter().map(|q| q.by).collect();
        assert_eq!(
            by,
            [
                SaidBy::Bot,
                SaidBy::Person,
                SaidBy::Unknown,
                SaidBy::Unknown
            ]
        );
        assert_eq!(read[0].text, "the test db is on 17699");
    }

    #[test]
    fn a_label_is_shown_only_for_the_speakers_that_are_there() {
        let l = Locale::ZhCn;
        let bot = Quoted {
            text: "a".into(),
            by: SaidBy::Bot,
        };
        let person = Quoted {
            text: "b".into(),
            by: SaidBy::Person,
        };
        assert!(groups(&[], l).is_empty());
        assert_eq!(groups(std::slice::from_ref(&bot), l).len(), 1);
        assert_eq!(groups(&[bot, person], l).len(), 2);
        assert_ne!(SaidBy::Bot.label(l), SaidBy::Person.label(l));
    }
}
