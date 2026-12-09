//! One JSON POST to a model endpoint and what its HTTP outcome means. Every wire format
//! sends through here, so a status means the same thing and no error text carries the key.

use std::io::ErrorKind;
use std::time::Duration;

use serde_json::Value;
use ureq::http::Response;
use ureq::{Agent, Body};

use crate::extract::snippet;
use crate::port::LlmError;

/// How many characters of an error body an `Http` error quotes.
pub(crate) const BODY_SNIPPET_CHARS: usize = 200;
/// Replaces the API key wherever it could leak into error text.
pub(crate) const REDACTED: &str = "[redacted]";

/// What one HTTP exchange produced before it is turned into a decision.
pub(crate) enum Exchange {
    Answer(Value),
    /// The endpoint refused the request (400 or 422); the start of what it said, without
    /// the key.
    Rejected(String),
}

/// The error for a refused request, by what the endpoint (or a client) said. A prompt
/// that is too long is this batch's fault, so a smaller batch may pass. Any other refusal
/// comes back for every batch (a model name the endpoint does not know, a format it does
/// not take, a used-up quota), so the source cannot be used as it is set.
pub fn refused(what: &str, said: &str) -> LlmError {
    let text = if said.is_empty() {
        what.to_string()
    } else {
        format!("{what}: {said}")
    };
    if looks_too_long(said) {
        LlmError::Http {
            status: 413,
            body_snippet: text,
        }
    } else {
        LlmError::Unavailable(text)
    }
}

/// Whether a refusal says the prompt did not fit.
fn looks_too_long(said: &str) -> bool {
    let said = said.to_lowercase();
    [
        "context_length",
        "context length",
        "context window",
        "maximum context",
        "too long",
        "too many tokens",
        "too large",
    ]
    .iter()
    .any(|sign| said.contains(sign))
}

/// Where one request goes and what it carries besides its body.
pub(crate) struct JsonPost<'a> {
    pub url: String,
    pub headers: Vec<(&'static str, String)>,
    /// The API key, removed from every error text. Empty when there is none.
    pub secret: &'a str,
}

/// An agent that reports HTTP statuses as answers and gives up after `timeout`.
pub(crate) fn agent(timeout: Duration) -> Agent {
    let config = Agent::config_builder()
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .build();
    Agent::new_with_config(config)
}

/// Removes `secret` from text that may end up in an error message.
pub(crate) fn redact(secret: &str, text: &str) -> String {
    if secret.is_empty() {
        text.to_string()
    } else {
        text.replace(secret, REDACTED)
    }
}

impl JsonPost<'_> {
    /// Sends `body` once and classifies the HTTP outcome.
    pub(crate) fn send(&self, agent: &Agent, body: &Value) -> Result<Exchange, LlmError> {
        let mut request = agent
            .post(&self.url)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json");
        for (name, value) in &self.headers {
            request = request.header(*name, value);
        }
        let bytes = serde_json::to_vec(body).map_err(|e| LlmError::BadOutput(e.to_string()))?;
        let mut response = request
            .send(&bytes[..])
            .map_err(|e| self.transport_error(e))?;
        let status = response.status().as_u16();
        match status {
            200..=299 => {
                let text = self.read_body(&mut response)?;
                serde_json::from_str(&text)
                    .map(Exchange::Answer)
                    .map_err(|_| {
                        LlmError::BadOutput(format!(
                            "response is not JSON: {}",
                            redact(self.secret, &snippet(&text, BODY_SNIPPET_CHARS))
                        ))
                    })
            }
            400 | 422 => {
                let text = self.read_body(&mut response).unwrap_or_default();
                Ok(Exchange::Rejected(redact(
                    self.secret,
                    &snippet(&text, BODY_SNIPPET_CHARS),
                )))
            }
            401 | 403 => Err(LlmError::Auth),
            429 => Err(LlmError::RateLimited {
                retry_after_secs: retry_after(&response),
            }),
            _ => {
                let text = self.read_body(&mut response).unwrap_or_default();
                Err(LlmError::Http {
                    status,
                    body_snippet: redact(self.secret, &snippet(&text, BODY_SNIPPET_CHARS)),
                })
            }
        }
    }

    fn read_body(&self, response: &mut Response<Body>) -> Result<String, LlmError> {
        response
            .body_mut()
            .read_to_string()
            .map_err(|e| self.transport_error(e))
    }

    /// Maps a ureq transport failure to a key-free error.
    fn transport_error(&self, error: ureq::Error) -> LlmError {
        match error {
            ureq::Error::Timeout(_) => LlmError::Timeout,
            ureq::Error::Io(io) if io.kind() == ErrorKind::TimedOut => LlmError::Timeout,
            other => LlmError::Network(redact(self.secret, &other.to_string())),
        }
    }
}

/// Reads `Retry-After` as whole seconds. HTTP-date values are ignored.
fn retry_after(response: &Response<Body>) -> Option<u64> {
    response
        .headers()
        .get("retry-after")?
        .to_str()
        .ok()?
        .trim()
        .parse()
        .ok()
}
