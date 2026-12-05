//! A model source for any endpoint that speaks Anthropic's `messages` format: the hosted
//! API and the local proxies that put other models behind it.

use std::time::Duration;

use serde_json::{Value, json};

use crate::extract::extract_json;
use crate::http::{Exchange, JsonPost, agent, redact};
use crate::port::{DecisionModel, DecisionRequest, DecisionResponse, LlmError};

/// The format version every `messages` endpoint accepts.
const API_VERSION: &str = "2023-06-01";

/// Settings for one `messages` endpoint. An empty `api_key` sends no `x-api-key` header.
#[derive(Clone)]
pub struct AnthropicMessages {
    pub base_url: String,
    pub model: String,
    pub api_key: String,
    pub timeout: Duration,
}

impl AnthropicMessages {
    /// The full `messages` URL. The base may be the bare host, end with `/v1`, a slash, or
    /// even `/messages`; nothing is doubled.
    pub fn endpoint_url(&self) -> String {
        let base = self.base_url.trim().trim_end_matches('/');
        let base = base.strip_suffix("/messages").unwrap_or(base);
        let base = base.trim_end_matches('/');
        if base.ends_with("/v1") {
            format!("{base}/messages")
        } else {
            format!("{base}/v1/messages")
        }
    }

    /// The format has no JSON mode every proxy honours, so the schema travels in the
    /// instructions and the answer is read tolerantly.
    fn body(&self, req: &DecisionRequest) -> Value {
        json!({
            "model": self.model,
            "max_tokens": req.max_output_tokens,
            "stream": false,
            "system": req.system_with_schema(),
            "messages": [{ "role": "user", "content": req.user }]
        })
    }

    /// Turns a successful `messages` answer into a decision. Only text blocks count; a
    /// model's thinking is not part of its answer.
    fn to_decision(&self, answer: &Value) -> Result<DecisionResponse, LlmError> {
        let text: String = answer["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|block| block["type"] == "text")
            .filter_map(|block| block["text"].as_str())
            .collect();
        if text.is_empty() {
            return Err(LlmError::BadOutput(
                "the answer has no text content".to_string(),
            ));
        }
        let json = extract_json(&text).map_err(|error| match error {
            LlmError::BadOutput(message) if answer["stop_reason"] == "max_tokens" => {
                LlmError::BadOutput(format!("answer was cut off at the token limit; {message}"))
            }
            LlmError::BadOutput(message) => LlmError::BadOutput(redact(&self.api_key, &message)),
            other => other,
        })?;
        let usage = &answer["usage"];
        Ok(DecisionResponse {
            json,
            model: answer["model"]
                .as_str()
                .filter(|m| !m.is_empty())
                .unwrap_or(&self.model)
                .to_string(),
            tokens_in: usage["input_tokens"].as_u64().unwrap_or(0),
            tokens_out: usage["output_tokens"].as_u64().unwrap_or(0),
        })
    }
}

impl DecisionModel for AnthropicMessages {
    fn name(&self) -> String {
        format!("{} at {}", self.model, self.base_url.trim_end_matches('/'))
    }

