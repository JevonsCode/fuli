//! Cuts raw turns into short numbered pieces. The model is shown the pieces and answers
//! with their numbers; evidence is then copied from the piece by code, so what gets stored
//! is always the original words, never the model's retelling of them.

use fuli_domain::{Episode, contains_secret, redact_secrets};

/// Who said a piece.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Speaker {
    Person,
    Bot,
}

impl Speaker {
    fn label(self) -> &'static str {
        match self {
            Self::Person => "person",
            Self::Bot => "bot",
        }
    }
}

/// One numbered piece of one turn. `text` is a slice of the original, unchanged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    /// `S1`, `S2`… unique within one sheet.
    pub id: String,
    pub episode_id: String,
    pub speaker: Speaker,
    pub text: String,
    /// Characters of the same message left out just before this piece, because the
    /// message was too long; 0 when nothing was.
    pub skipped_before: usize,
}

impl Span {
    /// A piece holding a key or password is never copied into evidence.
    pub fn holds_secret(&self) -> bool {
        contains_secret(&self.text)
    }
}

/// How much raw text one tidying call may carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpanLimits {
    /// A longer paragraph is cut at a sentence end.
    pub max_span_chars: usize,
    /// A bot's reply is mostly work output; only its beginning is shown.
    pub max_reply_chars_per_turn: usize,
    /// A longer prompt (a pasted log, say) keeps its start and its end and the middle is
    /// left out, so one paste cannot use up the whole run or be read only in part.
    pub max_prompt_chars_per_turn: usize,
    /// Turns that do not fit wait for the next run.
    pub max_total_chars: usize,
}

impl Default for SpanLimits {
    fn default() -> Self {
        Self {
            max_span_chars: 600,
            max_reply_chars_per_turn: 1500,
            max_prompt_chars_per_turn: 2500,
            max_total_chars: 24_000,
        }
    }
}

/// The numbered pieces of one batch of turns.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpanSheet {
    pub spans: Vec<Span>,
    /// Turns that made it onto the sheet, in order. The cursor moves to the last one.
    pub episode_ids: Vec<String>,
    /// The day each of those turns started (`2026-12-01`), in the same order.
    pub turn_days: Vec<String>,
    /// Turns that did not fit and wait for the next run.
    pub left_out: usize,
}

impl SpanSheet {
    /// Finds a piece by the number the model gave. `S3`, `s3`, `[S3]` and `3` all work.
    pub fn get(&self, raw_id: &str) -> Option<&Span> {
        let digits: String = raw_id.chars().filter(char::is_ascii_digit).collect();
        let n: usize = digits.parse().ok()?;
        let cleaned = raw_id.trim().trim_matches(|c| c == '[' || c == ']');
        let prefix_ok = cleaned.len() == digits.len()
            || (cleaned.len() == digits.len() + 1 && cleaned.starts_with(['S', 's']));
        if !prefix_ok || n == 0 {
            return None;
        }
        self.spans.get(n - 1)
    }

    pub fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }

    /// The text the model reads. Line breaks inside a piece are flattened and anything that
    /// looks like a key or password is hidden, here only; the stored piece keeps both.
    pub fn render(&self) -> String {
        let mut out = String::new();
        let mut current = "";
        let mut turn = 0;
        for span in &self.spans {
            if span.episode_id != current {
                current = &span.episode_id;
                turn += 1;
                let day = self
                    .episode_ids
                    .iter()
                    .position(|id| id == current)
                    .and_then(|at| self.turn_days.get(at))
                    .filter(|day| !day.is_empty());
                match day {
                    Some(day) => out.push_str(&format!("--- turn {turn}, {day} ---\n")),
                    None => out.push_str(&format!("--- turn {turn} ---\n")),
                }
            }
            if span.skipped_before > 0 {
                out.push_str(&format!(
                    "(… {} characters left out …)\n",
                    span.skipped_before
                ));
            }
            let flat = span.text.split_whitespace().collect::<Vec<_>>().join(" ");
            let flat = redact_secrets(&flat);
            out.push_str(&format!(
                "[{}] {}: {}\n",
                span.id,
                span.speaker.label(),
                flat
            ));
        }
        out
    }
}

