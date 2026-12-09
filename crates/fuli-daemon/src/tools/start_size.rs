//! Keeping `fuli_start`'s answer small: every task pays for it once. Text with no limit of
//! its own is clipped where it is put in; lists lose their last rows when the whole is
//! still too large; the person's hard rules go last, and only down to their names.

use serde_json::{Value, json};

use fuli_domain::DecisionRecord;

use super::rows;

/// The whole answer stays under this many bytes (see [`fit`] for the one exception).
pub const MAX_START_BYTES: usize = 6000;
/// Steps or decisions of a board row shown when picking it up again.
const MAX_RESUME_ITEMS: usize = 5;
/// Lists (as JSON pointers) that lose their last rows first, in this order. Hard rules
/// are not among them.
const TRIM_ORDER: [&str; 9] = [
    "/related",
    "/recent",
    "/your_notes",
    "/owned_by_others",
    "/work",
    "/resume/last_checkpoint/decisions",
    "/resume/last_checkpoint/next_steps",
    "/resume/next_steps",
    "/habits",
];
const CUT_NOTE: &str = "Cut to size: fuli_manage habit.list shows every habit and rule in full (a rule given by name only too), fuli_board list the rest of the work and its steps.";

/// The first few items of a list, each clipped.
pub fn clip_list(items: &[String]) -> Vec<String> {
    items
        .iter()
        .take(MAX_RESUME_ITEMS)
        .map(|item| rows::preview(item))
        .collect()
}

/// The first few decisions, each clipped.
pub fn clip_decisions(decisions: &[DecisionRecord]) -> Vec<DecisionRecord> {
    decisions
        .iter()
        .take(MAX_RESUME_ITEMS)
        .map(|d| DecisionRecord {
            decision: rows::preview(&d.decision),
            reason: rows::preview(&d.reason),
        })
        .collect()
}

/// Keeps the answer under [`MAX_START_BYTES`], counting the note that says it was cut: the
/// last rows of the lists go first, then hard rules, from the last, are given by name only
/// (`rule_names`, in the order of `rules`). A hard rule is never left out, even when its
/// name alone would not fit.
pub fn fit(data: &mut Value, rule_names: &[String]) {
    let size = |data: &Value| data.to_string().len();
    if size(data) <= MAX_START_BYTES {
        return;
    }
    data["cut"] = json!(CUT_NOTE);
    for field in TRIM_ORDER {
        while size(data) > MAX_START_BYTES {
            let Some(list) = data.pointer_mut(field).and_then(Value::as_array_mut) else {
                break;
            };
            if list.pop().is_none() {
                break;
            }
        }
    }
    let rules = data
        .get("rules")
        .and_then(Value::as_array)
        .map_or(0, Vec::len)
        .min(rule_names.len());
    for at in (0..rules).rev() {
        if size(data) <= MAX_START_BYTES {
            break;
        }
        data["rules"][at] = json!(rule_names[at]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(filler: usize, rules: usize) -> Value {
        json!({
            "you": {"name": "Mira", "duty": "x".repeat(filler)},
            "rules": (0..rules).map(|n| format!("{n} {}", "never ".repeat(26))).collect::<Vec<_>>(),
            "habits": (0..12).map(|n| json!({"key": format!("h.{n}"), "content": "y".repeat(150)})).collect::<Vec<_>>(),
            "related": (0..5).map(|n| json!({"kind": "knowledge", "id": n, "title": "z".repeat(60)})).collect::<Vec<_>>(),
        })
    }

    fn names(rules: usize) -> Vec<String> {
        (0..rules).map(|n| format!("rule.{n:02}")).collect()
    }

    #[test]
    fn the_cap_holds_with_the_cut_note_counted_wherever_the_last_row_falls() {
        for filler in (2000..4200).step_by(7) {
            let mut data = answer(filler, 3);
            let before = data.to_string().len();
            fit(&mut data, &names(3));
            let after = data.to_string().len();
            assert!(after <= MAX_START_BYTES, "{filler}: {after}");
            assert_eq!(data.get("cut").is_some(), before > MAX_START_BYTES);
        }
    }

    #[test]
    fn hard_rules_go_last_and_only_down_to_their_names() {
        let mut data = answer(3000, 30);
        fit(&mut data, &names(30));
        assert!(data.to_string().len() <= MAX_START_BYTES);
        assert!(data["habits"].as_array().unwrap().is_empty());
        let rules = data["rules"].as_array().unwrap();
        assert_eq!(rules.len(), 30, "no hard rule is left out");
        assert!(
            rules[0].as_str().unwrap().starts_with("0 never"),
            "the first stay whole"
        );
        assert_eq!(rules[29], "rule.29");

        // Even when the names alone are too many, every rule stays.
        let mut data = answer(5900, 4);
        fit(&mut data, &names(4));
        assert_eq!(
            data["rules"],
            json!(["rule.00", "rule.01", "rule.02", "rule.03"])
        );
    }

    #[test]
    fn a_long_list_keeps_its_first_items_clipped() {
        let items: Vec<String> = (0..9).map(|n| format!("{n}{}", "步".repeat(400))).collect();
        let clipped = clip_list(&items);
        assert_eq!(clipped.len(), MAX_RESUME_ITEMS);
        assert!(clipped[0].starts_with('0'));
        assert!(
            clipped
                .iter()
                .all(|s| s.chars().count() <= rows::PREVIEW_CHARS + 1)
        );
    }
}
