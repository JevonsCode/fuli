//! A rough, explainable check of which words of the question the returned pieces mention.
//! It splits the question into words, drops a few particles, and looks for each word among
//! the index's own tokens of each piece (title, body and the other names it goes by), so
//! it judges with what the search matched on: `auth` is found in `AuthService` and
//! `gpui_kit` in `gpui-kit`, as the index finds them. It cannot tell a right answer from a
//! wrong one; it only names what nothing mentions, and the bot judges the rest.

use std::collections::HashSet;

use fuli_domain::RecallHit;
use fuli_store::{is_cjk, tokenize_for_index, tokenize_query_terms};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Coverage {
    /// Every word of the question appears in the pieces.
    All,
    /// Some do not; these parts of the question are mentioned nowhere.
    Some { missing: Vec<String> },
    /// Not one word of the question, nor any part of one, appears.
    None,
    /// No word was found in what was read, but a body was longer than the part read (see
    /// [`BODY_BYTES`]), so its rest may still mention them. Never judged a miss.
    Unknown,
}

impl Coverage {
    /// The parts of the question nothing mentions (empty for `All`, `None` and `Unknown`).
    pub fn missing(&self) -> &[String] {
        match self {
            Coverage::Some { missing } => missing,
            _ => &[],
        }
    }
}

const ASCII_FILLER: &[&str] = &[
    "the", "an", "is", "are", "was", "to", "of", "in", "on", "for", "do", "does", "did", "how",
    "what", "where", "which", "who", "when", "why", "and", "or", "it", "we", "my", "our", "can",
    "with", "this", "that",
];
/// Particles that never start a word of their own; a Chinese run is cut at them. Anything
/// more would cut real words (在线, 和平), so question words stay in and are simply
/// reported when nothing mentions them.
const CJK_FILLER: &str = "的了吗呢吧啊呀";
/// A Chinese phrase counts as mentioned when at least half of its two-character windows are.
const CJK_WINDOW_SHARE: f64 = 0.5;
/// How much of each body the check reads, in bytes. The start of a piece says what it is
/// about; reading a very long turn or note whole would slow every lookup.
const BODY_BYTES: usize = 8 * 1024;

/// Checks the question against the titles of `hits`, the other names they go by and the
/// bodies they still carry (the first 8 KB of each, see `tokens_of`).
pub fn term_coverage(query: &str, hits: &[RecallHit]) -> Coverage {
    let words = topic_words(query);
    if words.is_empty() || hits.is_empty() {
        // Nothing to check against; the caller reports "no hits" on its own.
        return Coverage::All;
    }
    let (missing, touched) = check(&words, &tokens_of(hits));
    if missing.is_empty() {
        Coverage::All
    } else if !touched && hits.iter().any(body_was_cut) {
        // The words may sit in the part not read: a cut body never turns a match into a miss.
        Coverage::Unknown
    } else if !touched {
        Coverage::None
    } else {
        Coverage::Some { missing }
    }
}

/// The parts of the question `hits` do not mention, also when they mention none of it
/// (where [`Coverage::None`] names no words). Empty when there are no hits to judge.
pub fn unmentioned(query: &str, hits: &[RecallHit]) -> Vec<String> {
    let words = topic_words(query);
    if words.is_empty() || hits.is_empty() {
        return Vec::new();
    }
    check(&words, &tokens_of(hits)).0
}

/// The words not found (whole, or the stretches of a Chinese phrase not found), and
/// whether any word was found at least in part.
fn check(words: &[String], tokens: &HashSet<String>) -> (Vec<String>, bool) {
    let mut missing = Vec::new();
    let mut touched = false;
    for word in words {
        match find(word, tokens) {
            Found::Whole => touched = true,
            Found::Part(rest) => {
                touched = true;
                missing.extend(rest);
            }
            Found::Nothing => missing.push(word.clone()),
        }
    }
    (missing, touched)
}

