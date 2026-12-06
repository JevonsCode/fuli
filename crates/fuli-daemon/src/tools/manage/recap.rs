//! Looking back over a stretch of time, for a summary: every session the person worked
//! in and what they asked there, the board rows that moved, and what was learned. These
//! are the facts; whoever asked writes the summary in their own words.

use chrono::{DateTime, Duration, FixedOffset, Local, NaiveDate, SecondsFormat, Utc};
use serde_json::{Value, json};

use fuli_domain::{BoardQuery, HabitScope, HabitStatus, KnowledgeStatus, redact_secrets};
use fuli_store::{KnowledgeFilter, ProjectFilter, SessionRecap};

use super::super::{Env, Outcome, ToolError, ToolResult, args, rows};
use super::{Action, Tier, readable_project};
use crate::calls::clip_chars;

/// Which projects a look over the stretch covers.
enum Over {
    /// The person, with no project named.
    All,
    One(String),
    /// A bot that works in no project: only work outside every project.
    NoProject,
}

pub const ACTIONS: &[Action] = &[Action {
    name: "summary.facts",
    tier: Tier::Read,
    about: "What was done in a stretch of time, across every client: sessions and what was asked, board rows that moved, what was learned. Write the summary from it.",
    args: "since (today, yesterday, week, month, a day like 2026-12-05, or a time; default today), until (a day or a time; default now), project (default all; a bot: its own), limit (sessions shown per project, default 8)",
    run: facts,
}];

const PROMPT_CHARS: usize = 100;
const MAX_SESSIONS_READ: usize = 500;

fn stamp(at: DateTime<FixedOffset>) -> String {
    at.with_timezone(&Utc)
        .to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// Midnight that starts `day`, on the clock `now` is read from.
fn start_of(day: NaiveDate, now: DateTime<FixedOffset>) -> DateTime<FixedOffset> {
    day.and_hms_opt(0, 0, 0)
        .and_then(|midnight| midnight.and_local_timezone(*now.offset()).single())
        .unwrap_or(now)
}

/// One end of the stretch written out: a day or a full time.
fn written(text: &str, now: DateTime<FixedOffset>) -> Option<(DateTime<FixedOffset>, bool)> {
    if let Ok(day) = NaiveDate::parse_from_str(text, "%Y-%m-%d") {
        return Some((start_of(day, now), true));
    }
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|at| (at, false))
}

/// The stretch `[from, to)` as UTC stamps. Days are the person's own days: `today`
/// starts at their midnight, not at UTC's.
fn stretch(
    since: &str,
    until: Option<&str>,
    now: DateTime<FixedOffset>,
) -> Result<(String, String), ToolError> {
    let today = start_of(now.date_naive(), now);
    let (from, natural_end) = match since.trim().to_ascii_lowercase().as_str() {
        "" | "today" => (today, None),
        "yesterday" => (today - Duration::days(1), Some(today)),
        "week" => (today - Duration::days(6), None),
        "month" => (today - Duration::days(29), None),
        other => match written(other, now) {
            Some((at, _)) => (at, None),
            None => {
                return Err(ToolError::invalid(
                    "`since` is today, yesterday, week, month, a day like 2026-12-05, or a time",
                ));
            }
        },
    };
    let to = match until.map(str::trim).filter(|u| !u.is_empty()) {
        // A day named as the end is included whole.
        Some(text) => match written(text, now) {
            Some((at, true)) => at + Duration::days(1),
            Some((at, false)) => at,
            None => {
                return Err(ToolError::invalid(
                    "`until` is a day like 2026-12-05 or a time",
                ));
            }
        },
        // The turn that is asking started this very second.
        None => natural_end.unwrap_or(now + Duration::seconds(1)),
    };
    if to <= from {
        return Err(ToolError::invalid("`until` is before `since`"));
    }
    Ok((stamp(from), stamp(to)))
}

