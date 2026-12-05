//! Names for ids: rows from the service carry project and bot ids, people read names.

use std::collections::HashMap;

use serde_json::Value;

use crate::daemon::{Daemon, UiError, list, text};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Names {
    /// Projects in the service's order (archived ones last), as `(id, name)`.
    pub projects: Vec<(String, String)>,
    bots: HashMap<String, String>,
}

impl Names {
    /// Reads every project and every bot, archived ones included, so old rows still name
    /// who and where.
    pub fn load(daemon: &Daemon) -> Result<Self, UiError> {
        let projects = daemon.manage("project.list", serde_json::json!({ "archived": true }))?;
        let bots = daemon.manage(
            "bot.list",
            serde_json::json!({ "all": true, "archived": true }),
        )?;
        Ok(Self::from_answers(&projects, &bots))
    }

    pub fn from_answers(projects: &Value, bots: &Value) -> Self {
        let mut listed: Vec<(bool, String, String)> = list(projects, "projects")
            .iter()
            .map(|p| {
                (
                    p.get("archived").and_then(Value::as_bool).unwrap_or(false),
                    text(p, "id").to_string(),
                    text(p, "name").to_string(),
                )
            })
            .filter(|(_, id, _)| !id.is_empty())
            .collect();
        // Stable: projects still in use first, each part in the service's order.
        listed.sort_by_key(|(archived, _, _)| *archived);
        Self {
            projects: listed.into_iter().map(|(_, id, name)| (id, name)).collect(),
            bots: list(bots, "bots")
                .iter()
                .map(|b| (text(b, "id").to_string(), text(b, "name").to_string()))
                .filter(|(id, _)| !id.is_empty())
                .collect(),
        }
    }

    pub fn project(&self, id: &str) -> Option<&str> {
        self.projects
            .iter()
            .find(|(pid, _)| pid == id)
            .map(|(_, name)| name.as_str())
    }

    pub fn bot(&self, id: &str) -> Option<&str> {
        self.bots.get(id).map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ids_turn_into_names_and_archived_projects_come_last() {
        let names = Names::from_answers(
            &json!({"projects": [
                {"id": "p1", "name": "Old", "archived": true},
                {"id": "p2", "name": "Shop", "archived": false},
                {"id": "", "name": "Broken"},
            ]}),
            &json!({"bots": [{"id": "b1", "name": "Mira"}]}),
        );
        assert_eq!(names.projects[0].1, "Shop");
        assert_eq!(names.projects.len(), 2);
        assert_eq!(names.project("p1"), Some("Old"));
        assert_eq!(names.bot("b1"), Some("Mira"));
        assert_eq!(names.bot("nobody"), None);
    }
}
