//! The endpoint a person configured, asked in whichever wire format it speaks. They give
//! an address, a model and maybe a key; FULI finds out the format so they never pick one.

use std::time::Duration;

use crate::anthropic::AnthropicMessages;
use crate::openai_compat::OpenAiCompatible;
use crate::port::{DecisionModel, DecisionRequest, DecisionResponse, LlmError};

/// One configured endpoint, OpenAI-compatible or Anthropic-compatible.
#[derive(Clone)]
pub struct ModelEndpoint {
    pub base_url: String,
    pub model: String,
    pub api_key: String,
    pub timeout: Duration,
}

/// "There is no such route here": the answer of an endpoint that speaks the other format.
fn is_no_such_route(error: &LlmError) -> bool {
    matches!(
        error,
        LlmError::Http {
            status: 404 | 405,
            ..
        }
    )
}

impl DecisionModel for ModelEndpoint {
    fn name(&self) -> String {
        format!("{} at {}", self.model, self.base_url.trim_end_matches('/'))
    }

    /// Asks the OpenAI way first, as most endpoints speak it. Only when that route does
    /// not exist is the Anthropic way tried; when neither exists the first answer stands.
    fn decide(&self, req: &DecisionRequest) -> Result<DecisionResponse, LlmError> {
        let first = OpenAiCompatible {
            base_url: self.base_url.clone(),
            model: self.model.clone(),
            api_key: self.api_key.clone(),
            timeout: self.timeout,
        }
        .decide(req);
        let no_route = match first {
            Err(error) if is_no_such_route(&error) => error,
            other => return other,
        };
        let second = AnthropicMessages {
            base_url: self.base_url.clone(),
            model: self.model.clone(),
            api_key: self.api_key.clone(),
            timeout: self.timeout,
        }
        .decide(req);
        match second {
            Err(error) if is_no_such_route(&error) => Err(no_route),
            other => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock_http::{Canned, MockServer};
    use serde_json::json;

    fn endpoint(base_url: &str) -> ModelEndpoint {
        ModelEndpoint {
            base_url: base_url.to_string(),
            model: "test-model".to_string(),
            api_key: String::new(),
            timeout: Duration::from_secs(5),
        }
    }

    fn request() -> DecisionRequest {
        DecisionRequest {
            system: "You tidy notes.".to_string(),
            user: "Candidates: [c1]".to_string(),
            json_schema: json!({"type": "object"}),
            max_output_tokens: 64,
        }
    }

    const OPENAI_OK: &str = r#"{"choices": [{"message": {"content": "{\"from\": \"openai\"}"}}]}"#;
    const ANTHROPIC_OK: &str =
        r#"{"content": [{"type": "text", "text": "{\"from\": \"anthropic\"}"}]}"#;

    #[test]
    fn an_openai_endpoint_is_asked_once() {
        let server = MockServer::start(vec![Canned::json(200, OPENAI_OK)]);
        let answer = endpoint(&server.base_url).decide(&request()).unwrap();
        assert_eq!(answer.json, json!({"from": "openai"}));
        assert_eq!(server.requests().len(), 1);
    }

    #[test]
    fn an_endpoint_without_the_openai_route_is_asked_the_anthropic_way() {
        for status in [404, 405] {
            let server = MockServer::start(vec![
                Canned::json(status, r#"{"error": "no such route"}"#),
                Canned::json(200, ANTHROPIC_OK),
            ]);
            let answer = endpoint(&format!("{}/v1", server.base_url))
                .decide(&request())
                .unwrap();
            assert_eq!(answer.json, json!({"from": "anthropic"}));
            let paths: Vec<String> = server.requests().into_iter().map(|r| r.path).collect();
            assert_eq!(paths, ["/v1/chat/completions", "/v1/messages"]);
        }
    }

    #[test]
    fn when_neither_route_exists_the_first_answer_is_reported() {
        let server = MockServer::start(vec![
            Canned::json(404, "first"),
            Canned::json(404, "second"),
        ]);
        match endpoint(&server.base_url).decide(&request()).unwrap_err() {
            LlmError::Http {
                status,
                body_snippet,
            } => assert_eq!((status, body_snippet.as_str()), (404, "first")),
            other => panic!("expected Http, got {other:?}"),
        }
    }

    #[test]
    fn any_other_failure_is_final_and_the_other_format_is_not_tried() {
        let server = MockServer::start(vec![Canned::json(401, "{}")]);
        assert_eq!(
            endpoint(&server.base_url).decide(&request()).unwrap_err(),
            LlmError::Auth
        );
        assert_eq!(server.requests().len(), 1);

        // The Anthropic route exists but fails: that failure is the one to act on.
        let server = MockServer::start(vec![Canned::json(404, "{}"), Canned::json(429, "{}")]);
        assert_eq!(
            endpoint(&server.base_url).decide(&request()).unwrap_err(),
            LlmError::RateLimited {
                retry_after_secs: None
            }
        );
    }
}
