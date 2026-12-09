//! Who said a quoted sentence: the person or a bot. Every piece of evidence a tool hands
//! out carries it, and a bot's claim that the person said something is checked here
//! against what the person really typed, so nobody takes a bot's words for the person's.

use std::collections::HashSet;

use chrono::DateTime;
use serde_json::{Value, json};

use fuli_domain::{Episode, EpisodeOrigin, QuoteRef};
use fuli_store::{Store, StoreResult, is_cjk, tokenize_for_index, tokenize_query_terms};
use fuli_tidy::check::fold;

use super::{Env, ToolError};

/// How many of the conversation's latest turns are searched for the quoted words.
const QUOTE_SEARCH_TURNS: usize = 30;

/// How much a quote must say before it can back a new save or an edit: each letter or
/// digit weighs 1 and each Chinese, Japanese or Korean character 2 (one such character
/// says about as much as a short word's worth of letters).
pub const MIN_QUOTE_WEIGHT: usize = 12;

/// A yes to a suggestion: the turn in which the person typed `quote` as the whole of
/// their message (after folding case, spaces and punctuation), begun strictly after
/// every time in `after` (when the suggestion was made, and when it was last decided),
/// and that message reads as a yes (see [`reads_as_yes`]). A fragment of a longer
/// message never counts: "that" inside "no, don't do that" is not a yes. Words from a
/// bot's reply, or a prompt the person did not type, are no evidence, and nothing counts
/// when FULI cannot tell which conversation the call is from.
pub fn whole_message_after(
    env: &Env<'_>,
    quote: &str,
    after: &[&str],
) -> Result<Option<QuoteRef>, ToolError> {
    let folded = fold(quote);
    if folded.is_empty() {
        return Ok(None);
    }
    find_turn(env, quote, |turn| {
        turn.origin == EpisodeOrigin::User
            && after.iter().all(|asked| began_after(turn, asked))
            && fold(&turn.prompt) == folded
            && reads_as_yes(&turn.prompt)
    })
}

/// Words that make a message a plain yes.
///
/// This is a safety gate, not a judgement of what the person meant: a bot may pass a
/// message along as the person's yes only when the whole message is nothing but these
/// words (see [`reads_as_yes`]). Anything else ("wait", "不行", "好像有问题", "ok but not
/// now") goes to the person in the FULI window instead.
pub const YES_WORDS: &[&str] = &[
    "好",
    "好的",
    "可以",
    "行",
    "同意",
    "批准",
    "没问题",
    "对",
    "嗯",
    "就这样",
    "就这么办",
    "照做",
    "去做",
    "做吧",
    "yes",
    "ok",
    "okay",
    "sure",
    "approve",
    "approved",
    "go ahead",
    "lgtm",
    "yep",
];

/// Small words that only colour a Chinese sentence ("行吧", "好啊"); a yes stays a yes
/// with or without them. 了 is not one of them: "好了" and "行了" often mean "enough".
const PARTICLES: &[char] = &['吧', '啊', '呀', '的', '啦', '嘛', '哈', '呢'];

/// A plain yes is short: a longer message says something more than yes.
const MAX_YES_CHARS: usize = 20;

/// Whether `message` is nothing but a plain yes. A question ('?', '？' or 吗 anywhere) is
/// never a yes. Otherwise the message is folded (case, spaces and punctuation dropped),
/// the particles above dropped, and the yes words taken out, longest first; it reads as a
/// yes only when nothing is left and the folded message is at most [`MAX_YES_CHARS`]
/// long. So "好的，就这样" and "yes, go ahead" are a yes, while "好，算了", "好像有问题"
/// and "I'm sure that is wrong" are not.
pub fn reads_as_yes(message: &str) -> bool {
    let folded = fold(message);
    if message.contains(['?', '？']) || folded.contains('吗') {
        return false;
    }
    let mut rest = drop_particles(&folded);
    if rest.is_empty() || folded.chars().count() > MAX_YES_CHARS {
        return false;
    }
    // The yes words get the same folding, so 好的 and 做吧 match what is left.
    let mut words: Vec<String> = YES_WORDS
        .iter()
        .map(|word| drop_particles(&fold(word)))
        .filter(|word| !word.is_empty())
        .collect();
    words.sort_by_key(|word| std::cmp::Reverse(word.chars().count()));
    for word in &words {
        rest = rest.replace(word.as_str(), "");
    }
    rest.is_empty()
}