/// Whether only the first [`BODY_BYTES`] of the hit's body were read.
fn body_was_cut(hit: &RecallHit) -> bool {
    hit.body.as_deref().is_some_and(|b| b.len() > BODY_BYTES)
}

/// Every token the search index makes of the hits' titles, other names and bodies. Only
/// the first [`BODY_BYTES`] of each body are read (cut where a character ends), so a word
/// that first appears further down a very long body is not seen here (see
/// [`Coverage::Unknown`]).
fn tokens_of(hits: &[RecallHit]) -> HashSet<String> {
    let mut text = String::new();
    for hit in hits {
        let body = hit.body.as_deref().unwrap_or("");
        let body = &body[..body.floor_char_boundary(BODY_BYTES)];
        let parts = [hit.title.as_str(), body]
            .into_iter()
            .chain(hit.aliases.iter().map(String::as_str));
        for part in parts {
            text.push_str(part);
            text.push('\n');
        }
    }
    tokenize_for_index(&text)
        .split(' ')
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect()
}

/// The words of a question that name what it is about, each once. A word keeps the case it
/// was written in, so its joined-up parts are found as the search finds them (`AuthService`
/// is also `auth` and `service`); two spellings that differ only in case are one word.
fn topic_words(query: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |word: String| {
        if !out.iter().any(|w| w.eq_ignore_ascii_case(&word)) {
            out.push(word);
        }
    };
    let mut ascii = String::new();
    let mut cjk = String::new();
    for ch in query.chars().chain(std::iter::once(' ')) {
        let is_ascii_word = ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.');
        let is_topic_cjk = is_cjk(ch) && !CJK_FILLER.contains(ch);
        if !is_ascii_word && !ascii.is_empty() {
            let word = ascii.trim_matches(['_', '-', '.']);
            if word.len() >= 2 && !ASCII_FILLER.contains(&word.to_lowercase().as_str()) {
                push(word.to_string());
            }
            ascii.clear();
        }
        if !is_topic_cjk && !cjk.is_empty() {
            if cjk.chars().count() >= 2 {
                push(std::mem::take(&mut cjk));
            }
            cjk.clear();
        }
        if is_ascii_word {
            ascii.push(ch);
        } else if is_topic_cjk {
            cjk.push(ch);
        }
    }
    out
}

enum Found {
    Whole,
    /// Some of a Chinese phrase is there; these stretches of it are not.
    Part(Vec<String>),
    Nothing,
}

fn find(word: &str, tokens: &HashSet<String>) -> Found {
    let chars: Vec<char> = word.chars().collect();
    if !chars.iter().all(|c| is_cjk(*c)) {
        return find_ascii(word, tokens);
    }
    // The index keeps a Chinese run as its two-character windows.
    let found: Vec<bool> = chars
        .windows(2)
        .map(|w| tokens.contains(&w.iter().collect::<String>()))
        .collect();
    let seen = found.iter().filter(|f| **f).count();
    if seen == 0 {
        return Found::Nothing;
    }
    if seen == found.len()
        || (chars.len() >= 3 && seen as f64 / found.len() as f64 >= CJK_WINDOW_SHARE)
    {
        return Found::Whole;
    }
    // Name only the stretches no found window covers, so "错误码怎么编" reports 怎么编.
    let mut covered = vec![false; chars.len()];
    for (at, hit) in found.iter().enumerate() {
        if *hit {
            covered[at] = true;
            covered[at + 1] = true;
        }
    }
    let mut rest = Vec::new();
    let mut run = String::new();
    for (ch, seen) in chars.iter().zip(&covered).chain([(&' ', &true)]) {
        if *seen {
            if run.chars().count() >= 2 {
                rest.push(std::mem::take(&mut run));
            }
            run.clear();
        } else {
            run.push(*ch);
        }
    }
    if rest.is_empty() {
        rest.push(word.to_string());
    }
    Found::Part(rest)
}