/// What one project (or no project) has to show for the stretch.
#[derive(Default)]
struct Share {
    name: String,
    turns: usize,
    sessions: Vec<SessionRecap>,
    work: Vec<Value>,
    learned: Vec<String>,
    habits: Vec<String>,
}

/// The client as people call it ("Claude Code"); its id when FULI does not know it.
fn client_name(id: &str) -> String {
    fuli_clients::capability_table()
        .into_iter()
        .find(|(known, _, _)| *known == id)
        .map_or_else(|| id.to_string(), |(_, name, _)| name.to_string())
}

fn said(prompt: &str) -> String {
    clip_chars(&redact_secrets(prompt), PROMPT_CHARS)
}

fn facts(env: &Env<'_>, a: &Value) -> ToolResult {
    let store = env.store;
    let (from, to) = stretch(
        args::text(a, "since"),
        args::given(a, "until"),
        Local::now().fixed_offset(),
    )?;
    let over = match env.source.is_person() {
        true => match args::given(a, "project") {
            Some(_) => Over::One(args::need_project(env, a, "project")?.id),
            None => Over::All,
        },
        // A bot looks over its own project, or over work outside any project when it
        // works in none. Other projects are the person's to look at.
        false => match readable_project(env, a, "project")? {
            Some(project) => Over::One(project.id),
            None => Over::NoProject,
        },
    };
    let only_id = match &over {
        Over::One(id) => Some(id.as_str()),
        Over::All | Over::NoProject => None,
    };
    let no_project = matches!(over, Over::NoProject);
    let shown = args::number(a, "limit").unwrap_or(8).clamp(1, 30);
    let within = |at: &str| at >= from.as_str() && at < to.as_str();

    // Keyed by project id; the empty key is work outside any project.
    let mut shares: Vec<(String, Share)> = Vec::new();
    let projects = store.list_projects(true)?;
    let share_of = |shares: &mut Vec<(String, Share)>, id: &str| -> usize {
        if let Some(at) = shares.iter().position(|(key, _)| key == id) {
            return at;
        }
        let name = projects
            .iter()
            .find(|p| p.id == id)
            .map(|p| p.name.clone())
            .unwrap_or_default();
        shares.push((
            id.to_string(),
            Share {
                name,
                ..Default::default()
            },
        ));
        shares.len() - 1
    };

    let sessions: Vec<SessionRecap> = store
        .sessions_between(&from, &to, only_id, MAX_SESSIONS_READ)?
        .into_iter()
        .filter(|s| !no_project || s.project_id.is_none())
        .collect();
    let (session_count, turn_count) = (
        sessions.len(),
        sessions.iter().map(|s| s.turns).sum::<usize>(),
    );
    for session in sessions {
        let at = share_of(&mut shares, session.project_id.as_deref().unwrap_or(""));
        shares[at].1.turns += session.turns;
        shares[at].1.sessions.push(session);
    }
    // Every board row belongs to a project, so work outside any project has none.
    let board = match no_project {
        true => Vec::new(),
        false => store.board(&BoardQuery {
            project_id: only_id.map(str::to_string),
            include_done: true,
            limit: Some(500),
            ..Default::default()
        })?,
    };
    for row in board.iter().filter(|w| within(&w.updated_at)) {
        let at = share_of(&mut shares, &row.project_id);
        let mut line = json!({
            "title": row.title,
            "status": row.status.as_str(),
            "state": rows::preview(&row.state),
        });
        if !row.needs_decision.is_empty() {
            line["needs_decision"] = json!(rows::preview(&row.needs_decision));
        }
        shares[at].1.work.push(line);
    }
    let knowledge = store.list_knowledge(&KnowledgeFilter {
        project: match &over {
            Over::All => ProjectFilter::Any,
            Over::One(id) => ProjectFilter::Project(id.clone()),
            Over::NoProject => ProjectFilter::Global,
        },
        status: Some(KnowledgeStatus::Active),
        limit: Some(1000),
    })?;
    for piece in knowledge.iter().filter(|k| within(&k.recorded_at)) {
        let at = share_of(&mut shares, piece.project_id.as_deref().unwrap_or(""));
        shares[at].1.learned.push(piece.title.clone());
    }
    for habit in store
        .list_habits(None, None, Some(HabitStatus::Active))?
        .iter()
        .filter(|h| within(&h.created_at))
    {
        let key = match habit.scope {
            HabitScope::Project => habit.scope_id.as_str(),
            HabitScope::Global | HabitScope::Bot => "",
        };
        if only_id.is_some_and(|id| id != key) {
            continue;
        }
        let someone_elses =
            habit.scope == HabitScope::Bot && Some(habit.scope_id.as_str()) != env.ctx.bot_id();
        if no_project && (!key.is_empty() || someone_elses) {
            continue;
        }
        let at = share_of(&mut shares, key);
        shares[at].1.habits.push(rows::preview(&habit.content));
    }

    // The busiest first; work outside any project last.
    shares.sort_by(|(a_id, a), (b_id, b)| {
        a_id.is_empty()
            .cmp(&b_id.is_empty())
            .then_with(|| b.turns.cmp(&a.turns))
            .then_with(|| a.name.cmp(&b.name))
    });
    let bots = store.list_bots(true)?;
    let listed: Vec<Value> = shares
        .iter()
        .map(|(_, share)| {
            let mut entry = json!({
                "project": share.name,
                "turns": share.turns,
                "session_count": share.sessions.len(),
                "sessions": share.sessions.iter().take(shown).map(|s| {
                    let mut line = json!({
                        "client": client_name(&s.client_id),
                        "turns": s.turns,
                        "from": s.first_at,
                        "to": s.last_at,
                        "asked": said(&s.first_prompt),
                    });
                    if s.last_prompt != s.first_prompt {
                        line["then"] = json!(said(&s.last_prompt));
                    }
                    if let Some(bot) = s.bot_id.as_ref().and_then(|id| bots.iter().find(|b| &b.id == id)) {
                        line["bot"] = json!(bot.name);
                    }
                    line
                }).collect::<Vec<_>>(),
            });
            for (field, list) in [
                ("work", json!(share.work)),
                ("learned", json!(share.learned)),
                ("habits", json!(share.habits)),
            ] {
                if list.as_array().is_some_and(|l| !l.is_empty()) {
                    entry[field] = list;
                }
            }
            entry
        })
        .collect();
    Ok(Outcome::noted(
        json!({
            "from": from,
            "to": to,
            "sessions": session_count,
            "turns": turn_count,
            "projects": listed,
            "more": "one session in full: fuli_recall with kinds [episode] and words from what was asked",
        }),
        format!("{session_count} sessions, {turn_count} turns"),
    ))
}

