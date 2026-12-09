//! Tolerant extraction of a JSON value from model text.
//!
//! Models wrap JSON in code fences, put prose before it, or add commentary
//! after it. This module finds the first complete top-level object or array
//! that parses, and reports a short snippet when there is none.

use serde_json::Value;

use crate::port::LlmError;

/// How many characters of the original text a `BadOutput` error quotes.
const SNIPPET_CHARS: usize = 80;

/// Returns the first JSON object or array found in `text`.
///
/// Tries, in order: the whole trimmed text, the contents of each code fence,
/// then every `{` or `[` in the text as the start of a balanced value.
pub fn extract_json(text: &str) -> Result<Value, LlmError> {
    if let Some(value) = parse_container(text.trim()) {
        return Ok(value);
    }
    for fenced in fenced_blocks(text) {
        if let Some(value) = first_balanced_value(fenced) {
            return Ok(value);
        }
    }
    first_balanced_value(text).ok_or_else(|| LlmError::BadOutput(no_json_message(text)))
}

/// Shortens `text` to a one-line snippet of at most `max_chars` characters.
pub fn snippet(text: &str, max_chars: usize) -> String {
    let flat: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let flat = flat.trim();
    if flat.chars().count() <= max_chars {
        return flat.to_string();
    }
    let cut: String = flat.chars().take(max_chars).collect();
    format!("{cut}...")
}

fn no_json_message(text: &str) -> String {
    if text.trim().is_empty() {
        "empty answer".to_string()
    } else {
        format!(
            "no JSON object or array in: {}",
            snippet(text, SNIPPET_CHARS)
        )
    }
}

/// Parses `text` only when it is a JSON object or array.
fn parse_container(text: &str) -> Option<Value> {
    match serde_json::from_str::<Value>(text) {
        Ok(value @ (Value::Object(_) | Value::Array(_))) => Some(value),
        _ => None,
    }
}

/// Returns the inner text of every ``` fenced block, in order.
/// The info string after the opening fence (such as `json`) is skipped.
fn fenced_blocks(text: &str) -> Vec<&str> {
    let mut blocks = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find("```") {
        let after_open = &rest[open + 3..];
        let body_start = after_open.find('\n').map_or(after_open.len(), |i| i + 1);
        let body = &after_open[body_start..];
        match body.find("```") {
            Some(close) => {
                blocks.push(&body[..close]);
                rest = &body[close + 3..];
            }
            None => {
                // An unclosed fence still holds the answer when the model stopped early.
                blocks.push(body);
                break;
            }
        }
    }
    blocks
}

/// Tries each `{` or `[` as the start of a balanced value and returns the
/// first one that parses as JSON.
fn first_balanced_value(text: &str) -> Option<Value> {
    for (start, c) in text.char_indices() {
        if c != '{' && c != '[' {
            continue;
        }
        if let Some(end) = balanced_end(text, start)
            && let Some(value) = parse_container(&text[start..end])
        {
            return Some(value);
        }
    }
    None
}

