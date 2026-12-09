//! Tidying: turning raw turns into proposals about memory. The model only decides; code
//! numbers the words it may cite, checks what comes back, and copies the evidence itself.

pub mod apply;
pub mod check;
mod context;
pub mod gate;
mod hold;
pub mod ops;
mod probe;
mod promote;
pub mod prompt;
pub mod run;
pub mod spans;

pub use apply::{BY_HUMAN, BY_POLICY, apply_proposal, undo_proposal};
pub use check::{CheckLimits, Checked, CheckedOp, Rejected, check_answer, decide};
pub use gate::{Gate, GateInputs, TidyCaps, WaitReason, should_run};
pub use ops::{MODEL_OPS, RawOp, answer_schema};
pub use probe::{probe_request, source_answers};
pub use prompt::{BatchContext, ExistingMemory, build_request};
pub use run::{TidyError, TidyOutcome, TidySettings, give_up_on_turns, tidy_project};
pub use spans::{Span, SpanLimits, SpanSheet, Speaker, number_spans};