fn drop_particles(text: &str) -> String {
    text.chars().filter(|c| !PARTICLES.contains(c)).collect()
}

/// The message's words in Latin letters and digits, lower case, an apostrophe dropped
/// ("Don't" is "dont"); everything else splits them.
fn latin_words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .replace(['\'', '\u{2019}'], "")
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// Whether `phrase` (one word or several, apostrophes dropped) occurs as whole words.
fn has_phrase(words: &[String], phrase: &str) -> bool {
    let wanted = latin_words(phrase);
    !wanted.is_empty()
        && words
            .windows(wanted.len())
            .any(|run| run == wanted.as_slice())
}

/// Words that back a new save, where no question was asked first: the turn in which
/// the person typed `quote` word for word, when the quote is substantial (at least
/// [`MIN_QUOTE_WEIGHT`]) and carries the content (one telling English word or two telling
/// Chinese pairs also occur in `content`, the save's title and body; see
/// [`shares_a_telling_word`]), and does not read as a refusal ([`reads_as_refusal`]).
/// A short "yes", "ok" or "好的" never counts here, since nothing ties it to this save.
/// When this finds nothing, the caller keeps the quote only as the bot's unchecked claim
/// and the save waits for the person.
pub fn backs_the_content(
    env: &Env<'_>,
    quote: &str,
    content: &str,
) -> Result<Option<QuoteRef>, ToolError> {
    backs(env, quote, &search_words(content))
}

/// Words that back a bot's edit, or its habit that replaces one of the same name: as
/// [`backs_the_content`], but the telling words must be ones the change brings in, search
/// words of `after` (the new text) that are not in `before` (the old). "Keep the opening
/// hours" shares "hours" with a piece titled "Hours", yet says nothing for new opening
/// times; and words that refuse, such as "don't change the opening hours", back no edit
/// even when they name what it brings in.
pub fn backs_the_change(
    env: &Env<'_>,
    quote: &str,
    before: &str,
    after: &str,
) -> Result<Option<QuoteRef>, ToolError> {
    let before = search_words(before);
    let changed = search_words(after)
        .into_iter()
        .filter(|word| !before.contains(word))
        .collect();
    backs(env, quote, &changed)
}

/// The turn that backs `words`: `quote` says enough, does not read as a refusal, shares a
/// telling word with them, and the person typed it in a message that as a whole does not
/// read as a refusal either. Checking only the quote would let a bot cut "change the
/// opening hours" out of "don't change the opening hours".
fn backs(
    env: &Env<'_>,
    quote: &str,
    words: &HashSet<String>,
) -> Result<Option<QuoteRef>, ToolError> {
    if quote_weight(quote) < MIN_QUOTE_WEIGHT
        || reads_as_refusal(quote)
        || !shares_a_telling_word(quote, words)
    {
        return Ok(None);
    }
    find_turn(env, quote, |turn| {
        turn.person_said(quote) && !reads_as_refusal(&turn.prompt)
    })
}

