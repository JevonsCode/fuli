//! Keeping `fuli_start`'s answer small: every task pays for it once. Nothing is cut while
//! the whole fits. When it does not, the board row being picked up is clipped first (its
//! long texts and lists, saying how much was left out), then any other long text (never an
//! id, a habit key or a bot name: a bot passes those back as written), then lists lose
//! their last rows; the person's hard rules go last, and only down to their names.

use serde_json::{Map, Value, json};

use super::rows;

/// The whole answer stays under this many bytes (see [`fit`] for the one exception).
pub const MAX_START_BYTES: usize = 6000;
/// Steps or decisions of a board row kept when the answer has to be clipped.
const MAX_RESUME_ITEMS: usize = 5;
/// The lists of the row being picked up, which keep their first few items when clipped.
const RESUME_LISTS: [&str; 3] = [
    "/resume/next_steps",
    "/resume/last_checkpoint/next_steps",
    "/resume/last_checkpoint/decisions",
];
/// Lists (as JSON pointers) that lose their last rows, in this order. Hard rules are not
/// among them.
const TRIM_ORDER: [&str; 11] = [
    "/related",
    "/recent",
    "/your_notes",
    "/owned_by_others",
    "/work",
    "/resume/last_checkpoint/decisions",
    "/resume/last_checkpoint/next_steps",
    "/resume/next_steps",
    "/habits",
    "/bots_here",
    "/habits_in_conflict",
];
/// Fields whose text is never clipped: FULI's own notes, the folder the bot named, the
/// hard rules, which are already clipped and later given by name only, and what a bot
/// passes back as written (ids, habit keys, bot names). A list of those loses whole
/// entries instead, counted where it says how many were left out.
const KEEP_WHOLE: [&str; 16] = [
    "cut",
    "project_hint",
    "owned_note",
    "related_note",
    "more_habits",
    "more_in_conflict",
    "more_bots",
    "folder",
    "rules",
    "id",
    "key",
    "name",
    "bot",
    "episode",
    "habits_in_conflict",
    "bots_here",
];
/// Lists that count the entries they leave out, in a field of their own: the list, that
/// field, and where all of them can be read.
const COUNTED: [(&str, &str, &str); 3] = [
    ("habits", "more_habits", "fuli_manage habit.list"),
    (
        "habits_in_conflict",
        "more_in_conflict",
        "fuli_manage habit.list",
    ),
    ("bots_here", "more_bots", "fuli_manage bot.list"),
];
const CUT_NOTE: &str = "Cut to size: fuli_manage habit.list shows every habit and rule in full (a rule given by name only too), bot.list every bot, fuli_board list with `full` the rest of the work and its steps.";

/// Keeps the answer under [`MAX_START_BYTES`], counting the notes that say it was cut.
/// The row being picked up is clipped first; then every other long text is clipped; then
/// the last rows of the lists go; then hard rules, from the last, are given by name only
/// (`rule_names`, in the order of `rules`). A hard rule is never left out, even when its
/// name alone would not fit.
pub fn fit(data: &mut Value, rule_names: &[String]) {
    if over(data) {
        let mut resume = ResumeCut::clip(data);
        if over(data) {
            data["cut"] = json!(CUT_NOTE);
            clip_texts(data);
            for field in TRIM_ORDER {
                while over(data) && pop(data, field) {
                    if field.starts_with("/resume/") {
                        resume.left_out += 1;
                        resume.note(data);
                    } else if let Some(fields) = data.as_object_mut() {
                        count_left_out(fields, &field[1..], 1);
                    }
                }
            }
            names_for_rules(data, rule_names);
        }
    }
}

/// Adds `n` to the count of entries left out of the list `list` (a field of the answer),
/// for the lists in [`COUNTED`]; others are covered by the answer's own cut note.
pub fn count_left_out(fields: &mut Map<String, Value>, list: &str, n: usize) {
    let Some((_, field, read)) = COUNTED.iter().find(|(name, _, _)| *name == list) else {
        return;
    };
    if n == 0 {
        return;
    }
    let before = fields
        .get(*field)
        .and_then(Value::as_str)
        .and_then(|text| text.split(' ').next()?.parse::<usize>().ok())
        .unwrap_or(0);
    fields.insert(
        field.to_string(),
        json!(format!("{} more: {read}", before + n)),
    );
}

fn over(data: &Value) -> bool {
    data.to_string().len() > MAX_START_BYTES
}

/// Drops the last row of the list at `field`; false when there is none.
fn pop(data: &mut Value, field: &str) -> bool {
    data.pointer_mut(field)
        .and_then(Value::as_array_mut)
        .and_then(Vec::pop)
        .is_some()
}

/// What was cut from the row being picked up, told in the row itself.
struct ResumeCut {
    clipped: bool,
    left_out: usize,
}

