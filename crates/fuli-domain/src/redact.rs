//! Keeps keys and passwords out of anything FULI copies somewhere else: the call log,
//! text sent to a tidying model, evidence quotes. Raw turns themselves are stored as sent.
//!
//! This catches the common shapes (well-known key prefixes, JWTs, private-key blocks, a
//! value right after a word like "password"). It is a seat belt, not a guarantee.

use std::borrow::Cow;

pub const REDACTED: &str = "[redacted]";

const KEY_PREFIXES: &[&str] = &[
    "sk-",
    "ghp_",
    "gho_",
    "ghs_",
    "ghu_",
    "github_pat_",
    "glpat-",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "npm_",
    "AKIA",
    "AIza",
];
const LABELS: &[&str] = &[
    "password",
    "passwd",
    "pwd",
    "secret",
    "token",
    "api_key",
    "apikey",
    "api-key",
    "access_key",
    "authorization",
    "bearer",
];
const CJK_LABELS: &[&str] = &["密码", "口令", "密钥", "令牌"];
const MIN_PREFIXED_LEN: usize = 20;
const MIN_LABELLED_LEN: usize = 8;

/// `text` with every secret-looking part replaced by `[redacted]`.
pub fn redact_secrets(text: &str) -> Cow<'_, str> {
    let ranges = secret_ranges(text);
    if ranges.is_empty() {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    for (start, end) in ranges {
        out.push_str(&text[copied..start]);
        out.push_str(REDACTED);
        copied = end;
    }
    out.push_str(&text[copied..]);
    Cow::Owned(out)
}

pub fn contains_secret(text: &str) -> bool {
    !secret_ranges(text).is_empty()
}

/// Byte ranges to hide, in order, never overlapping.
fn secret_ranges(text: &str) -> Vec<(usize, usize)> {
    let mut ranges = private_key_blocks(text);
    let mut prev: Option<(usize, usize)> = None;
    for (start, end) in words(text) {
        let word = &text[start..end];
        // A lone `=` or dash between a label and its value is punctuation, not a word.
        if !word.bytes().any(|b| b.is_ascii_alphanumeric()) {
            continue;
        }
        let gap = &text[prev.map_or(0, |(_, e)| e)..start];
        let prev_word = prev.map(|(s, e)| &text[s..e]).unwrap_or("");
        if looks_like_key(word) {
            ranges.push((start, end));
        } else if let Some(value_start) = labelled_inside(word) {
            ranges.push((start + value_start, end));
        } else if follows_label(prev_word, gap) && looks_like_a_value(word) {
            ranges.push((start, end));
        }
        prev = Some((start, end));
    }
    ranges.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
    for (start, end) in ranges {
        match merged.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    merged
}

fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+' | '/' | '=')
}