/// Finds the byte index just after the bracket that closes the one at
/// `start`, skipping brackets inside strings and honoring escapes.
/// Returns `None` when the brackets never balance or are mismatched.
fn balanced_end(text: &str, start: usize) -> Option<usize> {
    let mut closers: Vec<char> = Vec::new();
    let mut in_string = false;
    let mut escaped = false;
    for (offset, c) in text[start..].char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match c {
            '"' => in_string = true,
            '{' => closers.push('}'),
            '[' => closers.push(']'),
            '}' | ']' => {
                if closers.pop() != Some(c) {
                    return None;
                }
                if closers.is_empty() {
                    return Some(start + offset + c.len_utf8());
                }
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn plain_json_object_is_returned_as_is() {
        assert_eq!(extract_json(r#"{"a": 1}"#).unwrap(), json!({"a": 1}));
    }

    #[test]
    fn surrounding_whitespace_is_ignored() {
        assert_eq!(extract_json("\n\t  [1, 2]  \n").unwrap(), json!([1, 2]));
    }

    #[test]
    fn json_inside_a_json_tagged_fence_is_extracted() {
        let text = "Here you go:\n```json\n{\"decisions\": []}\n```\nThanks.";
        assert_eq!(extract_json(text).unwrap(), json!({"decisions": []}));
    }

    #[test]
    fn json_inside_an_untagged_fence_is_extracted() {
        let text = "```\n[{\"id\": \"c1\"}]\n```";
        assert_eq!(extract_json(text).unwrap(), json!([{"id": "c1"}]));
    }

    #[test]
    fn an_unclosed_fence_still_yields_its_json() {
        let text = "```json\n{\"ok\": true}\n";
        assert_eq!(extract_json(text).unwrap(), json!({"ok": true}));
    }

    #[test]
    fn prose_before_the_json_is_skipped() {
        let text = "Sure! Based on the candidates, my decisions are {\"keep\": [1]}";
        assert_eq!(extract_json(text).unwrap(), json!({"keep": [1]}));
    }

    #[test]
    fn commentary_after_the_json_is_dropped() {
        let text = "{\"keep\": true}\n\nLet me know if you want changes {or not}.";
        assert_eq!(extract_json(text).unwrap(), json!({"keep": true}));
    }

    #[test]
    fn braces_inside_strings_do_not_end_the_object() {
        let text = r#"Answer: {"note": "use } and { freely ]", "n": 2} done"#;
        assert_eq!(
            extract_json(text).unwrap(),
            json!({"note": "use } and { freely ]", "n": 2})
        );
    }

    #[test]
    fn escaped_quotes_inside_strings_are_honored() {
        let text = r#"x {"q": "he said \"}\" twice", "b": "back\\"} y"#;
        assert_eq!(
            extract_json(text).unwrap(),
            json!({"q": "he said \"}\" twice", "b": "back\\"})
        );
    }

    #[test]
    fn nested_objects_and_arrays_are_kept_whole() {
        let text = "result: {\"a\": {\"b\": [1, {\"c\": [2, 3]}]}} end";
        assert_eq!(
            extract_json(text).unwrap(),
            json!({"a": {"b": [1, {"c": [2, 3]}]}})
        );
    }

    #[test]
    fn a_top_level_array_is_extracted_from_prose() {
        let text = "The list is [\"x\", \"y\"] as requested.";
        assert_eq!(extract_json(text).unwrap(), json!(["x", "y"]));
    }

    #[test]
    fn a_bracketed_word_before_the_json_is_skipped() {
        let text = "[note] the answer follows: {\"v\": 1}";
        assert_eq!(extract_json(text).unwrap(), json!({"v": 1}));
    }

    #[test]
    fn non_ascii_text_around_the_json_is_handled() {
        let text = "好的，结果如下：{\"标题\": \"整理\"} 完成。";
        assert_eq!(extract_json(text).unwrap(), json!({"标题": "整理"}));
    }

    #[test]
    fn a_bare_scalar_is_not_accepted_as_a_decision() {
        assert!(matches!(extract_json("42"), Err(LlmError::BadOutput(_))));
    }

    #[test]
    fn garbage_text_is_reported_with_a_short_snippet() {
        let long = "no json here at all ".repeat(20);
        match extract_json(&long) {
            Err(LlmError::BadOutput(message)) => {
                assert!(message.contains("no json here"));
                assert!(message.len() < 140, "snippet too long: {message}");
            }
            other => panic!("expected BadOutput, got {other:?}"),
        }
    }

    #[test]
    fn a_truncated_object_is_reported_as_bad_output() {
        assert!(matches!(
            extract_json("{\"a\": [1, 2"),
            Err(LlmError::BadOutput(_))
        ));
    }

    #[test]
    fn mismatched_brackets_are_reported_as_bad_output() {
        assert!(matches!(
            extract_json("{\"a\": [1, 2}]"),
            Err(LlmError::BadOutput(_))
        ));
    }

    #[test]
    fn an_empty_answer_says_it_was_empty() {
        assert_eq!(
            extract_json("   "),
            Err(LlmError::BadOutput("empty answer".to_string()))
        );
    }

    #[test]
    fn snippet_flattens_newlines_and_cuts_long_text() {
        assert_eq!(snippet("a\nb", 10), "a b");
        assert_eq!(snippet("abcdef", 3), "abc...");
    }
}