/// Numbers the pieces of `episodes`, in order, until the size limit is reached.
/// At least the first turn is always taken, cut short if it alone is too large.
pub fn number_spans(episodes: &[Episode], limits: &SpanLimits) -> SpanSheet {
    let mut sheet = SpanSheet::default();
    let mut used = 0usize;
    for (position, episode) in episodes.iter().enumerate() {
        let (head, tail, skipped) =
            keep_both_ends(&episode.prompt, limits.max_prompt_chars_per_turn);
        let mut pieces: Vec<(Speaker, &str, usize)> = split_pieces(head, limits.max_span_chars)
            .into_iter()
            .map(|p| (Speaker::Person, p, 0))
            .collect();
        for (n, piece) in split_pieces(tail, limits.max_span_chars)
            .into_iter()
            .enumerate()
        {
            pieces.push((Speaker::Person, piece, if n == 0 { skipped } else { 0 }));
        }
        let reply_head = head_chars(&episode.reply, limits.max_reply_chars_per_turn);
        pieces.extend(
            split_pieces(reply_head, limits.max_span_chars)
                .into_iter()
                .map(|p| (Speaker::Bot, p, 0)),
        );
        let size: usize = pieces.iter().map(|(_, p, _)| p.chars().count()).sum();
        let first = sheet.episode_ids.is_empty();
        if !first && used + size > limits.max_total_chars {
            sheet.left_out = episodes.len() - position;
            break;
        }
        for (speaker, piece, skipped_before) in pieces {
            let len = piece.chars().count();
            if used + len > limits.max_total_chars && !sheet.spans.is_empty() {
                break;
            }
            used += len;
            sheet.spans.push(Span {
                id: format!("S{}", sheet.spans.len() + 1),
                episode_id: episode.id.clone(),
                speaker,
                text: piece.to_string(),
                skipped_before,
            });
        }
        sheet.episode_ids.push(episode.id.clone());
        let started = episode.started_at.trim();
        sheet
            .turn_days
            .push(started.get(..10).unwrap_or(started).to_string());
    }
    sheet
}

/// A text longer than `max_chars` as its start (four fifths) and its end (one fifth),
/// with how many characters were left out between them. A shorter text, or a limit of
/// 0, comes back whole with an empty end.
fn keep_both_ends(text: &str, max_chars: usize) -> (&str, &str, usize) {
    let total = text.chars().count();
    if max_chars == 0 || total <= max_chars {
        return (text, "", 0);
    }
    let tail_chars = max_chars / 5;
    let head = head_chars(text, max_chars - tail_chars);
    let tail_start = text
        .char_indices()
        .nth(total - tail_chars)
        .map_or(text.len(), |(byte, _)| byte);
    (head, &text[tail_start..], total - max_chars)
}

/// The first `max_chars` characters of `text`, cut on a character boundary.
fn head_chars(text: &str, max_chars: usize) -> &str {
    match text.char_indices().nth(max_chars) {
        Some((byte, _)) => &text[..byte],
        None => text,
    }
}

/// Paragraphs of `text`, each cut into pieces of at most `max_chars` characters.
fn split_pieces(text: &str, max_chars: usize) -> Vec<&str> {
    let max_chars = max_chars.max(1);
    let mut out = Vec::new();
    for paragraph in paragraphs(text) {
        let mut rest = paragraph;
        while rest.chars().count() > max_chars {
            let (head, tail) = rest.split_at(cut_point(rest, max_chars));
            if !head.trim().is_empty() {
                out.push(head.trim());
            }
            rest = tail.trim_start();
        }
        if !rest.trim().is_empty() {
            out.push(rest.trim());
        }
    }
    out
}

/// Runs of non-blank lines.
fn paragraphs(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        if line.trim().is_empty() {
            if let Some(from) = start.take() {
                out.push(&text[from..offset]);
            }
        } else if start.is_none() {
            start = Some(offset);
        }
        offset += line.len();
    }
    if let Some(from) = start {
        out.push(&text[from..]);
    }
    out
}

