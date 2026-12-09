//! The board's rows, read from `fuli_board list`, grouped by project and put in the
//! order the person needs them: what waits for them first, then what is moving, then
//! what is paused (and finished work last, when shown).

use fuli_domain::WorkStatus;
use serde_json::Value;

use crate::daemon::{list, text};
use crate::pages::names::Names;

#[derive(Debug, Clone, PartialEq)]
pub struct WorkRow {
    pub id: String,
    pub project_id: String,
    pub bot_id: String,
    pub title: String,
    pub status: WorkStatus,
    pub state: String,
    pub next_steps: Vec<String>,
    pub needs_decision: String,
    pub updated_at: String,
}

pub fn parse_rows(answer: &Value) -> Vec<WorkRow> {
    list(answer, "rows")
        .iter()
        .map(|r| WorkRow {
            id: text(r, "id").to_string(),
            project_id: text(r, "project_id").to_string(),
            bot_id: text(r, "bot_id").to_string(),
            title: text(r, "title").to_string(),
            status: WorkStatus::parse(text(r, "status")).unwrap_or(WorkStatus::Doing),
            state: text(r, "state").to_string(),
            next_steps: list(r, "next_steps")
                .iter()
                .filter_map(|step| step.as_str())
                .map(str::to_string)
                .collect(),
            needs_decision: text(r, "needs_decision").to_string(),
            updated_at: text(r, "updated_at").to_string(),
        })
        .filter(|r| !r.id.is_empty())
        .collect()
}

/// Waiting for the person first, then in progress, paused, done.
fn rank(row: &WorkRow) -> u8 {
    match row.status {
        // A row that names a decision waits for the person whatever its status says.
        _ if !row.needs_decision.is_empty() && row.status != WorkStatus::Done => 0,
        WorkStatus::WaitingYou => 0,
        WorkStatus::Doing => 1,
        WorkStatus::Paused => 2,
        WorkStatus::Done => 3,
    }
}

/// Does this row ask the person for something?
pub fn waits_for_person(row: &WorkRow) -> bool {
    rank(row) == 0
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProjectGroup {
    pub project_id: String,
    pub project_name: String,
    pub rows: Vec<WorkRow>,
}

impl ProjectGroup {
    pub fn waiting(&self) -> usize {
        self.rows.iter().filter(|r| waits_for_person(r)).count()
    }
}

/// Groups `rows` by project (only `only_project` when given). Inside a group: waiting,
/// doing, paused, done, newest first within each. Groups with something waiting come
/// first, then the group with the most recent change.
pub fn group(rows: &[WorkRow], names: &Names, only_project: Option<&str>) -> Vec<ProjectGroup> {
    let mut groups: Vec<ProjectGroup> = Vec::new();
    for row in rows
        .iter()
        .filter(|r| only_project.is_none_or(|p| r.project_id == p))
    {
        match groups.iter_mut().find(|g| g.project_id == row.project_id) {
            Some(group) => group.rows.push(row.clone()),
            None => groups.push(ProjectGroup {
                project_id: row.project_id.clone(),
                project_name: names
                    .project(&row.project_id)
                    .unwrap_or_default()
                    .to_string(),
                rows: vec![row.clone()],
            }),
        }
    }
    for group in &mut groups {
        // RFC 3339 stamps from one clock sort as text.
        group.rows.sort_by(|a, b| {
            rank(a)
                .cmp(&rank(b))
                .then_with(|| b.updated_at.cmp(&a.updated_at))
        });
    }
    let latest = |g: &ProjectGroup| g.rows.iter().map(|r| r.updated_at.clone()).max();
    groups.sort_by(|a, b| {
        (b.waiting() > 0)
            .cmp(&(a.waiting() > 0))
            .then_with(|| latest(b).cmp(&latest(a)))
    });
    groups
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(id: &str, project: &str, status: &str, decision: &str, at: &str) -> Value {
        json!({"id": id, "project_id": project, "bot_id": "b1", "title": id, "status": status,
               "state": "", "needs_decision": decision, "updated_at": at})
    }

    fn names() -> Names {
        Names::from_answers(
            &json!({"projects": [{"id": "p1", "name": "Shop"}, {"id": "p2", "name": "Docs"}]}),
            &json!({"bots": []}),
        )
    }

    #[test]
    fn inside_a_project_waiting_comes_first_then_doing_then_paused() {
        let rows = parse_rows(&json!({"rows": [
            row("paused", "p1", "paused", "", "2026-12-05T10:00:00Z"),
            row("doing-old", "p1", "doing", "", "2026-12-01T10:00:00Z"),
            row("doing-new", "p1", "doing", "", "2026-12-05T11:00:00Z"),
            row("asks", "p1", "doing", "Stripe or PayPal?", "2026-12-02T10:00:00Z"),
            row("waiting", "p1", "waiting_you", "", "2026-11-30T10:00:00Z"),
        ]}));
        let groups = group(&rows, &names(), None);
        assert_eq!(groups.len(), 1);
        let order: Vec<&str> = groups[0].rows.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(
            order,
            ["asks", "waiting", "doing-new", "doing-old", "paused"]
        );
        assert_eq!(groups[0].waiting(), 2);
        assert_eq!(groups[0].project_name, "Shop");
    }

    #[test]
    fn projects_that_wait_for_the_person_come_first_and_a_filter_keeps_one() {
        let rows = parse_rows(&json!({"rows": [
            row("a", "p1", "doing", "", "2026-12-05T11:00:00Z"),
            row("b", "p2", "waiting_you", "", "2026-12-01T11:00:00Z"),
            row("c", "p3", "done", "", "2026-12-05T12:00:00Z"),
            {"id": "", "title": "no id"},
        ]}));
        assert_eq!(rows.len(), 3);
        let groups = group(&rows, &names(), None);
        let order: Vec<&str> = groups.iter().map(|g| g.project_id.as_str()).collect();
        assert_eq!(order, ["p2", "p3", "p1"]);
        assert_eq!(
            groups[1].project_name, "",
            "an unknown project has no name, not an id"
        );

        let only = group(&rows, &names(), Some("p1"));
        assert_eq!(only.len(), 1);
        assert_eq!(only[0].rows[0].id, "a");
    }

    #[test]
    fn a_finished_row_never_waits_even_with_an_old_question() {
        let rows = parse_rows(
            &json!({"rows": [row("d", "p1", "done", "old question", "2026-12-05T11:00:00Z")]}),
        );
        assert!(!waits_for_person(&rows[0]));
        assert_eq!(rows[0].status, WorkStatus::Done);
    }
}
