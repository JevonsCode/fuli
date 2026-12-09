//! FULI's one SQLite file and everything that reads or writes it.
//! Only the daemon opens it for writing; the `fuli` command never links this crate.
//!
//! `Store` is one type; each group of tables adds its own `impl Store` in its own file.

pub mod error;
pub mod index;
pub mod schema;
pub mod store;
pub mod tokenizer;

mod bot_memory;
mod bots;
mod calls;
mod episodes;
mod evidence;
mod forget;
mod habits;
mod knowledge;
mod messages;
mod projects;
mod proposals;
mod recap;
mod seen_events;
mod sessions;
mod sources;
mod tidy_runs;
mod work;
mod workflows;

#[cfg(test)]
mod test_support;

pub use bots::BotUpdate;
pub use calls::{CallInput, CallResult};
pub use episodes::{EpisodeStart, WaitingBatch};
pub use error::{StoreError, StoreResult};
pub use forget::ForgetReport;
pub use habits::HabitInput;
pub use index::{IndexEntry, IndexFilter, IndexMatch};
pub use knowledge::{KnowledgeFilter, KnowledgeInput, ProjectFilter};
pub use messages::MessageInput;
pub use proposals::ProposalInput;
pub use recap::SessionRecap;
pub use schema::SCHEMA_VERSION;
pub use sources::{SourceDocInput, source_secret_ref};
pub use store::Store;
pub use tidy_runs::TidyRunResult;
pub use tokenizer::{build_fts5_match_query, is_cjk, tokenize_for_index, tokenize_query_terms};
pub use work::{CheckpointInput, WorkItemUpdate};
pub use workflows::WorkflowInput;
