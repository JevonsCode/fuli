pub mod identity;
pub mod model;
pub mod rules;
pub mod templates;
pub mod source;

pub use identity::{
    RememberSignal, canonicalize_git_remote, detect_remember_signal, new_id, normalize_dir_path,
    normalize_name_key, now_rfc3339, path_basename, rfc3339_hours_ago,
};
pub use model::*;
pub use rules::{ResolvedRules, RuleConflict, resolve_rules_and_prefs};
pub use templates::{BOT_TEMPLATES, BotTemplate, DEFAULT_TEMPLATE_ID, TemplateCopy, find_template};
pub use source::{
    DegradedReason, DegradedSource, HitSource, KbSource, KbSourceKind, KbSourceMode,
    KbSourceStatus, MountScope, glob_match,
};