#[cfg(test)]
mod tests {
    use super::super::super::testing::*;
    use super::*;
    use fuli_ipc::tools::{TOOL_BOARD, TOOL_MANAGE};
    use fuli_store::EpisodeStart;

    fn clock(text: &str) -> DateTime<FixedOffset> {
        DateTime::parse_from_rfc3339(text).unwrap()
    }

    #[test]
    fn days_are_the_persons_own_days() {
        // 01:30 on the 6th in Shanghai is still the 5th in UTC.
        let now = clock("2026-12-06T01:30:00+08:00");
        assert_eq!(
            stretch("", None, now).unwrap(),
            ("2026-12-05T16:00:00Z".into(), "2026-12-05T17:30:01Z".into())
        );
        assert_eq!(
            stretch("yesterday", None, now).unwrap(),
            ("2026-12-04T16:00:00Z".into(), "2026-12-05T16:00:00Z".into())
        );
        assert_eq!(
            stretch("week", None, now).unwrap().0,
            "2026-11-29T16:00:00Z"
        );
        assert_eq!(
            stretch("2026-12-01", Some("2026-12-02"), now).unwrap(),
            ("2026-11-30T16:00:00Z".into(), "2026-12-02T16:00:00Z".into()),
            "a day named as the end is included whole"
        );
        assert_eq!(
            stretch("2026-12-05T00:00:00Z", Some("2026-12-05T06:00:00Z"), now).unwrap(),
            ("2026-12-05T00:00:00Z".into(), "2026-12-05T06:00:00Z".into())
        );
        assert!(stretch("last tuesday", None, now).is_err());
        assert!(stretch("2026-12-05", Some("2026-12-01"), now).is_err());
    }