impl ResumeCut {
    /// Clips the row's long texts and keeps the first few items of its lists.
    fn clip(data: &mut Value) -> Self {
        let mut cut = ResumeCut {
            clipped: false,
            left_out: 0,
        };
        for field in RESUME_LISTS {
            if let Some(list) = data.pointer_mut(field).and_then(Value::as_array_mut) {
                cut.left_out += list.len().saturating_sub(MAX_RESUME_ITEMS);
                list.truncate(MAX_RESUME_ITEMS);
            }
        }
        if let Some(row) = data.get_mut("resume").filter(|r| r.is_object()) {
            cut.clipped = clip_texts(row);
        }
        cut.note(data);
        cut
    }

    fn note(&self, data: &mut Value) {
        if !self.clipped && self.left_out == 0 {
            return;
        }
        let Some(row) = data.get_mut("resume").and_then(Value::as_object_mut) else {
            return;
        };
        let left_out = match self.left_out {
            0 => String::new(),
            1 => " 1 step or decision is left out;".to_string(),
            n => format!(" {n} steps or decisions are left out;"),
        };
        row.insert(
            "cut".into(),
            json!(format!(
                "Clipped to size:{left_out} fuli_board list with `work_item_id` set to this id and `full` shows the row whole."
            )),
        );
    }
}

/// Clips every text in `value` longer than a list preview, except under [`KEEP_WHOLE`]
/// fields. Says whether anything was clipped.
fn clip_texts(value: &mut Value) -> bool {
    match value {
        Value::String(text) if text.chars().count() > rows::PREVIEW_CHARS => {
            *text = rows::preview(text);
            true
        }
        // Every item is visited: one clipped text must not stop the rest being clipped.
        Value::Array(items) => items.iter_mut().map(clip_texts).filter(|cut| *cut).count() > 0,
        Value::Object(fields) => {
            fields
                .iter_mut()
                .filter(|(key, _)| !KEEP_WHOLE.contains(&key.as_str()))
                .map(|(_, v)| clip_texts(v))
                .filter(|cut| *cut)
                .count()
                > 0
        }
        _ => false,
    }
}

