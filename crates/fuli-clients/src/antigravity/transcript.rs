//! The last reply in an Antigravity transcript (`transcript_full.jsonl`): one JSON object a
//! line, each a step with a `type` and `content`. The model's words to the person are the
//! `PLANNER_RESPONSE` steps; a turn's reply is the last one that has any text. Only the end
//! of the file is read, so a long conversation costs the same as a short one.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use serde_json::Value;

/// How much of the file's end is read.
const TAIL_BYTES: u64 = 512 * 1024;
const REPLY_STEP: &str = "PLANNER_RESPONSE";
const PERSON_STEP: &str = "USER_INPUT";

pub fn last_reply(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let from = len.saturating_sub(TAIL_BYTES);
    file.seek(SeekFrom::Start(from)).ok()?;
    let mut bytes = Vec::new();
    file.take(TAIL_BYTES).read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    // A tail that starts mid-file starts mid-line; that first piece is not a whole step.
    let whole_lines = if from > 0 {
        text.split_once('\n').map_or("", |(_, rest)| rest)
    } else {
        text.as_ref()
    };
    last_reply_in(whole_lines)
}

/// The last reply after the person's last message; `None` when the model has not answered it.
pub(crate) fn last_reply_in(lines: &str) -> Option<String> {
    for line in lines.lines().rev() {
        let Ok(step) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        match step.get("type").and_then(Value::as_str) {
            Some(PERSON_STEP) => return None,
            Some(REPLY_STEP) => {
                let said = step.get("content").and_then(Value::as_str).map(str::trim);
                if let Some(said) = said.filter(|s| !s.is_empty()) {
                    return Some(said.to_string());
                }
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::testutil::TempDir;

    const TURN: &str = r#"{"step_index":0,"type":"USER_INPUT","content":"<USER_REQUEST>read it</USER_REQUEST>"}
{"step_index":1,"type":"SYSTEM_MESSAGE","content":"note"}
{"step_index":2,"type":"PLANNER_RESPONSE","content":"I will read it first.","tool_calls":[{"name":"read_file"}]}
{"step_index":3,"type":"GENERIC","content":"1: plum"}
{"step_index":4,"type":"PLANNER_RESPONSE","content":"The word is plum."}
"#;

    #[test]
    fn the_reply_is_the_models_last_words_of_the_turn() {
        assert_eq!(last_reply_in(TURN).as_deref(), Some("The word is plum."));
        // A closing step with no words does not hide the words before it.
        let with_empty = format!("{TURN}{}\n", r#"{"type":"PLANNER_RESPONSE","content":""}"#);
        assert_eq!(
            last_reply_in(&with_empty).as_deref(),
            Some("The word is plum.")
        );
    }

    #[test]
    fn a_message_the_model_has_not_answered_has_no_reply() {
        let asked_again = format!(
            "{TURN}{}\n",
            r#"{"type":"USER_INPUT","content":"and now?"}"#
        );
        assert_eq!(last_reply_in(&asked_again), None);
        assert_eq!(last_reply_in("not json\n\n"), None);
    }

    #[test]
    fn the_file_is_read_from_its_end_and_a_missing_file_is_no_reply() {
        let dir = TempDir::new("agy-transcript");
        let path = dir.path().join("transcript_full.jsonl");
        assert_eq!(last_reply(&path), None);
        // Longer than the tail that is read: the cut falls inside a line.
        let filler = format!(
            "{}\n",
            r#"{"type":"GENERIC","content":"0123456789012345678901234567890123456789"}"#
        );
        let mut body = filler.repeat((TAIL_BYTES as usize / filler.len()) + 50);
        body.push_str(TURN);
        fs::write(&path, body).unwrap();
        assert_eq!(last_reply(&path).as_deref(), Some("The word is plum."));
    }
}
