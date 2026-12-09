//! The smallest question tidying can ask a model source: an empty batch. It tells whether
//! the source answers at all, apart from any one batch of turns.

use serde_json::Value;

use fuli_llm::{DecisionModel, DecisionRequest, LlmError};

use crate::ops::answer_schema;

/// Room for the short answer, with some to spare for models that think before they
/// answer and count that thinking against the limit.
const PROBE_OUTPUT_TOKENS: u32 = 512;

const PROBE_SYSTEM: &str = "You tidy the memory of a personal work assistant. \
Answer with JSON only: {\"ops\": [...]}. An empty list is a good answer when nothing is worth keeping.";

/// A request with no conversation in it: the answer is always `{"ops": []}`.
pub fn probe_request() -> DecisionRequest {
    DecisionRequest {
        system: PROBE_SYSTEM.to_string(),
        user: "CONVERSATION PIECES:\n(none)\n".to_string(),
        json_schema: answer_schema(),
        max_output_tokens: PROBE_OUTPUT_TOKENS,
    }
}

/// Asks the source the empty batch. `Ok` when it gave a usable answer: JSON with an `ops`
/// list, the shape every tidying answer has. Otherwise the error says what went wrong.
pub fn source_answers(model: &dyn DecisionModel) -> Result<(), LlmError> {
    let response = model.decide(&probe_request())?;
    if response.json.get("ops").is_some_and(Value::is_array) {
        Ok(())
    } else {
        Err(LlmError::BadOutput(
            "the answer to an empty batch has no `ops` list".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fuli_llm::DecisionResponse;
    use serde_json::json;

    struct Answers(Result<Value, LlmError>);

    impl DecisionModel for Answers {
        fn name(&self) -> String {
            "answers".into()
        }
        fn decide(&self, req: &DecisionRequest) -> Result<DecisionResponse, LlmError> {
            assert_eq!(req, &probe_request());
            self.0.clone().map(|json| DecisionResponse {
                json,
                model: "answers".into(),
                tokens_in: 1,
                tokens_out: 1,
            })
        }
    }

    #[test]
    fn the_probe_carries_no_conversation_and_asks_for_little() {
        let req = probe_request();
        assert!(req.user.len() < 64, "{}", req.user);
        assert!(req.system.len() < 300);
        assert!(!req.user.contains("PROJECT:"));
        assert!(req.max_output_tokens <= PROBE_OUTPUT_TOKENS);
        assert_eq!(req.json_schema["required"][0], "ops");
    }

    #[test]
    fn only_an_answer_with_an_ops_list_counts_as_usable() {
        assert_eq!(source_answers(&Answers(Ok(json!({ "ops": [] })))), Ok(()));
        assert!(matches!(
            source_answers(&Answers(Ok(json!({ "groups": [] })))),
            Err(LlmError::BadOutput(_))
        ));
        assert_eq!(
            source_answers(&Answers(Err(LlmError::Timeout))),
            Err(LlmError::Timeout)
        );
    }
}
