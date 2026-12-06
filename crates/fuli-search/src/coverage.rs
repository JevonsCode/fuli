//! A rough, explainable check of which words of the question the returned pieces mention.
//! It splits the question into words, drops a few particles, and looks for each word in
//! the text a bot is actually given. It cannot tell a right answer from a wrong one; it
//! only names what nothing mentions, and the bot judges the rest.

use fuli_domain::RecallHit;
use fuli_store::is_cjk;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Coverage {
    /// Every word of the question appears in the pieces.
    All,
    /// Some do not; these parts of the question are mentioned nowhere.
    Some { missing: Vec<String> },
    /// Not one word of the question, nor any part of one, appears.
    None,
}

impl Coverage {
    /// The parts of the question nothing mentions (empty for `All` and `None`).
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

/// Checks the question against the titles of `hits` and the bodies they still carry.
pub fn term_coverage(query: &str, hits: &[RecallHit]) -> Coverage {
    let words = topic_words(query);
    if words.is_empty() || hits.is_empty() {
        // Nothing to check against; the caller reports "no hits" on its own.
        return Coverage::All;
    }
    let haystack: String = hits
        .iter()
        .flat_map(|h| [h.title.as_str(), h.body.as_deref().unwrap_or("")])
        .collect::<Vec<_>>()
        .join("\n")
        .to_lowercase();
    let mut missing = Vec::new();
    let mut touched = false;
    for word in &words {
        match find(word, &haystack) {
            Found::Whole => touched = true,
            Found::Part(rest) => {
                touched = true;
                missing.extend(rest);
            }
            Found::Nothing => missing.push(word.clone()),
        }
    }
    if missing.is_empty() {
        Coverage::All
    } else if !touched {
        Coverage::None
    } else {
        Coverage::Some { missing }
    }
}

/// The words of a question that name what it is about, lower-cased, each once.
fn topic_words(query: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |word: String| {
        if !out.contains(&word) {
            out.push(word);
        }
    };
    let mut ascii = String::new();
    let mut cjk = String::new();
    for ch in query.chars().chain(std::iter::once(' ')) {
        let is_ascii_word = ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.');
        let is_topic_cjk = is_cjk(ch) && !CJK_FILLER.contains(ch);
        if !is_ascii_word && !ascii.is_empty() {
            let word = ascii.trim_matches(['_', '-', '.']).to_lowercase();
            if word.len() >= 2 && !ASCII_FILLER.contains(&word.as_str()) {
                push(word);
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

fn find(word: &str, haystack: &str) -> Found {
    let chars: Vec<char> = word.chars().collect();
    if !chars.iter().all(|c| is_cjk(*c)) {
        return match contains_word(haystack, word) {
            true => Found::Whole,
            false => Found::Nothing,
        };
    }
    if haystack.contains(word) {
        return Found::Whole;
    }
    let found: Vec<bool> = chars
        .windows(2)
        .map(|w| haystack.contains(w.iter().collect::<String>().as_str()))
        .collect();
    let seen = found.iter().filter(|f| **f).count();
    if seen == 0 {
        return Found::Nothing;
    }
    if chars.len() >= 3 && seen as f64 / found.len() as f64 >= CJK_WINDOW_SHARE {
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

/// True when `word` appears with no letter or digit right before or after it, so "port"
/// is not found in "report".
fn contains_word(haystack: &str, word: &str) -> bool {
    let joined = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric());
    haystack.match_indices(word).any(|(at, _)| {
        !joined(haystack[..at].chars().next_back())
            && !joined(haystack[at + word.len()..].chars().next())
    })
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
            vec!["deploy", "staging"]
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
    fn a_question_made_only_of_particles_cannot_be_judged_and_is_not_held_against_the_hits() {
        let hits = [hit("x", "y")];
        assert_eq!(term_coverage("的了吗", &hits), Coverage::All);
    }
}