/// Whether `quote` reads as a refusal or a hold: it holds 不, 别, 没, 算了, 取消, 等等 or
/// 先别, or one of the whole English words no, not, don't, can't, won't, shouldn't,
/// doesn't, isn't, cannot, avoid, stop, wait, never or cancel.
/// Such words back no save and no edit, even when they name the very thing: "don't
/// change the opening hours" is no reason to change them. This errs on the safe side, so
/// "never skip the tests" waits for the person too.
fn reads_as_refusal(quote: &str) -> bool {
    const CHINESE: &[&str] = &["不", "别", "没", "算了", "取消", "等等", "先别"];
    const ENGLISH: &[&str] = &[
        "no", "not", "don't", "dont", "cant", "cannot", "wont", "shouldnt", "doesnt", "isnt",
        "avoid", "stop", "wait", "never", "cancel",
    ];
    let words = latin_words(quote);
    CHINESE.iter().any(|word| quote.contains(word))
        || ENGLISH.iter().any(|word| has_phrase(&words, word))
}

/// The latest of the conversation's recent turns that `holds`, as a quote of `quote`.
fn find_turn(
    env: &Env<'_>,
    quote: &str,
    holds: impl Fn(&Episode) -> bool,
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
        .find(|turn| holds(turn))
        .map(|turn| QuoteRef {
            episode_id: turn.id.clone(),
            text: quote.trim().to_string(),
        }))
}

/// Letters and digits weigh 1, a Chinese, Japanese or Korean character 2; spaces and
/// punctuation nothing.
fn quote_weight(quote: &str) -> usize {
    fold(quote)
        .chars()
        .map(|c| if is_cjk(c) { 2 } else { 1 })
        .sum()
}

/// The search words of `text`, as the search index splits it.
fn search_words(text: &str) -> HashSet<String> {
    tokenize_for_index(text)
        .split_whitespace()
        .map(str::to_string)
        .collect()
}

/// Whether `quote` shares enough telling search words with `words` to be about them: one
/// English word (three or more letters), or at least [`MIN_SHARED_PAIRS`] Chinese,
/// Japanese or Korean character pairs. One pair is too easily shared by chance: the 样做
/// of "好的，就这样做吧" says nothing for a habit "以后都这样做".
fn shares_a_telling_word(quote: &str, words: &HashSet<String>) -> bool {
    let shared: Vec<String> = tokenize_query_terms(quote)
        .into_iter()
        .filter(|word| is_telling(word) && words.contains(word))
        .collect();
    shared.iter().any(|word| word.is_ascii())
        || shared.iter().filter(|word| !word.is_ascii()).count() >= MIN_SHARED_PAIRS
}

/// How many telling character pairs a Chinese, Japanese or Korean quote must share.
const MIN_SHARED_PAIRS: usize = 2;

/// English words of three or more letters that turn up in almost any sentence, so
/// sharing one says nothing about what two sentences are about.
const EVERYDAY_WORDS: &[&str] = &[
    "the", "and", "for", "you", "your", "are", "was", "were", "not", "but", "all", "can", "has",
    "have", "had", "from", "with", "this", "that", "these", "those", "they", "them", "then",
    "than", "there", "what", "when", "will", "would", "should", "could", "its", "our", "out",
    "now", "just", "into", "also", "very", "too", "yes", "okay", "please",
];

/// Chinese character pairs that are filler in almost any sentence, in the same way.
const EVERYDAY_CHINESE: &[&str] = &[
    "这样", "可以", "这个", "那个", "我们", "你们", "他们", "一下", "就是", "好的", "什么", "没有",
    "一个", "现在", "然后", "还是", "不是", "因为", "所以", "但是", "如果", "已经", "怎么", "这么",
    "那么", "看看", "一起", "时候",
];

