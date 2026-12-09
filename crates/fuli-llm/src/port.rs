//! The port every model source implements, and the errors it can report.

use serde_json::Value;
use thiserror::Error;

/// One decision call: instructions, the batch to decide on, and the JSON shape
/// the answer must take.
#[derive(Debug, Clone, PartialEq)]
pub struct DecisionRequest {
    pub system: String,
    pub user: String,
    pub json_schema: Value,
    pub max_output_tokens: u32,
}

impl DecisionRequest {
    /// The instructions with the answer's shape spelled out, for endpoints that cannot
    /// enforce a schema themselves.
    pub fn system_with_schema(&self) -> String {
        format!(
            "{}\n\nAnswer with a single JSON value that matches this JSON Schema:\n{}",
            self.system, self.json_schema
        )
    }
}

/// The parsed JSON answer plus who answered and what it cost.
/// Token counts are 0 when the source cannot report them.
#[derive(Debug, Clone, PartialEq)]
pub struct DecisionResponse {
    pub json: Value,
    pub model: String,
    pub tokens_in: u64,
    pub tokens_out: u64,
}

/// What went wrong while asking a model. Messages never carry an API key.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum LlmError {
    #[error("the model endpoint refused the credentials")]
    Auth,
    #[error("the model endpoint is rate limiting (retry after {retry_after_secs:?} s)")]
    RateLimited { retry_after_secs: Option<u64> },
    #[error("network error: {0}")]
    Network(String),
    #[error("the model endpoint answered HTTP {status}: {body_snippet}")]
    Http { status: u16, body_snippet: String },
    #[error("the model answer was not usable JSON: {0}")]
    BadOutput(String),
    #[error("the model call timed out")]
    Timeout,
    #[error("the model source is unavailable: {0}")]
    Unavailable(String),
}

/// A source that can answer one decision request.
pub trait DecisionModel {
    /// A short, human-readable name for settings and logs.
    fn name(&self) -> String;
    /// Asks once and returns the parsed JSON answer.
    fn decide(&self, req: &DecisionRequest) -> Result<DecisionResponse, LlmError>;
}