    #[test]
    fn the_facts_cover_every_client_and_say_what_moved() {
        let app = app("recap");
        let (shop, mira) = shop_with_mira(&app);
        let now = fuli_domain::now_rfc3339();
        {
            let store = app.store();
            for (client, session, project, prompt) in [
                ("codex", "s1", Some(shop.clone()), "Build the checkout page"),
                (
                    "claude-code",
                    "s2",
                    Some(shop.clone()),
                    "Review the checkout page",
                ),
                ("cursor", "s3", None, "What is a monad?"),
            ] {
                store
                    .begin_episode(&EpisodeStart {
                        client_id: client.into(),
                        session_id: session.into(),
                        project_id: project,
                        bot_id: (session == "s1").then(|| mira.clone()),
                        prompt: prompt.into(),
                        started_at: Some(now.clone()),
                        ..Default::default()
                    })
                    .unwrap();
            }
        }
        bot_call(
            &app,
            TOOL_BOARD,
            json!({"action": "open", "title": "Checkout page", "state": "Card form done"}),
        )
        .unwrap();

        // The person looks over every project.
        let facts = window_call(&app, TOOL_MANAGE, json!({"action": "summary.facts"})).unwrap();
        assert_eq!(facts["sessions"], 3);
        let projects = facts["projects"].as_array().unwrap();
        assert_eq!(projects.len(), 2);
        assert_eq!(projects[0]["project"], "Shop");
        assert_eq!(projects[0]["session_count"], 2);
        let clients: Vec<&str> = projects[0]["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["client"].as_str().unwrap())
            .collect();
        assert!(clients.contains(&"Codex") && clients.contains(&"Claude Code"));
        assert_eq!(projects[0]["work"][0]["title"], "Checkout page");
        assert_eq!(
            projects[1]["project"], "",
            "work outside any project comes last"
        );
        assert_eq!(projects[1]["sessions"][0]["asked"], "What is a monad?");
        let with_bot = projects[0]["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["client"] == "Codex")
            .unwrap();
        assert_eq!(with_bot["bot"], "Mira");

        // A bot looks over its own project only, and may not name another.
        let mine = bot_call(&app, TOOL_MANAGE, json!({"action": "summary.facts"})).unwrap();
        assert_eq!(mine["sessions"], 2);
        assert_eq!(mine["projects"].as_array().unwrap().len(), 1);
        app.store().create_project("Blog", "").unwrap();
        let (code, _) = bot_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "summary.facts", "args": {"project": "Blog"}}),
        )
        .unwrap_err();
        assert_eq!(code, "not_allowed");

        let only = bot_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "summary.facts", "args": {"project": "Shop", "limit": 1}}),
        )
        .unwrap();
        assert_eq!(only["projects"].as_array().unwrap().len(), 1);
        assert_eq!(only["projects"][0]["sessions"].as_array().unwrap().len(), 1);
        assert_eq!(
            only["projects"][0]["session_count"], 2,
            "the count stays whole"
        );

        let none = bot_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "summary.facts", "args": {"since": "2020-01-01", "until": "2020-01-02"}}),
        )
        .unwrap();
        assert_eq!(none["sessions"], 0);
        assert!(none["projects"].as_array().unwrap().is_empty());
    }
}