/// Where to cut a long paragraph: after the last sentence end in the second half of the
/// window, or at the window's edge when there is none.
fn cut_point(text: &str, max_chars: usize) -> usize {
    let limit = text
        .char_indices()
        .nth(max_chars)
        .map(|(byte, _)| byte)
        .unwrap_or(text.len());
    let half = max_chars / 2;
    let mut best = None;
    for (count, (byte, ch)) in text[..limit].char_indices().enumerate() {
        if count >= half && matches!(ch, '。' | '！' | '？' | '.' | '!' | '?' | '；' | ';' | '\n')
        {
            best = Some(byte + ch.len_utf8());
        }
    }
    best.unwrap_or(limit)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use fuli_domain::EpisodeOrigin;

    pub(crate) fn episode(id: &str, prompt: &str, reply: &str) -> Episode {
        Episode {
            id: id.into(),
            client_id: "claude-code".into(),
            session_id: "s1".into(),
            project_id: Some("p1".into()),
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
            ended_at: "2026-12-05T00:01:00Z".into(),
        }
    }

    #[test]
    fn every_piece_is_a_slice_of_what_was_said() {
        let eps = vec![
            episode(
                "e1",
                "发版前先跑端到端测试。\n\n以后都这样。",
                "好的，记下了。",
            ),
            episode("e2", "测试环境的地址是多少？", "在 staging.example.test。"),
        ];
        let sheet = number_spans(&eps, &SpanLimits::default());
        assert_eq!(sheet.episode_ids, vec!["e1", "e2"]);
        assert_eq!(sheet.left_out, 0);
        let ids: Vec<&str> = sheet.spans.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, vec!["S1", "S2", "S3", "S4", "S5"]);
        assert_eq!(sheet.spans[1].text, "以后都这样。");
        assert_eq!(sheet.spans[1].speaker, Speaker::Person);
        assert_eq!(sheet.spans[2].speaker, Speaker::Bot);
        for span in &sheet.spans {
            let ep = eps.iter().find(|e| e.id == span.episode_id).unwrap();
            assert!(ep.prompt.contains(&span.text) || ep.reply.contains(&span.text));
        }
    }

    #[test]
    fn a_piece_is_found_by_any_spelling_of_its_number() {
        let sheet = number_spans(
            &[episode("e1", "甲\n\n乙\n\n丙", "")],
            &SpanLimits::default(),
        );
        assert_eq!(sheet.get("S2").unwrap().text, "乙");
        assert_eq!(sheet.get("[s3]").unwrap().text, "丙");
        assert_eq!(sheet.get("1").unwrap().text, "甲");
        assert!(sheet.get("S4").is_none());
        assert!(sheet.get("S0").is_none());
        assert!(sheet.get("K2").is_none());
        assert!(sheet.get("").is_none());
    }

    #[test]
    fn a_long_paragraph_is_cut_at_a_sentence_end_and_a_long_reply_is_cut_short() {
        let sentence = "这是一句不长不短的话。";
        let long = sentence.repeat(30);
        let limits = SpanLimits {
            max_span_chars: 50,
            max_reply_chars_per_turn: 120,
            max_prompt_chars_per_turn: 10_000,
            max_total_chars: 10_000,
        };
        let sheet = number_spans(&[episode("e1", &long, &long)], &limits);
        let person: Vec<&Span> = sheet
            .spans
            .iter()
            .filter(|s| s.speaker == Speaker::Person)
            .collect();
        assert!(person.len() > 5);
        for span in &person {
            assert!(span.text.chars().count() <= 50);
            assert!(span.text.ends_with('。'), "{}", span.text);
        }
        let bot_chars: usize = sheet
            .spans
            .iter()
            .filter(|s| s.speaker == Speaker::Bot)
            .map(|s| s.text.chars().count())
            .sum();
        assert!(bot_chars <= 120);
    }

    #[test]
    fn turns_that_do_not_fit_wait_but_the_first_turn_is_always_taken() {
        let limits = SpanLimits {
            max_span_chars: 20,
            max_reply_chars_per_turn: 20,
            max_prompt_chars_per_turn: 1000,
            max_total_chars: 30,
        };
        let eps = vec![
            episode("e1", &"一".repeat(25), ""),
            episode("e2", &"二".repeat(25), ""),
            episode("e3", "三", ""),
        ];
        let sheet = number_spans(&eps, &limits);
        assert_eq!(sheet.episode_ids, vec!["e1"]);
        assert_eq!(sheet.left_out, 2);

        let huge = vec![episode("e1", &"字".repeat(200), "")];
        let sheet = number_spans(&huge, &limits);
        assert_eq!(sheet.episode_ids, vec!["e1"]);
        assert!(!sheet.is_empty());
    }

    #[test]
    fn a_huge_paste_keeps_its_start_and_end_and_says_what_was_left_out() {
        let paste = format!("开头说明。\n{}\n结尾的要求。", "日志行".repeat(5000));
        let eps = vec![
            episode("e1", &paste, "好"),
            episode("e2", "下一轮还在", "嗯"),
        ];
        let sheet = number_spans(&eps, &SpanLimits::default());
        assert_eq!(
            sheet.episode_ids,
            vec!["e1", "e2"],
            "the paste no longer crowds out the next turn"
        );
        let person: Vec<&Span> = sheet
            .spans
            .iter()
            .filter(|s| s.episode_id == "e1" && s.speaker == Speaker::Person)
            .collect();
        let kept: usize = person.iter().map(|s| s.text.chars().count()).sum();
        assert!(kept <= 2500);
        assert!(person[0].text.starts_with("开头说明。"));
        assert!(person.last().unwrap().text.ends_with("结尾的要求。"));
        let skipped: usize = person.iter().map(|s| s.skipped_before).sum();
        assert_eq!(skipped, paste.chars().count() - 2500);
        for span in &person {
            assert!(paste.contains(&span.text), "still the original words");
        }
        let text = sheet.render();
        assert!(text.contains(&format!("(… {skipped} characters left out …)\n")));
    }

    #[test]
    fn a_key_in_the_conversation_never_reaches_the_model() {
        let eps = vec![episode(
            "e1",
            "用这个 key：sk-test0000000000000000000000",
            "好",
        )];
        let sheet = number_spans(&eps, &SpanLimits::default());
        assert!(sheet.spans[0].holds_secret());
        assert!(!sheet.spans[1].holds_secret());
        let text = sheet.render();
        assert!(!text.contains("sk-test"));
        assert!(text.contains("[S1] person: 用这个 key：[redacted]"));
    }

    #[test]
    fn rendering_groups_pieces_by_turn_and_flattens_line_breaks() {
        let eps = vec![
            episode("e1", "第一行\n第二行", "好"),
            episode("e2", "下一轮", ""),
        ];
        let text = number_spans(&eps, &SpanLimits::default()).render();
        assert_eq!(
            text,
            "--- turn 1, 2026-12-05 ---\n[S1] person: 第一行 第二行\n[S2] bot: 好\n--- turn 2, 2026-12-05 ---\n[S3] person: 下一轮\n"
        );
    }
}
