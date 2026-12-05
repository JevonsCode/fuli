//! Who said a quoted sentence: the person or a bot. Every piece of evidence a tool hands
//! out carries it, so nobody takes a bot's words for the person's.

use serde_json::{Value, json};

use fuli_store::{Store, StoreResult};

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
