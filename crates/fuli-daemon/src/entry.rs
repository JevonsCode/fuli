//! The few lines FULI adds to a prompt: who the bot is here, the rules that must never be
//! broken, what is in progress, and a reminder that the rest can be looked up.
//! Every prompt pays for these lines, so they are short and are not repeated while
//! nothing changed.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use fuli_domain::{BoardQuery, WorkStatus};
use fuli_store::{Store, StoreResult};

use crate::app::App;
use crate::calls::clip_chars;
use crate::context::Ctx;

/// The whole block is cut to this.
pub const MAX_ENTRY_BYTES: usize = 1500;
const MAX_HARD_RULES: usize = 8;
const MAX_RULE_CHARS: usize = 200;
const MAX_WHEN_CHARS: usize = 60;
const MAX_WORK_ROWS: usize = 3;
/// The block is said again after this many turns even when nothing changed, because a
/// long conversation gets compacted and the first copy can be lost.
const REPEAT_AFTER_TURNS: u32 = 8;

/// What was last added to a session's prompt.
#[derive(Debug, Clone, Copy, Default)]
pub struct EntryMemo {
    fingerprint: u64,
    turns_since: u32,
}

/// The lines to add to this prompt, or `None` when the session already has them.
pub fn for_prompt(app: &App, store: &Store, ctx: &Ctx) -> StoreResult<Option<String>> {
    let Some(text) = compose(store, ctx)? else {
        return Ok(None);
    };
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    let fingerprint = hasher.finish();

    let key = memo_key(ctx);
    let mut memos = app.entry_memos();
    let memo = memos.entry(key).or_default();
    if memo.fingerprint == fingerprint && memo.turns_since < REPEAT_AFTER_TURNS {
        memo.turns_since += 1;
        return Ok(None);
    }
    *memo = EntryMemo {
        fingerprint,
        turns_since: 1,
    };
    Ok(Some(text))
}

/// Forgets that this session has the lines, so the next prompt gets them again.
pub fn forget(app: &App, ctx: &Ctx) {
    app.entry_memos().remove(&memo_key(ctx));
}

fn memo_key(ctx: &Ctx) -> String {
    format!("{}\n{}", ctx.client, ctx.session_id())
}

/// The last line of every block.
const CLOSING: &str = "Call fuli_start when a task begins; look things up with fuli_recall before asking or guessing.";

/// Lines that together stay within [`MAX_ENTRY_BYTES`] once joined, with room always kept
/// for the closing line. A line is added whole or not at all.
struct Block {
    lines: Vec<String>,
    used: usize,
}

impl Block {
    fn new() -> Self {
        Self {
            lines: Vec::new(),
            used: 0,
        }
    }

    /// What a line costs once joined: itself and the line break before the next one.
    fn cost(line: &str) -> usize {
        line.len() + 1
    }

    /// Whether `line` fits while still leaving `keep` bytes and the closing line.
    fn fits(&self, line: &str, keep: usize) -> bool {
        self.used + Self::cost(line) + keep + Self::cost(CLOSING) <= MAX_ENTRY_BYTES + 1
    }

    /// Adds `line` when it fits with `keep` bytes left over; says whether it did.
    fn push(&mut self, line: String, keep: usize) -> bool {
        if !self.fits(&line, keep) {
            return false;
        }
        self.used += Self::cost(&line);
        self.lines.push(line);
        true
    }

    fn finish(mut self) -> String {
        self.lines.push(CLOSING.to_string());
        self.lines.join("\n")
    }
}

fn rule_line(rule: &fuli_domain::Habit) -> String {
    let mut line = format!("- {}", clip_chars(&rule.content, MAX_RULE_CHARS));
    // When it applies, so the model can judge whether it does now.
    let occasion = rule.applicability.occasion.trim();
    if !occasion.is_empty() {
        line.push_str(&format!(
            " (when: {})",
            clip_chars(occasion, MAX_WHEN_CHARS)
        ));
    }
    line
}

fn more_rules_line(left: usize) -> String {
    format!("- (+{left} more rules: fuli_start lists them)")
}

/// Adds the person's hard rules, each whole with its "when", while they fit; the ones left
/// out are counted in a last line that always has room.
fn push_rules(block: &mut Block, rules: &[fuli_domain::Habit]) {
    if rules.is_empty() {
        return;
    }
    let more_room = Block::cost(&more_rules_line(rules.len()));
    if !block.push(
        "Rules the person set (never break them):".to_string(),
        more_room,
    ) {
        block.push(more_rules_line(rules.len()), 0);
        return;
    }
    let mut shown = 0;
    for rule in rules.iter().take(MAX_HARD_RULES) {
        let last = shown + 1 == rules.len();
        if !block.push(rule_line(rule), if last { 0 } else { more_room }) {
            break;
        }
        shown += 1;
    }
    if shown < rules.len() {
        // Room for it was kept by every rule added before.
        block.push(more_rules_line(rules.len() - shown), 0);
    }
}

