//! Habits: how the person wants work done, for everything, one project or one bot.
//! A habit is searchable only while it is in effect.

use rusqlite::{OptionalExtension, params};

use fuli_domain::{
    Applicability, Habit, HabitAspect, HabitAuthority, HabitClass, HabitScope, HabitStatus,
    HitKind, ResolvedHabits, TargetKind, new_id, now_rfc3339, resolve_habits,
};

use crate::error::StoreResult;
use crate::index::IndexEntry;
use crate::store::{
    Store, given, json_column, not_found, parse_column, require_changed, require_text,
};

const HABIT_COLS: &str = "id, scope, scope_id, class, aspect, key, content, rationale, \
     applicability_json, authority, status, revision, created_at, updated_at";
/// Authorities a person stands behind, as SQL text.
const HUMAN_AUTHORITIES: &str = "('human_explicit', 'human_confirmed')";

fn row_to_habit(r: &rusqlite::Row<'_>) -> rusqlite::Result<Habit> {
    Ok(Habit {
        id: r.get(0)?,
        scope: parse_column(r.get(1)?, HabitScope::parse, "habit scope")?,
        scope_id: r.get(2)?,
        class: parse_column(r.get(3)?, HabitClass::parse, "habit class")?,
        aspect: parse_column(r.get(4)?, HabitAspect::parse, "habit aspect")?,
        key: r.get(5)?,
        content: r.get(6)?,
        rationale: r.get(7)?,
        applicability: json_column(r.get(8)?),
        authority: parse_column(r.get(9)?, HabitAuthority::parse, "habit authority")?,
        status: parse_column(r.get(10)?, HabitStatus::parse, "habit status")?,
        revision: r.get(11)?,
        created_at: r.get(12)?,
        updated_at: r.get(13)?,
    })
}

/// A habit to add (`id` empty) or rewrite (`id` given).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HabitInput {
    pub id: Option<String>,
    pub scope: HabitScope,
    /// Project id or bot id; ignored for global habits.
    pub scope_id: String,
    pub class: HabitClass,
    pub aspect: HabitAspect,
    pub key: String,
    pub content: String,
    pub rationale: String,
    pub applicability: Applicability,
    pub authority: HabitAuthority,
    pub status: HabitStatus,
}

impl Default for HabitInput {
    fn default() -> Self {
        Self {
            id: None,
            scope: HabitScope::Global,
            scope_id: String::new(),
            class: HabitClass::Preference,
            aspect: HabitAspect::Taste,
            key: String::new(),
            content: String::new(),
            rationale: String::new(),
            applicability: Applicability::default(),
            authority: HabitAuthority::HumanExplicit,
            status: HabitStatus::Active,
        }
    }
}

/// A habit key as stored: trimmed and lower-cased, so `Reply.Style` and `reply.style`
/// name the same habit wherever it was saved from.
fn habit_key(raw: &str) -> String {
    raw.trim().to_lowercase()
}

