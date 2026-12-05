//! A rough, explainable check of whether the pieces found mention what was asked.
//! It splits the question into words, drops filler, and looks for each word in the pieces.
//! It cannot tell a right answer from a wrong one; it only stops "found something" from
//! being reported as "found the answer".

use fuli_domain::RecallHit;
use fuli_store::is_cjk;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Coverage {
    /// Every word of the question appears in the pieces.
    All,
    /// Some do not.
    Some { missing: Vec<String> },
    /// None do.
    None,
}

const ASCII_FILLER: &[&str] = &[
    "the", "an", "is", "are", "was", "to", "of", "in", "on", "for", "do", "does", "did", "how",
    "what", "where", "which", "who", "when", "why", "and", "or", "it", "we", "my", "our", "can",
    "with", "this", "that",
];
/// Characters that carry no topic in a Chinese question; a run of text is cut at them.
const CJK_FILLER: &str = "的了吗呢吧啊呀是在和与或怎么什哪谁我你他她它们这那";
/// A Chinese phrase counts as mentioned when at least half of its two-character windows are.
const CJK_WINDOW_SHARE: f64 = 0.5;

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
    let missing: Vec<String> = words
        .iter()
        .filter(|word| !mentioned(word, &haystack))
        .cloned()
        .collect();
    if missing.is_empty() {
        Coverage::All
    } else if missing.len() == words.len() {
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

fn mentioned(word: &str, haystack: &str) -> bool {
    if haystack.contains(word) {
        return true;
    }
    let chars: Vec<char> = word.chars().collect();
    if chars.len() < 3 || !chars.iter().all(|c| is_cjk(*c)) {
        return false;
    }
    let windows: Vec<String> = chars.windows(2).map(|w| w.iter().collect()).collect();
    let found = windows
        .iter()
        .filter(|w| haystack.contains(w.as_str()))
        .count();
    found as f64 / windows.len() as f64 >= CJK_WINDOW_SHARE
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
            valid_to: None,
            conflicts_with: vec![],
            cite: String::new(),
        }
    }

    #[test]
    fn filler_is_dropped_and_topic_words_are_kept() {
        assert_eq!(
            topic_words("测试环境的地址是什么？"),
            vec!["测试环境", "地址"]
        );
        assert_eq!(
            topic_words("How do we deploy to Staging?"),
            vec!["deploy", "staging"]
        );
        assert_eq!(topic_words("gpui-kit 的版本"), vec!["gpui-kit", "版本"]);
        assert!(topic_words("是什么").is_empty());
    }

    #[test]
    fn a_question_fully_mentioned_is_covered() {
        let hits = [hit("测试环境地址", "测试环境在 staging.example.test")];
        assert_eq!(term_coverage("测试环境的地址是什么", &hits), Coverage::All);
        assert_eq!(term_coverage("staging 地址", &hits), Coverage::All);
    }

    #[test]
    fn a_word_nobody_mentions_is_reported_as_missing() {
        let hits = [hit("测试环境地址", "测试环境在 staging.example.test")];
        assert_eq!(
            term_coverage("测试环境的地址和数据库口令", &hits),
            Coverage::Some {
                missing: vec!["数据库口令".into()]
            }
        );
        assert_eq!(term_coverage("回滚步骤", &hits), Coverage::None);
    }

    #[test]
    fn a_chinese_phrase_split_by_other_words_still_counts() {
        // "发版流程" is not in the text as one run, but half of its windows are.
        let hits = [hit("发版", "每次发版都按这个流程走")];
        assert_eq!(term_coverage("发版流程", &hits), Coverage::All);
    }

    #[test]
    fn a_question_made_only_of_filler_cannot_be_judged_and_is_not_held_against_the_hits() {
        let hits = [hit("x", "y")];
        assert_eq!(term_coverage("是什么呢", &hits), Coverage::All);
    }
}