/// Gives hard rules by name, from the last, until the answer fits or all are names.
fn names_for_rules(data: &mut Value, rule_names: &[String]) {
    let rules = data
        .get("rules")
        .and_then(Value::as_array)
        .map_or(0, Vec::len)
        .min(rule_names.len());
    for at in (0..rules).rev() {
        if !over(data) {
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
            "you": {"name": "Mira", "duty": "sells tea"},
            // Kept whole, so the lists and rules have to give way around it.
            "folder": "x".repeat(filler),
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

    fn resume(steps: usize, state: &str) -> Value {
        json!({
            "id": "w1",
            "title": "Checkout page",
            "state": state,
            "next_steps": (0..steps).map(|n| format!("step {n}")).collect::<Vec<_>>(),
            "needs_decision": "",
            "last_checkpoint": {
                "state": state,
                "next_steps": (0..steps).map(|n| format!("then {n}")).collect::<Vec<_>>(),
                "decisions": (0..steps).map(|n| json!({"decision": format!("d{n}"), "reason": "r"})).collect::<Vec<_>>(),
            },
        })
    }

    #[test]
    fn a_handoff_that_fits_is_given_whole() {
        let state = "交接说明。".repeat(50);
        let mut data = answer(0, 3);
        data["resume"] = resume(9, &state);
        let before = data.clone();
        assert!(data.to_string().len() <= MAX_START_BYTES);
        fit(&mut data, &names(3));
        assert_eq!(data, before, "nothing is clipped while the whole fits");
    }

    #[test]
    fn a_handoff_too_large_is_clipped_first_and_says_how_much_was_left_out() {
        let state = "交接说明。".repeat(400);
        let mut data = answer(0, 3);
        data["resume"] = resume(9, &state);
        let rules = data["rules"].clone();
        let habits = data["habits"].clone();
        fit(&mut data, &names(3));
        assert!(data.to_string().len() <= MAX_START_BYTES);
        let row = &data["resume"];
        assert!(row["state"].as_str().unwrap().chars().count() <= rows::PREVIEW_CHARS);
        assert_eq!(
            row["next_steps"].as_array().unwrap().len(),
            MAX_RESUME_ITEMS
        );
        assert_eq!(row["next_steps"][0], "step 0", "the first steps stay");
        let last = &row["last_checkpoint"];
        assert_eq!(
            last["decisions"].as_array().unwrap().len(),
            MAX_RESUME_ITEMS
        );
        let note = row["cut"].as_str().unwrap();
        assert!(note.contains("12 steps or decisions") && note.contains("fuli_board"));
        // Clipping the handoff was enough: rules, habits and the general note are untouched.
        assert_eq!(data["rules"], rules);
        assert_eq!(data["habits"], habits);
        assert!(data.get("cut").is_none());
    }

    #[test]
    fn a_huge_title_and_many_habits_in_conflict_still_fit() {
        let mut data = answer(0, 3);
        data["resume"] = resume(2, "short");
        data["resume"]["title"] = json!("标题".repeat(5000));
        // Built as fuli_start builds them: a few long keys and names, the rest counted.
        let keys: Vec<String> = (0..8)
            .map(|n| format!("reply.{n}.{}", "k".repeat(300)))
            .collect();
        let bots: Vec<String> = (0..8).map(|n| format!("{n}{}", "b".repeat(400))).collect();
        data["habits_in_conflict"] = json!(keys);
        data["more_in_conflict"] = json!("392 more: fuli_manage habit.list");
        data["bots_here"] = json!(bots);
        data["more_bots"] = json!("42 more: fuli_manage bot.list");
        fit(&mut data, &names(3));
        assert!(data.to_string().len() <= MAX_START_BYTES);
        assert!(data["resume"]["title"].as_str().unwrap().chars().count() <= rows::PREVIEW_CHARS);
        assert!(
            data["resume"]["cut"]
                .as_str()
                .unwrap()
                .contains("fuli_board")
        );
        let conflicts = data["habits_in_conflict"].as_array().unwrap();
        assert!(
            !conflicts.is_empty(),
            "conflicts are the last list to give way"
        );
        // A key a bot passes back is never clipped: whole entries go, and are counted.
        assert_eq!(
            conflicts[..],
            json!(keys).as_array().unwrap()[..conflicts.len()]
        );
        assert_eq!(
            data["more_in_conflict"],
            format!("{} more: fuli_manage habit.list", 400 - conflicts.len())
        );
        let bots_left = data["bots_here"].as_array().unwrap();
        assert!(bots_left.len() < 8, "some bots gave way");
        assert_eq!(
            bots_left[..],
            json!(bots).as_array().unwrap()[..bots_left.len()]
        );
        assert_eq!(
            data["more_bots"],
            format!("{} more: fuli_manage bot.list", 50 - bots_left.len())
        );
        assert!(data["rules"][0].as_str().unwrap().starts_with("0 never"));
        assert!(data["cut"].as_str().unwrap().contains("bot.list"));
    }

    #[test]
    fn ids_keys_and_names_are_never_clipped_and_dropped_habits_are_counted() {
        let long_key = format!("reply.{}", "k".repeat(300));
        let build = |filler: usize| {
            let mut data = answer(filler, 3);
            data["habits"][0]["key"] = json!(long_key);
            data["habits"][0]["id"] = json!("i".repeat(200));
            data["you"]["name"] = json!("M".repeat(200));
            data["work"] =
                json!([{"id": "w".repeat(200), "title": "t".repeat(400), "bot": "B".repeat(200)}]);
            data
        };
        // Just over: long texts are clipped, identifiers are not.
        let mut data = build(1500);
        assert!(data.to_string().len() > MAX_START_BYTES);
        fit(&mut data, &names(3));
        assert!(data.to_string().len() <= MAX_START_BYTES);
        assert_eq!(data["you"]["name"], "M".repeat(200));
        assert_eq!(data["work"][0]["id"], "w".repeat(200));
        assert_eq!(data["work"][0]["bot"], "B".repeat(200));
        assert!(data["work"][0]["title"].as_str().unwrap().chars().count() <= rows::PREVIEW_CHARS);
        assert_eq!(data["habits"][0]["key"], long_key.as_str());

        // Far over: whole habits go, the first one stays whole, and the count is true.
        let mut data = build(4000);
        fit(&mut data, &names(3));
        assert!(data.to_string().len() <= MAX_START_BYTES);
        let habits = data["habits"].as_array().unwrap();
        assert!(!habits.is_empty() && habits.len() < 12, "{}", habits.len());
        assert_eq!(habits[0]["key"], long_key.as_str());
        assert_eq!(habits[0]["id"], "i".repeat(200));
        assert_eq!(
            data["more_habits"],
            format!("{} more: fuli_manage habit.list", 12 - habits.len()),
            "the habits dropped to fit are counted"
        );
    }

    #[test]
    fn a_count_of_left_out_entries_adds_up_and_ignores_uncounted_lists() {
        let mut fields = Map::new();
        count_left_out(&mut fields, "bots_here", 0);
        assert!(fields.is_empty(), "nothing left out says nothing");
        count_left_out(&mut fields, "bots_here", 3);
        count_left_out(&mut fields, "bots_here", 1);
        assert_eq!(fields["more_bots"], "4 more: fuli_manage bot.list");
        count_left_out(&mut fields, "related", 2);
        assert_eq!(fields.len(), 1);
    }
}