impl Store {
    /// Adds a habit, or rewrites one (raising its revision).
    pub fn save_habit(&self, input: &HabitInput) -> StoreResult<Habit> {
        let key = habit_key(&require_text("habit key", &input.key)?);
        let content = require_text("habit content", &input.content)?;
        let scope_id = match input.scope {
            HabitScope::Global => String::new(),
            HabitScope::Project => self.require_project(input.scope_id.trim())?.id,
            HabitScope::Bot => self.require_bot(input.scope_id.trim())?.id,
        };
        let applicability = serde_json::to_string(&input.applicability)?;
        self.in_transaction(|s| {
            let now = now_rfc3339();
            let id = match given(input.id.as_deref()) {
                Some(id) => {
                    let changed = s.conn.execute(
                        "UPDATE habits SET scope = ?2, scope_id = ?3, class = ?4, aspect = ?5, key = ?6,
                             content = ?7, rationale = ?8, applicability_json = ?9, authority = ?10,
                             status = ?11, revision = revision + 1, updated_at = ?12
                         WHERE id = ?1",
                        params![
                            id,
                            input.scope.as_str(),
                            scope_id,
                            input.class.as_str(),
                            input.aspect.as_str(),
                            key,
                            content,
                            input.rationale.trim(),
                            applicability,
                            input.authority.as_str(),
                            input.status.as_str(),
                            now
                        ],
                    )?;
                    require_changed(changed, "habit", &id)?;
                    id
                }
                None => {
                    let id = new_id();
                    s.conn.execute(
                        "INSERT INTO habits (id, scope, scope_id, class, aspect, key, content, rationale,
                             applicability_json, authority, status, created_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?12)",
                        params![
                            id,
                            input.scope.as_str(),
                            scope_id,
                            input.class.as_str(),
                            input.aspect.as_str(),
                            key,
                            content,
                            input.rationale.trim(),
                            applicability,
                            input.authority.as_str(),
                            input.status.as_str(),
                            now
                        ],
                    )?;
                    id
                }
            };
            let saved = s.require_habit(&id)?;
            s.sync_habit_index(&saved)?;
            Ok(saved)
        })
    }

    pub fn get_habit(&self, id: &str) -> StoreResult<Option<Habit>> {
        self.conn
            .query_row(
                &format!("SELECT {HABIT_COLS} FROM habits WHERE id = ?1"),
                [id],
                row_to_habit,
            )
            .optional()
            .map_err(Into::into)
    }

    pub(crate) fn require_habit(&self, id: &str) -> StoreResult<Habit> {
        self.get_habit(id)?.ok_or_else(|| not_found("habit", id))
    }

    /// Habits matching every given filter, by range then key.
    pub fn list_habits(
        &self,
        scope: Option<HabitScope>,
        scope_id: Option<&str>,
        status: Option<HabitStatus>,
    ) -> StoreResult<Vec<Habit>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {HABIT_COLS} FROM habits
             WHERE (?1 IS NULL OR scope = ?1) AND (?2 IS NULL OR scope_id = ?2) AND (?3 IS NULL OR status = ?3)
             ORDER BY CASE scope WHEN 'global' THEN 0 WHEN 'project' THEN 1 ELSE 2 END, key, created_at, rowid"
        ))?;
        let rows = stmt
            .query_map(
                params![
                    scope.map(|x| x.as_str()),
                    given(scope_id),
                    status.map(|x| x.as_str())
                ],
                row_to_habit,
            )?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn set_habit_status(&self, id: &str, status: HabitStatus) -> StoreResult<Habit> {
        self.in_transaction(|s| s.set_habit_status_inner(id, status))
    }

    /// Assumes a transaction.
    pub(crate) fn set_habit_status_inner(
        &self,
        id: &str,
        status: HabitStatus,
    ) -> StoreResult<Habit> {
        let changed = self.conn.execute(
            "UPDATE habits SET status = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, status.as_str(), now_rfc3339()],
        )?;
        require_changed(changed, "habit", id)?;
        let habit = self.require_habit(id)?;
        self.sync_habit_index(&habit)?;
        Ok(habit)
    }

    /// Removes a habit for good, with its evidence, edges and index entry.
    pub fn delete_habit(&self, id: &str) -> StoreResult<()> {
        self.in_transaction(|s| {
            let changed = s.conn.execute("DELETE FROM habits WHERE id = ?1", [id])?;
            require_changed(changed, "habit", id)?;
            s.index_remove(HitKind::Habit, id)?;
            s.remove_links(TargetKind::Habit, id)
        })
    }

    /// Global habits plus those of the given project and bot, in every status.
    /// `resolve_habits` decides which take effect.
    pub fn habits_for(
        &self,
        project_id: Option<&str>,
        bot_id: Option<&str>,
    ) -> StoreResult<Vec<Habit>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {HABIT_COLS} FROM habits
             WHERE scope = 'global'
                OR (scope = 'project' AND scope_id = ?1)
                OR (scope = 'bot' AND scope_id = ?2)
             ORDER BY created_at, rowid"
        ))?;
        let rows = stmt
            .query_map(params![given(project_id), given(bot_id)], row_to_habit)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn resolved_habits_for(
        &self,
        project_id: Option<&str>,
        bot_id: Option<&str>,
        work_kind: Option<&str>,
    ) -> StoreResult<ResolvedHabits> {
        Ok(resolve_habits(
            &self.habits_for(project_id, bot_id)?,
            work_kind,
        ))
    }

    /// How many distinct projects have an in-effect habit with this key, however its
    /// letters are cased. Used to propose lifting a project habit to global.
    pub fn habit_project_spread(&self, key: &str) -> StoreResult<usize> {
        let n: i64 = self.conn.query_row(
            &format!(
                "SELECT COUNT(DISTINCT scope_id) FROM habits
                 WHERE scope = 'project' AND lower(trim(key)) = ?1 AND status = 'active'
                   AND authority IN {HUMAN_AUTHORITIES}"
            ),
            [habit_key(key)],
            |r| r.get(0),
        )?;
        Ok(n as usize)
    }

    fn sync_habit_index(&self, habit: &Habit) -> StoreResult<()> {
        if !habit.in_effect() {
            return self.index_remove(HitKind::Habit, &habit.id);
        }
        let (project_id, bot_id) = match habit.scope {
            HabitScope::Global => (None, None),
            HabitScope::Project => (Some(habit.scope_id.as_str()), None),
            HabitScope::Bot => (None, Some(habit.scope_id.as_str())),
        };
        let body = [
            habit.content.as_str(),
            habit.rationale.as_str(),
            habit.applicability.occasion.as_str(),
        ]
        .into_iter()
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
        self.index_put(&IndexEntry {
            kind: HitKind::Habit,
            ref_id: &habit.id,
            project_id,
            bot_id,
            title: &habit.key,
            aliases: &[],
            body: &body,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{bot, project, store};
    use crate::{IndexFilter, StoreError};

    fn habit(scope: HabitScope, scope_id: &str, key: &str, content: &str) -> HabitInput {
        HabitInput {
            scope,
            scope_id: scope_id.into(),
            key: key.into(),
            content: content.into(),
            ..Default::default()
        }
    }

    #[test]
    fn a_habit_is_searchable_only_while_in_effect() {
        let s = store();
        let p = project(&s, "P");
        let h = s
            .save_habit(&habit(
                HabitScope::Project,
                &p.id,
                "reply.style",
                "answer briefly",
            ))
            .unwrap();
        let hits = s
            .index_search("briefly", &IndexFilter::default(), 10)
            .unwrap();
        assert_eq!(hits[0].project_id.as_deref(), Some(p.id.as_str()));
        s.set_habit_status(&h.id, HabitStatus::Disabled).unwrap();
        assert!(
            s.index_search("briefly", &IndexFilter::default(), 10)
                .unwrap()
                .is_empty()
        );
        let proposal = s
            .save_habit(&HabitInput {
                authority: HabitAuthority::AiProposal,
                ..habit(HabitScope::Global, "", "reply.emoji", "use emoji often")
            })
            .unwrap();
        assert!(
            s.index_search("emoji", &IndexFilter::default(), 10)
                .unwrap()
                .is_empty()
        );
        let accepted = s
            .save_habit(&HabitInput {
                id: Some(proposal.id.clone()),
                authority: HabitAuthority::HumanConfirmed,
                ..habit(
                    HabitScope::Global,
                    "ignored",
                    "reply.emoji",
                    "use emoji often",
                )
            })
            .unwrap();
        assert_eq!((accepted.revision, accepted.scope_id.as_str()), (2, ""));
        assert_eq!(
            s.index_search("emoji", &IndexFilter::default(), 10)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn a_bot_habit_is_tied_to_the_bot_in_search() {
        let s = store();
        let b = bot(&s, "B");
        s.save_habit(&habit(HabitScope::Bot, &b.id, "tone", "dry humour"))
            .unwrap();
        let theirs = IndexFilter {
            bot_id: Some("someone-else"),
            ..Default::default()
        };
        assert!(s.index_search("humour", &theirs, 10).unwrap().is_empty());
        assert!(matches!(
            s.save_habit(&habit(HabitScope::Bot, "missing", "k", "c")),
            Err(StoreError::NotFound(_))
        ));
        assert!(matches!(
            s.save_habit(&habit(HabitScope::Global, "", " ", "c")),
            Err(StoreError::InvalidInput(_))
        ));
    }

    #[test]
    fn habits_for_gathers_global_project_and_bot_habits_and_the_resolver_picks_the_narrowest() {
        let s = store();
        let p = project(&s, "P");
        let other = project(&s, "Other");
        let b = bot(&s, "B");
        s.save_habit(&habit(HabitScope::Global, "", "reply.style", "plain"))
            .unwrap();
        s.save_habit(&habit(
            HabitScope::Project,
            &p.id,
            "reply.style",
            "with pictures",
        ))
        .unwrap();
        s.save_habit(&habit(
            HabitScope::Project,
            &other.id,
            "reply.style",
            "long",
        ))
        .unwrap();
        let bot_habit = s
            .save_habit(&habit(
                HabitScope::Bot,
                &b.id,
                "reply.style",
                "conclusion only",
            ))
            .unwrap();
        s.save_habit(&HabitInput {
            status: HabitStatus::Pending,
            ..habit(HabitScope::Global, "", "x", "y")
        })
        .unwrap();

        assert_eq!(s.habits_for(Some(&p.id), Some(&b.id)).unwrap().len(), 4);
        assert_eq!(s.habits_for(None, None).unwrap().len(), 2);
        let resolved = s
            .resolved_habits_for(Some(&p.id), Some(&b.id), None)
            .unwrap();
        assert_eq!(resolved.preferences.len(), 1);
        assert_eq!(resolved.preferences[0].id, bot_habit.id);
        assert_eq!(
            s.list_habits(Some(HabitScope::Project), None, None)
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            s.list_habits(None, None, Some(HabitStatus::Pending))
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn spread_counts_distinct_projects_with_an_in_effect_habit_on_the_key() {
        let s = store();
        let projects: Vec<_> = ["A", "B", "C", "D"]
            .iter()
            .map(|n| project(&s, n))
            .collect();
        s.save_habit(&habit(
            HabitScope::Project,
            &projects[0].id,
            "commit.style",
            "small commits",
        ))
        .unwrap();
        s.save_habit(&habit(
            HabitScope::Project,
            &projects[0].id,
            "commit.style",
            "small commits!",
        ))
        .unwrap();
        s.save_habit(&habit(
            HabitScope::Project,
            &projects[1].id,
            "commit.style",
            "small commits",
        ))
        .unwrap();
        s.save_habit(&HabitInput {
            authority: HabitAuthority::AiProposal,
            ..habit(
                HabitScope::Project,
                &projects[2].id,
                "commit.style",
                "small commits",
            )
        })
        .unwrap();
        let disabled = s
            .save_habit(&habit(
                HabitScope::Project,
                &projects[3].id,
                "commit.style",
                "x",
            ))
            .unwrap();
        s.set_habit_status(&disabled.id, HabitStatus::Disabled)
            .unwrap();
        s.save_habit(&habit(HabitScope::Global, "", "commit.style", "global"))
            .unwrap();
        assert_eq!(s.habit_project_spread("commit.style").unwrap(), 2);
        assert_eq!(s.habit_project_spread("other").unwrap(), 0);
    }

    #[test]
    fn a_key_is_kept_trimmed_and_lower_cased_so_spellings_count_as_one() {
        let s = store();
        let a = project(&s, "A");
        let b = project(&s, "B");
        let saved = s
            .save_habit(&habit(HabitScope::Project, &a.id, " Reply.Style ", "short"))
            .unwrap();
        assert_eq!(saved.key, "reply.style");
        s.save_habit(&habit(HabitScope::Project, &b.id, "reply.style", "short"))
            .unwrap();
        assert_eq!(s.habit_project_spread("REPLY.STYLE").unwrap(), 2);
    }

    #[test]
    fn deleting_a_habit_removes_it_and_missing_ones_are_not_found() {
        let s = store();
        let h = s
            .save_habit(&habit(HabitScope::Global, "", "k", "keep tests green"))
            .unwrap();
        s.delete_habit(&h.id).unwrap();
        assert!(s.get_habit(&h.id).unwrap().is_none());
        assert!(
            s.index_search("green", &IndexFilter::default(), 10)
                .unwrap()
                .is_empty()
        );
        assert!(matches!(
            s.delete_habit(&h.id),
            Err(StoreError::NotFound(_))
        ));
        assert!(matches!(
            s.set_habit_status(&h.id, HabitStatus::Active),
            Err(StoreError::NotFound(_))
        ));
    }
}
