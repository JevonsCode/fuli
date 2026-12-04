//! Cutting text to a limit. Long text that matters (a message body, an answer) ends with a
//! visible marker so the reader knows something was left out; short fields just end in `…`.

/// `text` cut to at most `max_chars` characters, followed by a marker saying how much was cut.
pub(crate) fn cut_with_marker(text: &str, max_chars: usize, what: &str) -> String {
    let total = text.chars().count();
    if total <= max_chars {
        return text.to_string();
    }
    let kept: String = text.chars().take(max_chars).collect();
    format!(
        "{}\n[… {what} cut: {} more characters]",
        kept.trim_end(),
        total - max_chars
    )
}

/// `text` on one line (runs of whitespace become one space), at most `max_bytes` bytes of
/// UTF-8, cut on a character boundary and ending in `…` when cut. Byte limits keep the framing
/// small in any script: one CJK character is three bytes.
pub(crate) fn one_line_bytes(text: &str, max_bytes: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.len() <= max_bytes {
        return line;
    }
    let budget = max_bytes.saturating_sub('…'.len_utf8());
    let mut end = 0;
    for (i, c) in line.char_indices() {
        if i + c.len_utf8() > budget {
            break;
        }
        end = i + c.len_utf8();
    }
    format!("{}…", line[..end].trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_text_is_cut_with_a_marker_naming_what_was_left_out() {
        assert_eq!(cut_with_marker("short", 10, "message"), "short");
        let cut = cut_with_marker(&"a".repeat(15), 10, "message");
        assert_eq!(
            cut,
            format!("{}\n[… message cut: 5 more characters]", "a".repeat(10))
        );
    }

    #[test]
    fn fields_fold_to_one_line_and_stay_within_their_bytes() {
        assert_eq!(one_line_bytes(" a \n b\tc ", 20), "a b c");
        let cjk = "项目".repeat(50);
        let cut = one_line_bytes(&cjk, 20);
        assert!(cut.len() <= 20, "{cut}");
        assert!(cut.ends_with('…'));
        assert!(cut.starts_with("项目"));
    }
}
