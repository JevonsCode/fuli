//! Recall: what a bot gets back when it looks something up.
//! Keyword search only; local vectors are a separate, off-by-default worker.

pub mod coverage;
pub mod recall;

pub use coverage::{Coverage, term_coverage};
pub use recall::{DEFAULT_LIMIT, RecallRequest, recall};
