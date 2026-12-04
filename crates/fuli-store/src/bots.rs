//! Bots, which projects they work on, and working out which bot is speaking in a session.

use std::path::PathBuf;

use rusqlite::{OptionalExtension, params};

use fuli_domain::{
    Bot, BotPermissions, BotProject, BotResolution, BotRole, Project, new_id, normalize_client_id,
    normalize_name_key, now_rfc3339,
};

use crate::error::{StoreError, StoreResult};
use crate::projects::{PROJECT_COLS, row_to_project};
use crate::store::{
    Store, given, json_column, not_found, parse_column, prefixed_cols, require_changed,
    require_text,
};

pub(crate) const BOT_COLS: &str = "id, name, name_key, duty, persona_note, reply_lang, home_client, \
     permissions_json, archived, sort_order, created_at, updated_at";
const BOT_ORDER: &str = "CASE WHEN b.sort_order > 0 THEN 0 ELSE 1 END, \
     CASE WHEN b.sort_order > 0 THEN b.sort_order ELSE 0 END, b.created_at, b.rowid";
const DEFAULT_REPLY_LANG: &str = "zh-CN";

pub(crate) fn row_to_bot(r: &rusqlite::Row<'_>) -> rusqlite::Result<Bot> {
    Ok(Bot {
        id: r.get(0)?,
        name: r.get(1)?,
        name_key: r.get(2)?,
        duty: r.get(3)?,
        persona_note: r.get(4)?,
        reply_lang: r.get(5)?,
        home_client: r.get(6)?,
        permissions: json_column(r.get(7)?),
        archived: r.get(8)?,
        sort_order: r.get(9)?,
        created_at: r.get(10)?,
        updated_at: r.get(11)?,
    })
}

fn bot_cols(alias: &str) -> String {
    prefixed_cols(BOT_COLS, alias)
}

/// Fields to change on a bot; `None` leaves a field as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BotUpdate {
    pub name: Option<String>,
    pub duty: Option<String>,
    pub persona_note: Option<String>,
    pub reply_lang: Option<String>,
    /// `Some(None)` clears the home client.
    pub home_client: Option<Option<String>>,
    pub permissions: Option<BotPermissions>,
}

fn reply_lang_or_default(raw: &str) -> String {
    let lang = raw.trim();
    if lang.is_empty() {
        DEFAULT_REPLY_LANG.to_string()
    } else {
        lang.to_string()
    }
}

fn client_or_none(raw: Option<&str>) -> Option<String> {
    given(raw).map(|c| normalize_client_id(&c))
}

impl Store {
    pub fn create_bot(
        &self,
        name: &str,
        duty: &str,
        reply_lang: &str,
        home_client: Option<&str>,
    ) -> StoreResult<Bot> {
        let name = require_text("bot name", name)?;
        if self.find_bot_by_name(&name)?.is_some() {
            return Err(StoreError::InvalidInput(format!(
                "a bot named \"{name}\" already exists"
            )));
        }
        let id = new_id();
        let now = now_rfc3339();
        self.conn.execute(
            "INSERT INTO bots (id, name, name_key, duty, reply_lang, home_client, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
            params![
                id,
                name,
                normalize_name_key(&name),
                duty.trim(),
                reply_lang_or_default(reply_lang),
                client_or_none(home_client),
                now
            ],
        )?;
        self.require_bot(&id)
    }

    pub fn get_bot(&self, id: &str) -> StoreResult<Option<Bot>> {
        self.conn
            .query_row(
                &format!("SELECT {BOT_COLS} FROM bots WHERE id = ?1"),
                [id],
                row_to_bot,
            )
            .optional()
            .map_err(Into::into)
    }

    pub(crate) fn require_bot(&self, id: &str) -> StoreResult<Bot> {
        self.get_bot(id)?.ok_or_else(|| not_found("bot", id))
    }

    pub fn find_bot_by_name(&self, name: &str) -> StoreResult<Option<Bot>> {
        self.conn
            .query_row(
                &format!("SELECT {BOT_COLS} FROM bots WHERE name_key = ?1"),
                [normalize_name_key(name)],
                row_to_bot,
            )
            .optional()
            .map_err(Into::into)
    }