/// Runs of characters a key can be made of.
fn words(text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = None;
    for (byte, ch) in text.char_indices() {
        match (is_word_char(ch), start) {
            (true, None) => start = Some(byte),
            (false, Some(from)) => {
                out.push((from, byte));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(from) = start {
        out.push((from, text.len()));
    }
    out
}

fn looks_like_key(word: &str) -> bool {
    if word.len() >= MIN_PREFIXED_LEN && KEY_PREFIXES.iter().any(|p| word.starts_with(p)) {
        return true;
    }
    // A JWT: three base64 parts, the first always starting with `eyJ`.
    word.len() >= 40 && word.starts_with("eyJ") && word.matches('.').count() == 2
}

fn looks_like_a_value(word: &str) -> bool {
    word.len() >= MIN_LABELLED_LEN
        && word.bytes().any(|b| b.is_ascii_digit())
        && word.bytes().any(|b| b.is_ascii_alphabetic())
}

/// `password=hunter2x9` written as one word: where the value starts.
fn labelled_inside(word: &str) -> Option<usize> {
    let (label, value) = word.split_once('=')?;
    let label = label.to_ascii_lowercase();
    let is_label = LABELS.iter().any(|l| {
        label == *l || label.ends_with(&format!("_{l}")) || label.ends_with(&format!("-{l}"))
    });
    (is_label && looks_like_a_value(value)).then(|| word.len() - value.len())
}

/// True when the word before, or the text just before, announces a secret.
fn follows_label(prev_word: &str, gap: &str) -> bool {
    let between = |c: char| c.is_whitespace() || matches!(c, ':' | '：' | '=' | '"' | '\'' | '`');
    let tail = gap.trim_end_matches(|c: char| between(c) || matches!(c, '是' | '为'));
    if CJK_LABELS.iter().any(|l| tail.ends_with(l)) {
        return true;
    }
    if !gap.chars().all(between) || gap.is_empty() {
        return false;
    }
    let label = prev_word.trim_end_matches(['=', '.']).to_ascii_lowercase();
    LABELS.iter().any(|l| {
        label == *l || label.ends_with(&format!("_{l}")) || label.ends_with(&format!("-{l}"))
    })
}

/// `-----BEGIN … PRIVATE KEY-----` through the matching END line.
fn private_key_blocks(text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(found) = text[from..].find("-----BEGIN ") {
        let start = from + found;
        let header_end = text[start..].find('\n').map_or(text.len(), |n| start + n);
        if !text[start..header_end].contains("PRIVATE KEY") {
            from = header_end;
            continue;
        }
        let end = match text[header_end..].find("-----END ") {
            Some(n) => {
                let end_line = header_end + n;
                text[end_line..]
                    .find('\n')
                    .map_or(text.len(), |m| end_line + m)
            }
            None => text.len(),
        };
        out.push((start, end));
        from = end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // Every "secret" below is made up for these tests.
    const FAKE_KEY: &str = "sk-test0000000000000000000000";

    #[test]
    fn well_known_key_shapes_are_hidden_and_the_rest_is_untouched() {
        let text = format!("用这个 key：{FAKE_KEY}，然后重试。");
        assert_eq!(redact_secrets(&text), "用这个 key：[redacted]，然后重试。");
        assert!(contains_secret(&text));

        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ0ZXN0In0.c2lnbmF0dXJlLXRlc3Q";
        assert_eq!(
            redact_secrets(&format!("jwt {jwt} ok")),
            "jwt [redacted] ok"
        );
        assert_eq!(
            redact_secrets("ghp_000000000000000000000000000000000000"),
            "[redacted]"
        );
    }

    #[test]
    fn a_value_right_after_a_label_is_hidden() {
        assert_eq!(
            redact_secrets("password: hunter2x9a"),
            "password: [redacted]"
        );
        assert_eq!(
            redact_secrets("DB_PASSWORD=hunter2x9a"),
            "DB_PASSWORD=[redacted]"
        );
        assert_eq!(redact_secrets("密码是 hunter2x9a"), "密码是 [redacted]");
        assert_eq!(
            redact_secrets("api_key = \"abc12345xyz\""),
            "api_key = \"[redacted]\""
        );
        assert_eq!(
            redact_secrets("Authorization: Bearer abcdef123456"),
            "Authorization: Bearer [redacted]"
        );
    }

    #[test]
    fn ordinary_text_ids_and_numbers_are_left_alone() {
        for text in [
            "token 数大约 1200，省了一半",
            "the token budget is 4096 bytes",
            "id 0193a7c2-7b1e-7c3a-9d2e-5f6a7b8c9d0e",
            "commit a3a5bec33 on JVS/next-foundation",
            "password 输错三次会锁定",
            "见 https://example.test/docs/setup.html",
            "skeleton-screens-are-fine-here",
        ] {
            assert_eq!(redact_secrets(text), text, "{text}");
            assert!(!contains_secret(text));
        }
    }

    #[test]
    fn a_private_key_block_is_hidden_whole() {
        let text = "before\n-----BEGIN OPENSSH PRIVATE KEY-----\nAAAA\nBBBB\n-----END OPENSSH PRIVATE KEY-----\nafter";
        assert_eq!(redact_secrets(text), "before\n[redacted]\nafter");
        let cert = "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----";
        assert_eq!(redact_secrets(cert), cert);
    }
}
