//! Waking a bot: starting the client it lives in with a message, and collecting its answer.
//!
//! No database here: the background service decides when to wake, hands over a
//! [`WakeRequest`], and stores the [`WakeOutcome`] that comes back. Starting and driving the
//! client is `fuli_clients`'s job; this crate frames the message, decides the bot's permission
//! answers, and words the result.

mod child_env;
mod clip;
mod error;
mod outcome;
mod permissions;
mod prompt;
mod request;
mod wake;

pub use error::WakeError;
pub use fuli_clients::LiveEvent;
pub use outcome::{MAX_ANSWER_CHARS, WakeOutcome, WakeState};
pub use permissions::WakePolicy;
pub use prompt::{MAX_BODY_CHARS, MAX_FRAMING_BYTES, wake_prompt};
pub use request::{WakeMessage, WakeProject, WakeRequest};
pub use wake::{wake, wake_in_client};
