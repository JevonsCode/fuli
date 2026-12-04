//! Tidying: turning raw turns into proposals about memory. The model only decides; code
//! numbers the words it may cite, checks what comes back, and copies the evidence itself.

pub mod check;
pub mod gate;
pub mod ops;
pub mod prompt;
pub mod spans;

pub use check::{CheckLimits, Checked, CheckedOp, Rejected, check_answer, decide};
pub use gate::{Gate, GateInputs, TidyCaps, WaitReason, rate_limit_backoff_until, should_run};
pub use ops::{MODEL_OPS, RawOp, answer_schema};
pub use prompt::{BatchContext, ExistingMemory, build_request};
pub use spans::{Span, SpanLimits, SpanSheet, Speaker, number_spans};