/// Builds the block from what is stored. `None` when FULI knows nothing about this place:
/// then there is nothing worth a single token. Every line is added whole while it fits
/// under [`MAX_ENTRY_BYTES`], in this order: who and where, the hard rules, the open work,
/// unread messages; the closing line always comes last.
fn compose(store: &Store, ctx: &Ctx) -> StoreResult<Option<String>> {
    let mut block = Block::new();
    if let Some(bot) = &ctx.bot {
        let mut line = format!("[FULI] You are {}", clip_chars(&bot.name, 60));
        if !bot.duty.trim().is_empty() {
            line.push_str(&format!(" — {}", clip_chars(&bot.duty, 160)));
        }
        line.push('.');
        if !bot.reply_lang.trim().is_empty() {
            line.push_str(&format!(
                " Reply in {}.",
                clip_chars(bot.reply_lang.trim(), 20)
            ));
        }
        block.push(line, 0);
    } else if !ctx.bot_candidates.is_empty() {
        let names: Vec<&str> = ctx.bot_candidates.iter().map(|b| b.name.as_str()).collect();
        block.push(
            format!(
                "[FULI] Several bots work here ({}). If the person names one, pass it to fuli_start.",
                clip_chars(&names.join(", "), 200)
            ),
            0,
        );
    }
    if let Some(project) = &ctx.project {
        let mut line = format!("Project: {}", clip_chars(&project.name, 80));
        if !project.description.trim().is_empty() {
            line.push_str(&format!(" — {}", clip_chars(&project.description, 160)));
        }
        block.push(line, 0);
    }

    let habits = store.resolved_habits_for(ctx.project_id(), ctx.bot_id(), None)?;
    push_rules(&mut block, &habits.hard_rules);

    if let Some(project_id) = ctx.project_id() {
        let rows = store.board(&BoardQuery {
            project_id: Some(project_id.to_string()),
            bot_id: None,
            include_done: false,
            limit: Some(MAX_WORK_ROWS),
        })?;
        let rows: Vec<String> = rows
            .iter()
            .map(|row| {
                let mut line = format!("- {}", clip_chars(&row.title, 80));
                if row.status == WorkStatus::WaitingYou {
                    line.push_str(" (waits for the person)");
                }
                line
            })
            .collect();
        if let Some(first) = rows.first()
            && block.push("In progress:".to_string(), Block::cost(first))
        {
            for row in rows {
                if !block.push(row, 0) {
                    break;
                }
            }
        }
    }

    if let Some(bot_id) = ctx.bot_id() {
        let unread = store.unread_count(bot_id)?;
        if unread > 0 {
            block.push(
                format!(
                    "{unread} unread message(s) from other bots: read them with fuli_message inbox."
                ),
                0,
            );
        }
    }

    if block.lines.is_empty() {
        return Ok(None);
    }
    Ok(Some(block.finish()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::resolve;
    use fuli_domain::{BotRole, DirKind, HabitClass, HabitScope};
    use fuli_store::HabitInput;

    fn app() -> App {
        App::in_memory(&std::env::temp_dir().join("fuli-daemon-test-entry")).unwrap()
    }

    #[test]
    fn nothing_is_added_where_fuli_knows_nothing() {
        let app = app();
        let store = app.store();
        let ctx = resolve(&app, &store, "codex", Some("s1"), "/nowhere").unwrap();
        assert_eq!(for_prompt(&app, &store, &ctx).unwrap(), None);
    }

    #[test]
    fn the_block_names_the_bot_the_rules_and_open_work_then_stays_quiet() {
        let app = app();
        let store = app.store();
        let project = store.create_project("Shop", "sells tea").unwrap();
        store
            .add_project_dir(&project.id, DirKind::DirPath, "/work/shop", "")
            .unwrap();
        let bot = store
            .create_bot("Mira", "builds the shop", "zh-CN", None)
            .unwrap();
        store
            .join_project(&bot.id, &project.id, BotRole::Lead)
            .unwrap();
        store
            .save_habit(&HabitInput {
                scope: HabitScope::Project,
                scope_id: project.id.clone(),
                class: HabitClass::HardRule,
                key: "git.push".into(),
                content: "Never push without asking.".into(),
                ..Default::default()
            })
            .unwrap();
        store
            .create_work_item(&project.id, Some(&bot.id), "Checkout page", "half done")
            .unwrap();

        let ctx = resolve(&app, &store, "codex", Some("s1"), "/work/shop").unwrap();
        let text = for_prompt(&app, &store, &ctx).unwrap().unwrap();
        assert!(text.contains("You are Mira — builds the shop. Reply in zh-CN."));
        assert!(text.contains("Project: Shop — sells tea"));
        assert!(text.contains("- Never push without asking."));
        assert!(text.contains("- Checkout page"));
        assert!(text.len() <= MAX_ENTRY_BYTES);

        // Same session, nothing changed: no second copy.
        assert_eq!(for_prompt(&app, &store, &ctx).unwrap(), None);

        // A new rule changes the block, so it is said again.
        store
            .save_habit(&HabitInput {
                scope: HabitScope::Global,
                class: HabitClass::HardRule,
                key: "secrets".into(),
                content: "Never print a key.".into(),
                ..Default::default()
            })
            .unwrap();
        let again = for_prompt(&app, &store, &ctx).unwrap().unwrap();
        assert!(again.contains("- Never print a key."));

        // Another session gets its own first copy.
        let other = resolve(&app, &store, "codex", Some("s2"), "/work/shop").unwrap();
        assert!(for_prompt(&app, &store, &other).unwrap().is_some());
    }

    #[test]
    fn a_rule_with_an_occasion_says_when_it_applies() {
        let app = app();
        let store = app.store();
        let bot = store.create_bot("Mira", "", "", None).unwrap();
        store
            .touch_session("codex", "s1", "", "", None, None)
            .unwrap();
        store.set_session_bot("codex", "s1", Some(&bot.id)).unwrap();
        store
            .save_habit(&HabitInput {
                class: HabitClass::HardRule,
                key: "copy.tone".into(),
                content: "Plain words only.".into(),
                applicability: fuli_domain::Applicability {
                    occasion: format!("writing text people read {}", "x".repeat(100)),
                    ..Default::default()
                },
                ..Default::default()
            })
            .unwrap();
        let ctx = resolve(&app, &store, "codex", Some("s1"), "").unwrap();
        let text = for_prompt(&app, &store, &ctx).unwrap().unwrap();
        let line = text
            .lines()
            .find(|l| l.starts_with("- Plain words only."))
            .unwrap();
        assert!(line.contains(" (when: writing text people read"), "{line}");
        assert!(line.ends_with("…)"), "the occasion is clipped: {line}");
    }

    #[test]
    fn the_block_is_repeated_after_enough_quiet_turns() {
        let app = app();
        let store = app.store();
        let bot = store.create_bot("Mira", "", "", None).unwrap();
        store
            .touch_session("codex", "s1", "", "", None, None)
            .unwrap();
        store.set_session_bot("codex", "s1", Some(&bot.id)).unwrap();
        let ctx = resolve(&app, &store, "codex", Some("s1"), "").unwrap();
        assert!(for_prompt(&app, &store, &ctx).unwrap().is_some());
        for _ in 1..REPEAT_AFTER_TURNS {
            assert_eq!(for_prompt(&app, &store, &ctx).unwrap(), None);
        }
        assert!(for_prompt(&app, &store, &ctx).unwrap().is_some());
        // The client shortened the conversation: the lines went with what it dropped.
        assert_eq!(for_prompt(&app, &store, &ctx).unwrap(), None);
        forget(&app, &ctx);
        assert!(for_prompt(&app, &store, &ctx).unwrap().is_some());
    }

    #[test]
    fn long_rules_come_whole_with_their_when_and_the_rest_are_counted() {
        let app = app();
        let store = app.store();
        let project = store.create_project("Shop", "sells tea").unwrap();
        store
            .add_project_dir(&project.id, DirKind::DirPath, "/work/shop", "")
            .unwrap();
        let bot = store
            .create_bot("Mira", "builds the shop", "", None)
            .unwrap();
        store
            .join_project(&bot.id, &project.id, BotRole::Lead)
            .unwrap();
        for n in 0..6 {
            store
                .save_habit(&HabitInput {
                    scope: HabitScope::Project,
                    scope_id: project.id.clone(),
                    class: HabitClass::HardRule,
                    key: format!("rule.{n}"),
                    content: format!("规则{n}：{}除非先问过本人", "不要直接改线上数据".repeat(25)),
                    applicability: fuli_domain::Applicability {
                        occasion: "改动数据库或者发版的时候".repeat(6),
                        ..Default::default()
                    },
                    ..Default::default()
                })
                .unwrap();
        }
        store
            .create_work_item(&project.id, Some(&bot.id), "Checkout page", "half done")
            .unwrap();

        let ctx = resolve(&app, &store, "codex", Some("s1"), "/work/shop").unwrap();
        let text = for_prompt(&app, &store, &ctx).unwrap().unwrap();
        assert!(text.len() <= MAX_ENTRY_BYTES, "{}", text.len());
        let rules: Vec<&str> = text.lines().filter(|l| l.starts_with("- 规则")).collect();
        assert!(!rules.is_empty() && rules.len() < 6, "{text}");
        for rule in &rules {
            // Each rule is whole: its own words and when it applies.
            assert!(rule.contains(" (when: 改动数据库"), "{rule}");
            assert!(rule.ends_with("…)"), "{rule}");
        }
        assert!(
            text.contains(&format!(
                "- (+{} more rules: fuli_start lists them)",
                6 - rules.len()
            )),
            "{text}"
        );
        assert_eq!(text.lines().last(), Some(CLOSING));
    }
}
