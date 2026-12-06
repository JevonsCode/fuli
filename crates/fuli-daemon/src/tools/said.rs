//! Who said a quoted sentence: the person or a bot. Every piece of evidence a tool hands
//! out carries it, and a bot's claim that the person said something is checked here
//! against what the person really typed, so nobody takes a bot's words for the person's.

use chrono::DateTime;
use serde_json::{Value, json};

use fuli_domain::{Episode, QuoteRef};
use fuli_store::{Store, StoreResult};
use fuli_tidy::check::{MIN_EXCERPT_CHARS, fold};

use super::{Env, ToolError};

/// How many of the conversation's latest turns are searched for the quoted words.
const QUOTE_SEARCH_TURNS: usize = 30;

/// The turn of the caller's conversation in which the person typed `quote`, the latest
/// first, when FULI itself finds the words there. With `after`, only a turn begun later
/// counts: a yes cannot come before the question. Words from a bot's reply, a paraphrase
/// or a prompt the person did not type are no evidence, and nothing counts when FULI
/// cannot tell which conversation the call is from.
pub fn typed_by_person(
    env: &Env<'_>,
    quote: &str,
    after: Option<&str>,
) -> Result<Option<QuoteRef>, ToolError> {
    let Some(session_id) = env.ctx.session_id.as_deref() else {
        return Ok(None);
    };
    let turns = env
        .store
        .episodes_of_session(&env.ctx.client, session_id, QUOTE_SEARCH_TURNS)?;
    Ok(turns
        .iter()
        .rev()
        .filter(|turn| after.is_none_or(|asked| began_after(turn, asked)))
        .find(|turn| holds_the_persons_words(turn, quote))
        .map(|turn| QuoteRef {
            episode_id: turn.id.clone(),
            text: quote.trim().to_string(),
        }))
}

/// A few letters turn up in almost anything the person typed, so a short quote counts
/// only when it is their whole message (a plain "yes", "好的").
fn holds_the_persons_words(turn: &Episode, quote: &str) -> bool {
    let folded = fold(quote);
    turn.person_said(quote)
        && (folded.chars().count() >= MIN_EXCERPT_CHARS || folded == fold(&turn.prompt))
}

fn began_after(turn: &Episode, asked: &str) -> bool {
    match (
        DateTime::parse_from_rfc3339(&turn.started_at),
        DateTime::parse_from_rfc3339(asked),
    ) {
        (Ok(began), Ok(asked)) => began > asked,
        // A time FULI cannot read proves nothing.
        _ => false,
    }
}

/// One quoted sentence as tools show it. `quote` is the sentence as it was stored and
/// `shown` the form the caller hands out (whole, or cut short for a list). `said_by` is
/// left out when the turn it came from is no longer kept.
pub fn quoted(store: &Store, episode_id: &str, quote: &str, shown: &str) -> StoreResult<Value> {
    let mut row = json!({ "text": shown });
    if let Some(turn) = store.get_episode(episode_id)? {
        row["said_by"] = json!(if turn.person_said(quote) {
            "person"
        } else {
            "bot"
        });
    }
    Ok(row)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fuli_store::EpisodeStart;

    #[test]
    fn a_quote_says_whose_words_it_is_while_its_turn_is_kept() {
        let store = Store::open_in_memory().unwrap();
        let turn = store
            .begin_episode(&EpisodeStart {
                client_id: "codex".into(),
                session_id: "s1".into(),
                prompt: "always run the tests before a commit".into(),
                ..Default::default()
            })
            .unwrap();
        store
            .finish_episode("codex", "s1", "the test db is on 17699", &[], None)
            .unwrap();

        let persons = quoted(
            &store,
            &turn.id,
            "run the tests before a commit",
            "run the…",
        )
        .unwrap();
        assert_eq!(persons, json!({"text": "run the…", "said_by": "person"}));
        let bots = quoted(
            &store,
            &turn.id,
            "the test db is on 17699",
            "the test db is on 17699",
        );
        assert_eq!(bots.unwrap()["said_by"], "bot");

        let gone = quoted(&store, "no-such-turn", "anything", "anything").unwrap();
        assert_eq!(gone, json!({"text": "anything"}));
    }
}
