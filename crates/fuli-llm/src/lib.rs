//! The one place FULI asks a model for a decision. Used only by tidying.
//!
//! Tidying hands over a batch of candidates and gets back a batch of decisions
//! in a fixed JSON shape: one call, no tools. Every model source implements
//! [`DecisionModel`]; [`pick_source`] chooses which source to use.

pub mod anthropic;
pub mod backoff;
pub mod client_backed;
pub mod endpoint;
pub mod extract;
mod http;
pub mod openai_compat;
pub mod port;
pub mod presets;
mod refusal;
pub mod source;

#[cfg(test)]
mod mock_http;

pub use anthropic::AnthropicMessages;
pub use backoff::{PERMANENT_WAIT, is_permanent, is_source_trouble, next_attempt_after};
pub use client_backed::{ClientBacked, OneShotRunner};
pub use endpoint::ModelEndpoint;
pub use extract::extract_json;
pub use openai_compat::OpenAiCompatible;
pub use port::{DecisionModel, DecisionRequest, DecisionResponse, LlmError};
pub use presets::{PRESETS, Preset, preset};
pub use refusal::{client_reported, refused};
pub use source::{ClientCandidate, NoSourceReason, SourceChoice, SourceInputs, pick_source};
