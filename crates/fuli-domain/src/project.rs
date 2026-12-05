//! A project: something the person works on. Only a person creates one.
//! It owns directories and repositories, knowledge, and rows on the progress board.
//! It is not a bot; bots join projects through `BotProject`.

use serde::{Deserialize, Serialize};

use crate::text_enum;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub name_key: String,
    pub description: String,
    pub archived: bool,
    /// The person's own order of the project list. 0 = never placed.
    pub sort_order: i64,
    pub created_at: String,
    pub updated_at: String,
}

text_enum! {
    /// How a directory or repository is recognised.
    pub enum DirKind {
        DirPath => "dir_path",
        GitRemote => "git_remote",
    }
}

/// One place a project lives in. A project may have several.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectDir {
    pub id: String,
    pub project_id: String,
    pub kind: DirKind,
    /// Normalised path or canonical remote (see `identity`).
    pub canonical_key: String,
    pub label: String,
    pub created_at: String,
}

/// Which project a working directory belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ProjectResolution {
    Matched {
        /// `dir_path`, `parent_dir` or `git_remote`.
        basis: String,
        project: Project,
    },
    /// Several projects claim this place; the person or the bot has to say which.
    Ambiguous { candidates: Vec<Project> },
    /// No project claims this place. FULI never creates one on its own.
    Unmatched,
}

impl ProjectResolution {
    pub fn project(&self) -> Option<&Project> {
        match self {
            Self::Matched { project, .. } => Some(project),
            _ => None,
        }
    }
}
