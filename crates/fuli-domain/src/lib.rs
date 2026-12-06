//! FULI's vocabulary: plain data types and pure rules, no I/O.
//!
//! Three things are kept apart on purpose: a `Project` (what the person works on),
//! a `Bot` (who does the work) and memory (raw `Episode`s, a bot's own `BotMemory`,
//! pending `Proposal`s, and settled `Knowledge` / `Habit`s).

pub mod board;
pub mod bot;
pub mod call;
pub mod client;
pub mod episode;
pub mod evidence;
pub mod habit;
pub mod habit_resolve;
pub mod identity;
pub mod knowledge;
pub mod lang;
pub mod message;
pub mod paths;
pub mod project;
pub mod proposal;
pub mod recall;
pub mod redact;
pub mod source;
pub mod text_enum;
pub mod version;

pub use board::{BoardQuery, Checkpoint, DecisionRecord, WorkItem, WorkStatus};
pub use bot::{Bot, BotMemory, BotPermissions, BotProject, BotResolution, BotRole};
pub use call::{Call, CallQuery, CallSource, ModelSourceKind, TidyRun, TidyStatus};
pub use client::{FULI_INTERNAL_ENV, KNOWN_CLIENTS, normalize_client_id};
pub use episode::{Episode, EpisodeOrigin, Session, SessionControl};
pub use evidence::{EdgeKind, Evidence, MemoryEdge, QuoteRef, TargetKind};
pub use habit::{
    Applicability, Habit, HabitAspect, HabitAuthority, HabitClass, HabitScope, HabitStatus,
};
pub use habit_resolve::{HabitConflict, ResolvedHabits, resolve_habits};
pub use identity::{
    RememberSignal, canonicalize_git_remote, detect_remember_signal, dir_of_file_uri,
    dir_of_uri_path, new_id, normalize_dir_path, normalize_name_key, now_rfc3339, path_basename,
    rfc3339_hours_ago,
};
pub use knowledge::{
    KNOWLEDGE_BODY_SOFT_LIMIT_CHARS, Knowledge, KnowledgeKind, KnowledgeStatus, KnowledgeVersion,
};
pub use message::{Message, MessageKind, MessageStatus, Workflow, WorkflowStatus};
pub use project::{DirKind, Project, ProjectDir, ProjectResolution};
pub use proposal::{
    ApplyDecision, ApplyPolicy, EvidenceBasis, Proposal, ProposalOp, ProposalStatus, decide_apply,
};
pub use recall::{
    EvidenceStatus, HitKind, RECALL_BUDGET_BYTES, RecallHit, RecallResult, RecallScope,
};
pub use redact::{REDACTED, contains_secret, redact_secrets};
pub use source::{Source, SourceDoc, SourceKind, SourceMode, SourceStatus};