    /// Placed bots first in the person's order, then the rest oldest first.
    pub fn list_bots(&self, include_archived: bool) -> StoreResult<Vec<Bot>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {} FROM bots b WHERE (?1 OR b.archived = 0) ORDER BY {BOT_ORDER}",
            bot_cols("b")
        ))?;
        let rows = stmt
            .query_map([include_archived], row_to_bot)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn update_bot(&self, id: &str, update: &BotUpdate) -> StoreResult<Bot> {
        let mut bot = self.require_bot(id)?;
        if let Some(raw) = &update.name {
            let name = require_text("bot name", raw)?;
            if let Some(other) = self.find_bot_by_name(&name)?
                && other.id != id
            {
                return Err(StoreError::InvalidInput(format!(
                    "a bot named \"{name}\" already exists"
                )));
            }
            bot.name_key = normalize_name_key(&name);
            bot.name = name;
        }
        if let Some(duty) = &update.duty {
            bot.duty = duty.trim().to_string();
        }
        if let Some(note) = &update.persona_note {
            bot.persona_note = note.trim().to_string();
        }
        if let Some(lang) = &update.reply_lang {
            bot.reply_lang = reply_lang_or_default(lang);
        }
        if let Some(home) = &update.home_client {
            bot.home_client = client_or_none(home.as_deref());
        }
        if let Some(permissions) = &update.permissions {
            bot.permissions = permissions.clone();
        }
        self.conn.execute(
            "UPDATE bots SET name = ?2, name_key = ?3, duty = ?4, persona_note = ?5, reply_lang = ?6,
                 home_client = ?7, permissions_json = ?8, updated_at = ?9
             WHERE id = ?1",
            params![
                id,
                bot.name,
                bot.name_key,
                bot.duty,
                bot.persona_note,
                bot.reply_lang,
                bot.home_client,
                serde_json::to_string(&bot.permissions)?,
                now_rfc3339()
            ],
        )?;
        self.require_bot(id)
    }

    pub fn set_bot_archived(&self, id: &str, archived: bool) -> StoreResult<()> {
        let changed = self.conn.execute(
            "UPDATE bots SET archived = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, archived, now_rfc3339()],
        )?;
        require_changed(changed, "bot", id)
    }

    /// Places the given bots first, in the given order. Every id must exist.
    pub fn reorder_bots(&self, ids: &[String]) -> StoreResult<()> {
        self.in_transaction(|s| {
            for (i, id) in ids.iter().enumerate() {
                let changed = s.conn.execute(
                    "UPDATE bots SET sort_order = ?2 WHERE id = ?1",
                    params![id, i as i64 + 1],
                )?;
                require_changed(changed, "bot", id)?;
            }
            Ok(())
        })
    }

    /// Deletes a bot with its own memory, its bot habits and its mail. Raw words, the
    /// board and its workflows stay, no longer tied to the bot. Its folder is left on disk.
    pub fn delete_bot(&self, id: &str) -> StoreResult<()> {
        self.require_bot(id)?;
        self.in_transaction(|s| {
            let owned = "(SELECT 'bot_memory', id FROM bot_memory WHERE bot_id = ?1
                          UNION ALL SELECT 'habit', id FROM habits WHERE scope = 'bot' AND scope_id = ?1)";
            s.conn.execute(
                &format!("DELETE FROM evidence WHERE (target_kind, target_id) IN {owned}"),
                [id],
            )?;
            s.conn.execute(
                &format!(
                    "DELETE FROM memory_edges WHERE (src_kind, src_id) IN {owned} OR (dst_kind, dst_id) IN {owned}"
                ),
                [id],
            )?;
            s.conn.execute(
                "DELETE FROM memory_fts WHERE bot_id = ?1 AND kind IN ('bot_memory', 'habit')",
                [id],
            )?;
            s.conn
                .execute("UPDATE memory_fts SET bot_id = '' WHERE bot_id = ?1", [id])?;
            s.conn.execute(
                "DELETE FROM habits WHERE scope = 'bot' AND scope_id = ?1",
                [id],
            )?;
            s.conn.execute("DELETE FROM bots WHERE id = ?1", [id])?;
            Ok(())
        })
    }

    // ---- bots on projects -------------------------------------------------------------

    /// Puts a bot on a project, or changes its role there. A project has at most one lead:
    /// making a bot lead turns the previous lead into a member.
    pub fn join_project(
        &self,
        bot_id: &str,
        project_id: &str,
        role: BotRole,
    ) -> StoreResult<BotProject> {
        self.require_bot(bot_id)?;
        self.require_project(project_id)?;
        self.in_transaction(|s| {
            if role == BotRole::Lead {
                s.conn.execute(
                    "UPDATE bot_projects SET role = 'member'
                     WHERE project_id = ?1 AND role = 'lead' AND bot_id != ?2",
                    params![project_id, bot_id],
                )?;
            }
            s.conn.execute(
                "INSERT INTO bot_projects (bot_id, project_id, role, created_at) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(bot_id, project_id) DO UPDATE SET role = excluded.role",
                params![bot_id, project_id, role.as_str(), now_rfc3339()],
            )?;
            s.conn
                .query_row(
                    "SELECT bot_id, project_id, role, created_at FROM bot_projects
                     WHERE bot_id = ?1 AND project_id = ?2",
                    params![bot_id, project_id],
                    |r| {
                        Ok(BotProject {
                            bot_id: r.get(0)?,
                            project_id: r.get(1)?,
                            role: parse_column(r.get(2)?, BotRole::parse, "bot role")?,
                            created_at: r.get(3)?,
                        })
                    },
                )
                .map_err(Into::into)
        })
    }

    pub fn leave_project(&self, bot_id: &str, project_id: &str) -> StoreResult<()> {
        let changed = self.conn.execute(
            "DELETE FROM bot_projects WHERE bot_id = ?1 AND project_id = ?2",
            params![bot_id, project_id],
        )?;
        require_changed(changed, "bot on project", &format!("{bot_id}/{project_id}"))
    }

    /// The live bots on a project, lead first.
    pub fn bots_of_project(&self, project_id: &str) -> StoreResult<Vec<(Bot, BotRole)>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {}, bp.role FROM bot_projects bp JOIN bots b ON b.id = bp.bot_id
             WHERE bp.project_id = ?1 AND b.archived = 0
             ORDER BY CASE bp.role WHEN 'lead' THEN 0 ELSE 1 END, {BOT_ORDER}",
            bot_cols("b")
        ))?;
        let rows = stmt
            .query_map([project_id], |r| {
                Ok((
                    row_to_bot(r)?,
                    parse_column(r.get(12)?, BotRole::parse, "bot role")?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// The live projects a bot works on, in the person's project order.
    pub fn projects_of_bot(&self, bot_id: &str) -> StoreResult<Vec<(Project, BotRole)>> {
        let cols = prefixed_cols(PROJECT_COLS, "p");
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {cols}, bp.role FROM bot_projects bp JOIN projects p ON p.id = bp.project_id
             WHERE bp.bot_id = ?1 AND p.archived = 0
             ORDER BY CASE WHEN p.sort_order > 0 THEN 0 ELSE 1 END,
                      CASE WHEN p.sort_order > 0 THEN p.sort_order ELSE 0 END, p.created_at, p.rowid"
        ))?;
        let rows = stmt
            .query_map([bot_id], |r| {
                Ok((
                    row_to_project(r)?,
                    parse_column(r.get(8)?, BotRole::parse, "bot role")?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Which bot is speaking in a session. In order: the session already names a bot;
    /// the project has a lead; the project has one bot; exactly one of the project's bots
    /// calls this client home. Several candidates are `Ambiguous`; none is `Unmatched`.
    pub fn resolve_bot(
        &self,
        client_id: &str,
        session_id: &str,
        project_id: Option<&str>,
    ) -> StoreResult<BotResolution> {
        let client = normalize_client_id(client_id);
        let named: Option<Option<String>> = self
            .conn
            .query_row(
                "SELECT bot_id FROM sessions WHERE client_id = ?1 AND session_id = ?2",
                params![client, session_id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(bot) = named
            .flatten()
            .map(|id| self.get_bot(&id))
            .transpose()?
            .flatten()
            && !bot.archived
        {
            return Ok(matched_bot("session", bot));
        }
        let Some(project_id) = given(project_id) else {
            return Ok(BotResolution::Unmatched);
        };
        let mut bots = self.bots_of_project(&project_id)?;
        if let Some(pos) = bots.iter().position(|(_, role)| *role == BotRole::Lead) {
            return Ok(matched_bot("project_lead", bots.swap_remove(pos).0));
        }
        if bots.len() == 1 {
            return Ok(matched_bot("only_bot", bots.remove(0).0));
        }
        let bots: Vec<Bot> = bots.into_iter().map(|(bot, _)| bot).collect();
        let (mut home, _): (Vec<Bot>, Vec<Bot>) = bots
            .iter()
            .cloned()
            .partition(|b| b.home_client.as_deref() == Some(client.as_str()));
        match home.len() {
            1 => Ok(matched_bot("home_client", home.remove(0))),
            n if n > 1 => Ok(BotResolution::Ambiguous { candidates: home }),
            _ if bots.is_empty() => Ok(BotResolution::Unmatched),
            _ => Ok(BotResolution::Ambiguous { candidates: bots }),
        }
    }

    /// The bot's own folder, `<data_dir>/bots/<bot_id>`, created on demand.
    /// `None` for an in-memory store.
    pub fn bot_workspace_dir(&self, bot_id: &str) -> StoreResult<Option<PathBuf>> {
        self.require_bot(bot_id)?;
        let Some(data_dir) = self.data_dir() else {
            return Ok(None);
        };
        let dir = fuli_domain::paths::bot_dir(&data_dir, bot_id);
        std::fs::create_dir_all(&dir)?;
        Ok(Some(dir))
    }
}

fn matched_bot(basis: &str, bot: Bot) -> BotResolution {
    BotResolution::Matched {
        basis: basis.to_string(),
        bot,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{bot, project, store};

    fn basis_and_name(res: &BotResolution) -> (String, String) {
        match res {
            BotResolution::Matched { basis, bot } => (basis.clone(), bot.name.clone()),
            other => panic!("expected a match, got {other:?}"),
        }
    }

    #[test]
    fn a_bot_is_created_with_a_folded_client_and_a_default_language() {
        let s = store();
        let b = s
            .create_bot("Writer", "writes docs", " ", Some("Claude"))
            .unwrap();
        assert_eq!(b.home_client.as_deref(), Some("claude-code"));
        assert_eq!(b.reply_lang, "zh-CN");
        assert!(matches!(
            s.create_bot("writer", "", "", None),
            Err(StoreError::InvalidInput(_))
        ));
        assert!(matches!(
            s.create_bot("", "", "", None),
            Err(StoreError::InvalidInput(_))
        ));
    }

    #[test]
    fn an_update_changes_only_the_fields_it_names() {
        let s = store();
        let b = s.create_bot("Writer", "docs", "en", Some("codex")).unwrap();
        let updated = s
            .update_bot(
                &b.id,
                &BotUpdate {
                    persona_note: Some("short answers".into()),
                    permissions: Some(BotPermissions {
                        owns: vec!["chat".into()],
                        read_only: true,
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(updated.duty, "docs");
        assert_eq!(updated.home_client.as_deref(), Some("codex"));
        assert_eq!(updated.persona_note, "short answers");
        assert!(updated.permissions.read_only);
        let cleared = s
            .update_bot(
                &b.id,
                &BotUpdate {
                    home_client: Some(None),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(cleared.home_client, None);
        bot(&s, "Other");
        assert!(
            s.update_bot(
                &b.id,
                &BotUpdate {
                    name: Some("OTHER".into()),
                    ..Default::default()
                }
            )
            .is_err()
        );
    }

    #[test]
    fn a_project_has_at_most_one_lead() {
        let s = store();
        let p = project(&s, "P");
        let a = bot(&s, "A");
        let b = bot(&s, "B");
        s.join_project(&a.id, &p.id, BotRole::Lead).unwrap();
        s.join_project(&b.id, &p.id, BotRole::Lead).unwrap();
        let roles: Vec<(String, BotRole)> = s
            .bots_of_project(&p.id)
            .unwrap()
            .into_iter()
            .map(|(bot, role)| (bot.name, role))
            .collect();
        assert_eq!(
            roles,
            [
                ("B".to_string(), BotRole::Lead),
                ("A".to_string(), BotRole::Member)
            ]
        );
        assert_eq!(s.projects_of_bot(&a.id).unwrap()[0].1, BotRole::Member);
        s.leave_project(&a.id, &p.id).unwrap();
        assert!(matches!(
            s.leave_project(&a.id, &p.id),
            Err(StoreError::NotFound(_))
        ));
    }

    #[test]
    fn archived_bots_are_left_off_a_project() {
        let s = store();
        let p = project(&s, "P");
        let a = bot(&s, "A");
        s.join_project(&a.id, &p.id, BotRole::Member).unwrap();
        s.set_bot_archived(&a.id, true).unwrap();
        assert!(s.bots_of_project(&p.id).unwrap().is_empty());
        assert_eq!(s.list_bots(false).unwrap().len(), 0);
        assert_eq!(s.list_bots(true).unwrap().len(), 1);
    }

    #[test]
    fn bot_resolution_follows_session_then_lead_then_only_bot_then_home_client() {
        let s = store();
        let p = project(&s, "P");
        assert_eq!(
            s.resolve_bot("codex", "s1", Some(&p.id)).unwrap(),
            BotResolution::Unmatched
        );
        assert_eq!(
            s.resolve_bot("codex", "s1", None).unwrap(),
            BotResolution::Unmatched
        );

        let a = s.create_bot("A", "", "", Some("codex")).unwrap();
        s.join_project(&a.id, &p.id, BotRole::Member).unwrap();
        assert_eq!(
            basis_and_name(&s.resolve_bot("codex", "s1", Some(&p.id)).unwrap()).0,
            "only_bot"
        );

        let b = s.create_bot("B", "", "", Some("claude-code")).unwrap();
        s.join_project(&b.id, &p.id, BotRole::Member).unwrap();
        assert_eq!(
            basis_and_name(&s.resolve_bot("Claude", "s1", Some(&p.id)).unwrap()),
            ("home_client".into(), "B".into())
        );
        match s.resolve_bot("opencode", "s1", Some(&p.id)).unwrap() {
            BotResolution::Ambiguous { candidates } => assert_eq!(candidates.len(), 2),
            other => panic!("expected ambiguity, got {other:?}"),
        }

        s.join_project(&a.id, &p.id, BotRole::Lead).unwrap();
        assert_eq!(
            basis_and_name(&s.resolve_bot("claude-code", "s1", Some(&p.id)).unwrap()),
            ("project_lead".into(), "A".into())
        );

        s.touch_session("claude", "s1", "", "", None, Some(&b.id))
            .unwrap();
        assert_eq!(
            basis_and_name(&s.resolve_bot("claude-code", "s1", Some(&p.id)).unwrap()),
            ("session".into(), "B".into())
        );
    }

    #[test]
    fn two_bots_calling_one_client_home_are_ambiguous_between_those_two() {
        let s = store();
        let p = project(&s, "P");
        for name in ["A", "B"] {
            let b = s.create_bot(name, "", "", Some("codex")).unwrap();
            s.join_project(&b.id, &p.id, BotRole::Member).unwrap();
        }
        let c = s.create_bot("C", "", "", Some("kiro")).unwrap();
        s.join_project(&c.id, &p.id, BotRole::Member).unwrap();
        match s.resolve_bot("codex", "s", Some(&p.id)).unwrap() {
            BotResolution::Ambiguous { candidates } => assert_eq!(candidates.len(), 2),
            other => panic!("expected ambiguity, got {other:?}"),
        }
    }

    #[test]
    fn an_in_memory_store_has_no_bot_folder_and_a_file_store_creates_one() {
        let s = store();
        let b = bot(&s, "A");
        assert_eq!(s.bot_workspace_dir(&b.id).unwrap(), None);

        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/fuli-store-tests")
            .join(new_id());
        let file_store = Store::open_path(root.join("test.db")).unwrap();
        let fb = bot(&file_store, "A");
        let dir = file_store.bot_workspace_dir(&fb.id).unwrap().unwrap();
        assert!(dir.is_dir());
        assert!(dir.ends_with(std::path::Path::new("bots").join(&fb.id)));
        drop(file_store);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn deleting_a_bot_removes_its_own_memory_from_search() {
        let s = store();
        let b = bot(&s, "A");
        s.save_bot_memory(&b.id, None, "chat command", "use the chat cli", true)
            .unwrap();
        s.delete_bot(&b.id).unwrap();
        assert!(
            s.index_search("chat", &crate::IndexFilter::default(), 10)
                .unwrap()
                .is_empty()
        );
        assert!(s.get_bot(&b.id).unwrap().is_none());
    }
}
