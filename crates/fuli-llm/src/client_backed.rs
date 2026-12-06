//! A model source that runs one headless session of a client the person
//! installed. This crate does not know any client: the caller supplies a
//! [`OneShotRunner`] that starts the client and returns its raw text.

use serde_json::Value;

use crate::extract::extract_json;
use crate::port::{DecisionModel, DecisionRequest, DecisionResponse, LlmError};

/// Runs one prompt through an installed client and returns its raw answer.
/// `Err` says why the client could not answer, sorted the way an endpoint's errors are:
/// a client that cannot start is `Unavailable`, one that ran too long is `Timeout`, and
/// one that answered without what was asked is `BadOutput`. The caller retries the
/// first kind later for everything and the other two with a smaller batch.
pub trait OneShotRunner {
    /// A stable id for the client, such as the one used in settings.
    fn id(&self) -> String;
    /// Runs `prompt` once, asking for JSON matching `json_schema`.
    fn run_json(&self, prompt: &str, json_schema: &Value) -> Result<String, LlmError>;
}

/// Adapts a [`OneShotRunner`] to the [`DecisionModel`] port.
#[derive(Debug, Clone)]
pub struct ClientBacked<R: OneShotRunner> {
    runner: R,
}

impl<R: OneShotRunner> ClientBacked<R> {
    pub fn new(runner: R) -> Self {
        Self { runner }
    }

    pub fn runner(&self) -> &R {
        &self.runner
    }
}

/// Joins the system instructions and the user batch into one prompt, since a
/// headless client session takes a single prompt.
pub fn join_prompt(req: &DecisionRequest) -> String {
    match (req.system.trim().is_empty(), req.user.trim().is_empty()) {
        (true, _) => req.user.clone(),
        (false, true) => req.system.clone(),
        (false, false) => format!("{}\n\n{}", req.system, req.user),
    }
}

impl<R: OneShotRunner> DecisionModel for ClientBacked<R> {
    fn name(&self) -> String {
        self.runner.id()
    }

    /// Runs the client once and extracts the JSON from its answer.
    /// Clients do not report token use, so both counts are 0.
    fn decide(&self, req: &DecisionRequest) -> Result<DecisionResponse, LlmError> {
        let text = self.runner.run_json(&join_prompt(req), &req.json_schema)?;
        Ok(DecisionResponse {
            json: extract_json(&text)?,
            model: self.runner.id(),
            tokens_in: 0,
            tokens_out: 0,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::RefCell;

    /// Returns a fixed answer and remembers what it was asked.
    struct FakeRunner {
        answer: Result<String, LlmError>,
        seen: RefCell<Vec<(String, Value)>>,
    }

    impl FakeRunner {
        fn answering(answer: Result<&str, LlmError>) -> Self {
            Self {
                answer: answer.map(str::to_string),
                seen: RefCell::new(Vec::new()),
            }
        }
    }

    impl OneShotRunner for FakeRunner {
        fn id(&self) -> String {
            "fake-client".to_string()
        }

        fn run_json(&self, prompt: &str, json_schema: &Value) -> Result<String, LlmError> {
            self.seen
                .borrow_mut()
                .push((prompt.to_string(), json_schema.clone()));
            self.answer.clone()
        }
    }

    fn request() -> DecisionRequest {
        DecisionRequest {
            system: "Decide for each candidate.".to_string(),
            user: "Candidates: c1, c2".to_string(),
            json_schema: json!({"type": "object"}),
            max_output_tokens: 256,
        }
    }

    #[test]
    fn the_runner_gets_system_and_user_joined_into_one_prompt_with_the_schema() {
        let source = ClientBacked::new(FakeRunner::answering(Ok("{}")));
        source.decide(&request()).unwrap();
        let seen = source.runner().seen.borrow();
        assert_eq!(seen.len(), 1);
        assert_eq!(
            seen[0].0,
            "Decide for each candidate.\n\nCandidates: c1, c2"
        );
        assert_eq!(seen[0].1, json!({"type": "object"}));
    }

    #[test]
    fn an_empty_system_message_leaves_only_the_user_text() {
        let mut req = request();
        req.system = "  ".to_string();
        assert_eq!(join_prompt(&req), "Candidates: c1, c2");
    }

    #[test]
    fn a_fenced_answer_is_extracted_and_labelled_with_the_runner_id() {
        let runner = FakeRunner::answering(Ok("Done.\n```json\n{\"decisions\": [1]}\n```"));
        let answer = ClientBacked::new(runner).decide(&request()).unwrap();
        assert_eq!(answer.json, json!({"decisions": [1]}));
        assert_eq!(answer.model, "fake-client");
        assert_eq!((answer.tokens_in, answer.tokens_out), (0, 0));
    }

    #[test]
    fn the_source_name_is_the_runner_id() {
        let source = ClientBacked::new(FakeRunner::answering(Ok("{}")));
        assert_eq!(source.name(), "fake-client");
    }

    #[test]
    fn a_runner_failure_is_passed_on_as_the_runner_sorted_it() {
        let gone = LlmError::Unavailable("client not installed".to_string());
        let source = ClientBacked::new(FakeRunner::answering(Err(gone.clone())));
        assert_eq!(source.decide(&request()).unwrap_err(), gone);
        let slow = ClientBacked::new(FakeRunner::answering(Err(LlmError::Timeout)));
        assert_eq!(slow.decide(&request()).unwrap_err(), LlmError::Timeout);
    }

    #[test]
    fn an_answer_without_json_is_bad_output() {
        let source = ClientBacked::new(FakeRunner::answering(Ok("I could not decide.")));
        assert!(matches!(
            source.decide(&request()),
            Err(LlmError::BadOutput(_))
        ));
    }
}
