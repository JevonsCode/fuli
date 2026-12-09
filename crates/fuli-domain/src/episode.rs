//! Raw words: sessions and their turns, kept exactly as the client sent them.
//! Nothing here is ever rewritten by a model; everything else points back to it.

use serde::{Deserialize, Serialize};

use crate::text_enum;

text_enum! {
    /// What the person allowed FULI to do in one session.
    pub enum SessionControl {
        Normal => "normal",
        CapturePaused => "capture_paused",
        Disabled => "disabled",
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub client_id: String,
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<String>,
    /// The board row this session is working on, when it said so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_item_id: Option<String>,
    pub cwd: String,
    pub model: String,
    pub control: SessionControl,
    pub created_at: String,
    pub updated_at: String,
}

text_enum! {
    /// Who started the turn.
    pub enum EpisodeOrigin {
        /// A person (or a bot the person is driving) in a client.
        User => "user",
        /// FULI itself started the session (tidying). Never tidied again.
        FuliInternal => "fuli_internal",
        /// FULI woke a bot in its own folder: the prompt is FULI's framing and another
        /// bot's message, not the person's words. Kept and searchable as real work, but
        /// never read as something the person said.
        Bot => "bot",
    }
}

/// One turn of one session: the prompt and the reply, as sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Episode {
    pub id: String,
    pub client_id: String,
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<String>,
    /// Position inside the session, starting at 1.
    pub seq: i64,
    pub model: String,
    pub cwd: String,
    pub prompt: String,
    pub reply: String,
    /// What the client put into the turn while it ran, without the person typing a new
    /// prompt (DSH steering, files it read in, scheduled messages). Kept and searchable,
    /// but never read as the person's words.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub added: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    pub origin: EpisodeOrigin,
    pub started_at: String,
    /// Empty while the turn is still running.
    pub ended_at: String,
}

impl Episode {
    /// True when `quote` appears word for word in what was said this turn.
    /// Whitespace runs are compared as single spaces so a line wrap does not break a quote.
    pub fn contains_verbatim(&self, quote: &str) -> bool {
        let needle = squash_whitespace(quote);
        if needle.is_empty() {
            return false;
        }
        squash_whitespace(&self.prompt).contains(&needle)
            || squash_whitespace(&self.reply).contains(&needle)
    }

    /// True when `quote` appears word for word in what the person typed this turn.
    /// Words found only in the reply were said by the bot, and a prompt the person did
    /// not type (a woken bot's, FULI's own) holds no words of theirs at all.
    pub fn person_said(&self, quote: &str) -> bool {
        let needle = squash_whitespace(quote);
        self.origin == EpisodeOrigin::User
            && !needle.is_empty()
            && squash_whitespace(&self.prompt).contains(&needle)
    }
}

fn squash_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn episode(prompt: &str, reply: &str) -> Episode {
        Episode {
            id: "e1".into(),
            client_id: "claude-code".into(),
            session_id: "s1".into(),
            project_id: None,
            bot_id: None,
            seq: 1,
            model: String::new(),
            cwd: String::new(),
            prompt: prompt.into(),
            reply: reply.into(),
            added: String::new(),
            files: vec![],
            origin: EpisodeOrigin::User,
            started_at: "2026-12-05T00:00:00Z".into(),
            ended_at: String::new(),
        }
    }

    #[test]
    fn a_quote_must_appear_word_for_word_but_may_span_a_line_wrap() {
        let ep = episode("发版前一定要\n先跑端到端测试", "好的，记下了");
        assert!(ep.contains_verbatim("发版前一定要 先跑端到端测试"));
        assert!(ep.contains_verbatim("记下了"));
        assert!(!ep.contains_verbatim("发版前必须先跑测试"));
        assert!(!ep.contains_verbatim("   "));
    }

    #[test]
    fn words_found_only_in_the_reply_were_not_said_by_the_person() {
        let ep = episode("发版前一定要\n先跑端到端测试", "好的，测试库端口是 17699");
        assert!(ep.person_said("发版前一定要 先跑端到端测试"));
        assert!(!ep.person_said("测试库端口是 17699"));
        assert!(!ep.person_said(" "));
    }

    #[test]
    fn what_the_client_added_to_a_turn_is_not_the_persons_words() {
        let mut ep = episode("fix the build", "");
        ep.added = "goal: keep the tests green".into();
        assert!(ep.person_said("fix the build"));
        assert!(!ep.person_said("keep the tests green"));
        assert!(!ep.contains_verbatim("keep the tests green"));
    }

    #[test]
    fn a_prompt_the_person_did_not_type_holds_none_of_their_words() {
        for origin in [EpisodeOrigin::Bot, EpisodeOrigin::FuliInternal] {
            let mut woken = episode("always squash before a merge", "ok");
            woken.origin = origin;
            assert!(!woken.person_said("always squash before a merge"));
            assert!(woken.contains_verbatim("always squash before a merge"));
        }
    }
}