/// A word made of letters, digits and `_-.` is mentioned when the index holds it whole, as
/// the index writes it (`gpui-kit` as `gpui_kit`, and `auth` as a part of `AuthService`), so
/// "port" is not found in "report". Holding only some of its parts touches it but leaves it
/// named as not mentioned.
fn find_ascii(word: &str, tokens: &HashSet<String>) -> Found {
    let terms = tokenize_query_terms(word);
    let Some((whole, parts)) = terms.split_first() else {
        return Found::Nothing;
    };
    if tokens.contains(whole) {
        return Found::Whole;
    }
    let some_part = parts
        .iter()
        .filter(|p| !p.chars().all(|c| c.is_ascii_digit()))
        .any(|p| tokens.contains(p));
    match some_part {
        true => Found::Part(vec![word.to_string()]),
        false => Found::Nothing,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fuli_domain::HitKind;

    fn hit(title: &str, body: &str) -> RecallHit {
        RecallHit {
            kind: HitKind::Knowledge,
            id: "k".into(),
            title: title.into(),
            body: Some(body.into()),
            score: 1.0,
            project_id: None,
            updated: String::new(),
            by: String::new(),
            review: false,
            conflicts_with: vec![],
            cite: String::new(),
            aliases: vec![],
        }
    }

    #[test]
    fn particles_are_dropped_and_every_other_word_is_kept() {
        assert_eq!(
            topic_words("测试环境的地址是什么？"),
            vec!["测试环境", "地址是什么"]
        );
        assert_eq!(
            topic_words("How do we deploy to Staging?"),
            vec!["deploy", "Staging"]
        );
        assert_eq!(topic_words("gpui-kit 的版本"), vec!["gpui-kit", "版本"]);
        // 在 and 和 start real words, so they no longer cut a phrase.
        assert_eq!(topic_words("在线和平"), vec!["在线和平"]);
        assert!(topic_words("的了吗").is_empty());
    }

    #[test]
    fn a_question_fully_mentioned_is_covered() {
        let hits = [hit("测试环境地址", "测试环境在 staging.example.test")];
        assert_eq!(term_coverage("测试环境的地址", &hits), Coverage::All);
        assert_eq!(term_coverage("staging 地址", &hits), Coverage::All);
    }

    #[test]
    fn a_word_nobody_mentions_is_reported_as_missing() {
        let hits = [hit("测试环境地址", "测试环境在 staging.example.test")];
        assert_eq!(
            term_coverage("测试环境的地址，数据库口令", &hits),
            Coverage::Some {
                missing: vec!["数据库口令".into()]
            }
        );
        assert_eq!(term_coverage("回滚步骤", &hits), Coverage::None);
    }

    #[test]
    fn only_the_part_of_a_chinese_phrase_nobody_mentions_is_named() {
        let hits = [hit("错误码约定", "错误码一律用四位数字")];
        assert_eq!(
            term_coverage("错误码怎么编", &hits),
            Coverage::Some {
                missing: vec!["怎么编".into()]
            }
        );
    }

    #[test]
    fn a_chinese_phrase_split_by_other_words_still_counts() {
        // "发版流程" is not in the text as one run, but half of its windows are.
        let hits = [hit("发版", "每次发版都按这个流程走")];
        assert_eq!(term_coverage("发版流程", &hits), Coverage::All);
    }

    #[test]
    fn an_english_word_counts_only_as_a_whole_word() {
        let hits = [hit("Quarterly report", "Sent as a PDF.")];
        assert_eq!(term_coverage("port", &hits), Coverage::None);
        assert_eq!(term_coverage("report", &hits), Coverage::All);
        let hits = [hit("端口", "预发布在8443端口, port 8443")];
        assert_eq!(term_coverage("port", &hits), Coverage::All);
    }

    #[test]
    fn a_body_that_was_not_handed_over_does_not_count() {
        let mut cut = hit("部署", "回滚用 rollback.sh");
        cut.body = None;
        assert_eq!(term_coverage("rollback", &[cut]), Coverage::None);
    }

    #[test]
    fn a_word_counts_where_the_index_matched_it() {
        // An other-language name the piece goes by.
        let mut release = hit("发版流程", "先跑端到端测试再打 tag");
        release.aliases = vec!["release".into(), "release process".into()];
        assert_eq!(
            term_coverage("release process", std::slice::from_ref(&release)),
            Coverage::All
        );
        // A part of a joined-up name, and a name written with another separator.
        assert_eq!(
            term_coverage("auth", &[hit("AuthService", "登录走这里")]),
            Coverage::All
        );
        assert_eq!(
            term_coverage("gpui_kit", &[hit("界面库", "用 gpui-kit 0.3")]),
            Coverage::All
        );
        // Only some parts of a name: touched, but the name itself is not mentioned.
        assert_eq!(
            term_coverage("gpui-kit", &[hit("界面库", "gpui and a kit")]),
            Coverage::Some {
                missing: vec!["gpui-kit".into()]
            }
        );
    }

    #[test]
    fn unmentioned_names_every_word_also_when_none_is_mentioned() {
        let hits = [hit("部署", "走流水线")];
        assert_eq!(
            unmentioned("rollback 回滚", &hits),
            vec!["rollback", "回滚"]
        );
        assert!(unmentioned("rollback", &[]).is_empty());
    }

    #[test]
    fn a_question_made_only_of_particles_cannot_be_judged_and_is_not_held_against_the_hits() {
        let hits = [hit("x", "y")];
        assert_eq!(term_coverage("的了吗", &hits), Coverage::All);
    }

    #[test]
    fn a_joined_up_name_in_the_question_is_split_as_the_search_splits_it() {
        // Lower-cased first, AuthService was one word that "auth service" never touched.
        let hits = [hit("Login", "the auth service checks the token")];
        assert_eq!(
            term_coverage("AuthService", &hits),
            Coverage::Some {
                missing: vec!["AuthService".into()]
            },
            "its parts are mentioned, the joined name itself is not"
        );
        assert_eq!(
            term_coverage("AuthService", &[hit("AuthService", "x")]),
            Coverage::All
        );
        // One word, whatever its case.
        assert_eq!(topic_words("Deploy deploy DEPLOY"), vec!["Deploy"]);
    }

    #[test]
    fn only_the_first_8_kb_of_a_body_is_read() {
        // A three-byte character sits across the 8 KB mark: the cut moves back to its start.
        let lead = format!("{}步", "x ".repeat(4095));
        assert!(!lead.is_char_boundary(BODY_BYTES));
        let near = hit("notes", &format!("{lead} rollback"));
        assert_eq!(
            unmentioned("rollback", std::slice::from_ref(&near)),
            vec!["rollback"],
            "a word past the first 8 KB is not read"
        );
        let early = hit("notes", &format!("rollback {lead}"));
        assert_eq!(term_coverage("rollback", &[early]), Coverage::All);
    }

    #[test]
    fn a_word_only_past_the_first_8_kb_is_not_judged_a_miss() {
        // The only matching word sits past the part read: not known, never "none".
        let long = hit("notes", &format!("{} rollback", "x ".repeat(5000)));
        assert_eq!(
            term_coverage("rollback", std::slice::from_ref(&long)),
            Coverage::Unknown
        );
        // A short body that mentions nothing is still a miss.
        assert_eq!(
            term_coverage("rollback", &[hit("notes", "x y")]),
            Coverage::None
        );
        // A word found elsewhere keeps the usual judgement.
        assert_eq!(
            term_coverage("rollback deploy", &[long, hit("rollback", "x")]),
            Coverage::Some {
                missing: vec!["deploy".into()]
            }
        );
    }
}