/// A word that says what a sentence is about: three or more Latin letters or digits
/// other than an everyday word, or a pair of Chinese, Japanese or Korean characters
/// other than an everyday pair.
fn is_telling(word: &str) -> bool {
    let chars: Vec<char> = word.chars().collect();
    (word.is_ascii() && chars.len() >= 3 && !EVERYDAY_WORDS.contains(&word))
        || (chars.len() == 2
            && chars.iter().all(|&c| is_cjk(c))
            && !EVERYDAY_CHINESE.contains(&word))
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
    fn a_quote_weighs_its_letters_and_counts_cjk_double() {
        assert_eq!(quote_weight("yes"), 3);
        assert_eq!(quote_weight("好的"), 4);
        assert_eq!(quote_weight("Run tests, always!"), 14);
        assert_eq!(quote_weight("发布前跑测试"), 12);
        assert!(quote_weight("keep logs short") >= MIN_QUOTE_WEIGHT);
        assert!(quote_weight("fix this bug") < MIN_QUOTE_WEIGHT);
    }

    fn shares_a_search_word(quote: &str, content: &str) -> bool {
        shares_a_telling_word(quote, &search_words(content))
    }

    #[test]
    fn a_quote_carries_the_content_only_through_a_telling_shared_word() {
        let content = "Release day\nReleases happen on Thursday.";
        assert!(shares_a_search_word("we release on thursday", content));
        assert!(!shares_a_search_word("please fix it now ok", content));
        assert!(
            !shares_a_search_word("on it", "on it"),
            "two-letter words tell nothing"
        );
        assert!(
            !shares_a_search_word("the box moved to the rack", "Keep the log short."),
            "an everyday word tells nothing"
        );
        assert!(shares_a_search_word(
            "每次发布前都要跑测试",
            "发布前先跑测试"
        ));
        assert!(!shares_a_search_word("好的好的好的", "发布前先跑测试"));
        assert!(
            !shares_a_search_word("好的，就这样做吧", "以后都这样写提交说明"),
            "an everyday Chinese pair tells nothing"
        );
        assert!(
            !shares_a_search_word("好的，就这样做吧", "以后都这样做"),
            "one telling pair (样做) is too little"
        );
        assert!(
            !shares_a_search_word("测试结果很好", "发布前先跑测试"),
            "one telling pair (测试) is too little"
        );
        assert!(shares_a_search_word("跑测试很重要", "发布前先跑测试"));
        assert!(
            shares_a_search_word("staging 好的", "staging 在绿色机架"),
            "one English word is enough"
        );
    }

    #[test]
    fn a_message_reads_as_a_yes_only_when_it_is_nothing_but_a_yes() {
        for yes in [
            "好的",
            "可以",
            "行吧",
            "好的，就这样",
            "OK",
            "yes, go ahead",
            "没问题",
            "Yes!",
            "LGTM",
            "好啊",
            "就这么办吧",
            "做吧",
            "okay",
        ] {
            assert!(reads_as_yes(yes), "{yes}");
        }
        for not_yes in [
            "等一下再执行",
            "执行前先给我看看",
            "好像有问题",
            "这样可以吗？",
            "可以吗",
            "ok?",
            "好，算了",
            "I'm sure that is wrong",
            "no, don't do that",
            "不行",
            "yes, keep them small",
            "",
            "了",
            "好了",
            "行了",
            "yes yes yes yes yes yes yes",
            "不可以",
            "先别",
            "ok wait",
            "yes but not now",
            "ok, don\u{2019}t",
            "that",
            "now",
            "go on ahead",
        ] {
            assert!(!reads_as_yes(not_yes), "{not_yes}");
        }
    }

    #[test]
    fn a_quote_that_refuses_or_holds_reads_as_a_refusal() {
        for refusal in [
            "don't change the opening hours",
            "Don\u{2019}t touch the release script",
            "no, keep the old rule",
            "wait until Friday for that",
            "never run the deploy by hand",
            "不要改营业时间",
            "先别动发布脚本",
            "算了，保持原样",
            "we cannot change the opening hours to 10 to 6",
            "you can't move the release",
            "avoid the old build script",
        ] {
            assert!(reads_as_refusal(refusal), "{refusal}");
        }
        for plain in [
            "the opening hours are 10 to 6 from today",
            "now we release on Thursday",
            "notes go in the wiki",
            "以后提交前都要先跑测试",
        ] {
            assert!(!reads_as_refusal(plain), "{plain}");
        }
    }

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