    fn decide(&self, req: &DecisionRequest) -> Result<DecisionResponse, LlmError> {
        if self.base_url.trim().is_empty() || self.model.trim().is_empty() {
            return Err(LlmError::Unavailable(
                "the endpoint address or model is not set".to_string(),
            ));
        }
        let mut headers = vec![("anthropic-version", API_VERSION.to_string())];
        if !self.api_key.is_empty() {
            headers.push(("x-api-key", self.api_key.clone()));
        }
        let post = JsonPost {
            url: self.endpoint_url(),
            headers,
            secret: &self.api_key,
        };
        match post.send(&agent(self.timeout), &self.body(req))? {
            Exchange::Answer(answer) => self.to_decision(&answer),
            Exchange::Rejected => Err(LlmError::Http {
                status: 400,
                body_snippet: "the endpoint rejected the request".to_string(),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock_http::{Canned, MockServer};

    const KEY: &str = "sk-test-SYNTHETIC-0000000000";

    fn model(base_url: &str, api_key: &str) -> AnthropicMessages {
        AnthropicMessages {
            base_url: base_url.to_string(),
            model: "test-model".to_string(),
            api_key: api_key.to_string(),
            timeout: Duration::from_secs(5),
        }
    }

    fn request() -> DecisionRequest {
        DecisionRequest {
            system: "You tidy notes.".to_string(),
            user: "Candidates: [c1]".to_string(),
            json_schema: json!({"type": "object", "properties": {"decisions": {"type": "array"}}}),
            max_output_tokens: 512,
        }
    }

    fn message(blocks: Value, stop_reason: &str) -> String {
        json!({
            "model": "served-model",
            "content": blocks,
            "stop_reason": stop_reason,
            "usage": { "input_tokens": 120, "output_tokens": 34 }
        })
        .to_string()
    }

    #[test]
    fn an_answer_returns_json_model_and_usage_and_the_schema_travels_in_the_instructions() {
        let server = MockServer::start(vec![Canned::json(
            200,
            &message(
                json!([{"type": "text", "text": "{\"decisions\": [{\"id\": \"c1\"}]}"}]),
                "end_turn",
            ),
        )]);
        let answer = model(&server.base_url, KEY).decide(&request()).unwrap();
        assert_eq!(answer.json, json!({"decisions": [{"id": "c1"}]}));
        assert_eq!(answer.model, "served-model");
        assert_eq!((answer.tokens_in, answer.tokens_out), (120, 34));

        let sent = server.requests();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].path, "/v1/messages");
        assert_eq!(sent[0].header("x-api-key"), Some(KEY));
        assert_eq!(sent[0].header("anthropic-version"), Some(API_VERSION));
        assert_eq!(sent[0].header("authorization"), None);
        let body = sent[0].json();
        assert_eq!(body["model"], "test-model");
        assert_eq!(body["max_tokens"], 512);
        let system = body["system"].as_str().unwrap();
        assert!(system.starts_with("You tidy notes."));
        assert!(system.contains(&request().json_schema.to_string()));
        assert_eq!(
            body["messages"],
            json!([{"role": "user", "content": "Candidates: [c1]"}])
        );
    }

    #[test]
    fn only_text_blocks_are_read_and_prose_around_the_json_is_ignored() {
        let server = MockServer::start(vec![Canned::json(
            200,
            &message(
                json!([
                    {"type": "thinking", "thinking": "{\"decisions\": [\"wrong\"]}"},
                    {"type": "text", "text": "Here you go:\n{\"decisions\": "},
                    {"type": "text", "text": "[\"a\"]}"}
                ]),
                "end_turn",
            ),
        )]);
        let answer = model(&server.base_url, "").decide(&request()).unwrap();
        assert_eq!(answer.json, json!({"decisions": ["a"]}));
        assert_eq!(server.requests()[0].header("x-api-key"), None);
    }

    #[test]
    fn base_urls_with_or_without_v1_or_slash_join_without_doubling() {
        let cases = [
            (
                "https://api.example.test",
                "https://api.example.test/v1/messages",
            ),
            (
                "https://api.example.test/",
                "https://api.example.test/v1/messages",
            ),
            (
                "https://api.example.test/v1",
                "https://api.example.test/v1/messages",
            ),
            (
                " http://192.0.2.7:6666/v1/ ",
                "http://192.0.2.7:6666/v1/messages",
            ),
            (
                "https://api.example.test/v1/messages",
                "https://api.example.test/v1/messages",
            ),
        ];
        for (base, expected) in cases {
            assert_eq!(model(base, "").endpoint_url(), expected, "base {base:?}");
        }
    }

    #[test]
    fn an_answer_cut_off_or_without_text_is_bad_output() {
        let server = MockServer::start(vec![
            Canned::json(
                200,
                &message(
                    json!([{"type": "text", "text": "{\"decisions\": ["}]),
                    "max_tokens",
                ),
            ),
            Canned::json(200, &message(json!([]), "end_turn")),
        ]);
        let source = model(&server.base_url, "");
        match source.decide(&request()).unwrap_err() {
            LlmError::BadOutput(message) => assert!(message.contains("token limit")),
            other => panic!("expected BadOutput, got {other:?}"),
        }
        assert!(matches!(
            source.decide(&request()),
            Err(LlmError::BadOutput(_))
        ));
    }

    #[test]
    fn statuses_mean_what_they_mean_for_every_format_and_the_key_never_leaks() {
        let echo = format!("{{\"error\": \"invalid key {KEY}\"}}");
        let server = MockServer::start(vec![
            Canned::json(401, &echo),
            Canned::json(429, &echo).with_header("Retry-After", "7"),
            Canned::json(400, &echo),
            Canned::json(500, &echo),
            Canned::json(
                200,
                &message(
                    json!([{"type": "text", "text": format!("no json, key {KEY}")}]),
                    "end_turn",
                ),
            ),
        ]);
        let source = model(&server.base_url, KEY);
        let errors: Vec<LlmError> = (0..5)
            .map(|_| source.decide(&request()).unwrap_err())
            .collect();
        assert_eq!(errors[0], LlmError::Auth);
        assert_eq!(
            errors[1],
            LlmError::RateLimited {
                retry_after_secs: Some(7)
            }
        );
        assert!(matches!(errors[2], LlmError::Http { status: 400, .. }));
        assert!(matches!(errors[3], LlmError::Http { status: 500, .. }));
        assert!(matches!(errors[4], LlmError::BadOutput(_)));
        for error in errors {
            assert!(!error.to_string().contains(KEY), "key leaked in: {error}");
        }
    }

    #[test]
    fn a_missing_address_or_model_is_unavailable_without_a_request() {
        assert!(matches!(
            model("", KEY).decide(&request()),
            Err(LlmError::Unavailable(_))
        ));
    }
}
