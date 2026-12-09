//! A model source for any OpenAI-compatible `chat/completions` endpoint:
//! hosted APIs and local servers such as Ollama or LM Studio alike.

use std::fmt;
use std::time::Duration;

use serde_json::{Value, json};

use crate::extract::extract_json;
use crate::http::{Exchange, JsonPost, REDACTED, agent, redact};
use crate::port::{DecisionModel, DecisionRequest, DecisionResponse, LlmError};
use crate::refusal::refused;

/// The schema name sent with `response_format: json_schema`.
const SCHEMA_NAME: &str = "decisions";

/// Settings for one OpenAI-compatible endpoint. An empty `api_key` sends no
/// `Authorization` header, which is what local servers expect.
#[derive(Clone)]
pub struct OpenAiCompatible {
    pub base_url: String,
    pub model: String,
    pub api_key: String,
    pub timeout: Duration,
}

impl fmt::Debug for OpenAiCompatible {
    // The key is never printed, not even in debug output.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenAiCompatible")
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .field(
                "api_key",
                &if self.api_key.is_empty() {
                    ""
                } else {
                    REDACTED
                },
            )
            .field("timeout", &self.timeout)
            .finish()
    }
}

/// Which `response_format` a request asks for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Format {
    /// Structured outputs with the schema enforced by the endpoint.
    StrictSchema,
    /// Plain JSON mode, with the schema described in the system message.
    JsonObject,
}

impl OpenAiCompatible {
    /// The full `chat/completions` URL. The base may end with `/v1`, a slash,
    /// or even `/chat/completions`; nothing is doubled.
    pub fn endpoint_url(&self) -> String {
        let base = self.base_url.trim().trim_end_matches('/');
        let base = base.strip_suffix("/chat/completions").unwrap_or(base);
        format!("{}/chat/completions", base.trim_end_matches('/'))
    }

    /// Where every attempt goes. An empty key sends no `Authorization` header.
    fn post(&self) -> JsonPost<'_> {
        let mut headers = Vec::new();
        if !self.api_key.is_empty() {
            headers.push(("Authorization", format!("Bearer {}", self.api_key)));
        }
        JsonPost {
            url: self.endpoint_url(),
            headers,
            secret: &self.api_key,
        }
    }

    /// Builds the request body for one attempt.
    fn body(&self, req: &DecisionRequest, format: Format) -> Value {
        let (system, response_format) = match format {
            Format::StrictSchema => (
                req.system.clone(),
                json!({
                    "type": "json_schema",
                    "json_schema": { "name": SCHEMA_NAME, "schema": req.json_schema, "strict": true }
                }),
            ),
            Format::JsonObject => (req.system_with_schema(), json!({ "type": "json_object" })),
        };
        json!({
            "model": self.model,
            "messages": [
                { "role": "system", "content": system },
                { "role": "user", "content": req.user }
            ],
            "max_tokens": req.max_output_tokens,
            "stream": false,
            "response_format": response_format
        })
    }

    /// Turns a successful `chat/completions` answer into a decision.
    fn to_decision(&self, answer: &Value) -> Result<DecisionResponse, LlmError> {
        let choice = &answer["choices"][0];
        let content = choice["message"]["content"].as_str().ok_or_else(|| {
            LlmError::BadOutput("the answer has no choices[0].message.content text".to_string())
        })?;
        let json = extract_json(content).map_err(|error| match error {
            LlmError::BadOutput(message) if choice["finish_reason"] == "length" => {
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
            tokens_in: usage["prompt_tokens"].as_u64().unwrap_or(0),
            tokens_out: usage["completion_tokens"].as_u64().unwrap_or(0),
        })
    }
}

impl DecisionModel for OpenAiCompatible {
    fn name(&self) -> String {
        format!("{} at {}", self.model, self.base_url.trim_end_matches('/'))
    }

    /// Asks with strict structured outputs first. When the endpoint rejects
    /// that shape (400/422), asks once more in plain JSON mode. When it refuses that too,
    /// what it said decides whose trouble it is (see [`refused`]).
    fn decide(&self, req: &DecisionRequest) -> Result<DecisionResponse, LlmError> {
        if self.base_url.trim().is_empty() || self.model.trim().is_empty() {
            return Err(LlmError::Unavailable(
                "the endpoint address or model is not set".to_string(),
            ));
        }
        let (agent, post) = (agent(self.timeout), self.post());
        let mut said = String::new();
        for format in [Format::StrictSchema, Format::JsonObject] {
            match post.send(&agent, &self.body(req, format))? {
                Exchange::Answer(answer) => return self.to_decision(&answer),
                Exchange::Rejected(text) => said = text,
            }
        }
        Err(refused(
            "the endpoint rejected both structured and plain JSON requests",
            &said,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock_http::{Canned, MockServer};
    use std::net::TcpListener;

    const KEY: &str = "sk-test-SYNTHETIC-0000000000";

    fn model(base_url: &str, api_key: &str) -> OpenAiCompatible {
        OpenAiCompatible {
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

    fn completion(content: &str) -> String {
        json!({
            "model": "served-model",
            "choices": [{ "message": { "role": "assistant", "content": content }, "finish_reason": "stop" }],
            "usage": { "prompt_tokens": 120, "completion_tokens": 34 }
        })
        .to_string()
    }

    #[test]
    fn a_strict_schema_answer_returns_json_model_and_usage() {
        let server = MockServer::start(vec![Canned::json(
            200,
            &completion(r#"{"decisions": [{"id": "c1"}]}"#),
        )]);
        let answer = model(&server.base_url, KEY).decide(&request()).unwrap();
        assert_eq!(answer.json, json!({"decisions": [{"id": "c1"}]}));
        assert_eq!(answer.model, "served-model");
        assert_eq!((answer.tokens_in, answer.tokens_out), (120, 34));

        let sent = server.requests();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].path, "/chat/completions");
        assert_eq!(
            sent[0].header("authorization"),
            Some(&*format!("Bearer {KEY}"))
        );
        let body = sent[0].json();
        assert_eq!(body["model"], "test-model");
        assert_eq!(body["max_tokens"], 512);
        assert_eq!(body["messages"][0]["content"], "You tidy notes.");
        assert_eq!(body["messages"][1]["content"], "Candidates: [c1]");
        assert_eq!(body["response_format"]["type"], "json_schema");
        assert_eq!(body["response_format"]["json_schema"]["strict"], true);
        assert_eq!(body["response_format"]["json_schema"]["name"], SCHEMA_NAME);
        assert_eq!(
            body["response_format"]["json_schema"]["schema"],
            request().json_schema
        );
    }

    #[test]
    fn missing_usage_counts_as_zero_tokens_and_falls_back_to_the_configured_model() {
        let answer_body = json!({"choices": [{"message": {"content": "```json\n[1]\n```"}}]});
        let server = MockServer::start(vec![Canned::json(200, &answer_body.to_string())]);
        let answer = model(&server.base_url, "").decide(&request()).unwrap();
        assert_eq!(answer.json, json!([1]));
        assert_eq!(answer.model, "test-model");
        assert_eq!((answer.tokens_in, answer.tokens_out), (0, 0));
    }

    #[test]
    fn a_rejected_schema_request_is_retried_once_in_json_object_mode() {
        let server = MockServer::start(vec![
            Canned::json(
                400,
                r#"{"error": "response_format json_schema unsupported"}"#,
            ),
            Canned::json(200, &completion(r#"{"decisions": []}"#)),
        ]);
        let answer = model(&server.base_url, KEY).decide(&request()).unwrap();
        assert_eq!(answer.json, json!({"decisions": []}));

        let sent = server.requests();
        assert_eq!(sent.len(), 2);
        let second = sent[1].json();
        assert_eq!(second["response_format"], json!({"type": "json_object"}));
        let system = second["messages"][0]["content"].as_str().unwrap();
        assert!(system.starts_with("You tidy notes."));
        assert!(system.contains(&request().json_schema.to_string()));
        assert_eq!(second["messages"][1]["content"], "Candidates: [c1]");
    }

    #[test]
    fn an_unprocessable_schema_request_also_falls_back() {
        let server = MockServer::start(vec![
            Canned::json(422, "{}"),
            Canned::json(200, &completion("{\"ok\": 1}")),
        ]);
        let answer = model(&server.base_url, "").decide(&request()).unwrap();
        assert_eq!(answer.json, json!({"ok": 1}));
        assert_eq!(server.requests().len(), 2);
    }

    #[test]
    fn rejecting_both_request_shapes_is_a_400_after_two_attempts() {
        let server = MockServer::start(vec![
            Canned::json(400, "{}"),
            Canned::json(400, r#"{"error": "model 'gpt-typo' does not exist"}"#),
        ]);
        let error = model(&server.base_url, "").decide(&request()).unwrap_err();
        let LlmError::Http {
            status: 400,
            body_snippet: why,
        } = &error
        else {
            panic!("{error:?}");
        };
        assert!(why.contains("gpt-typo"), "{why}");
        assert_eq!(server.requests().len(), 2);
    }

    #[test]
    fn a_prompt_refused_as_too_long_is_the_batch_s_trouble() {
        let too_long = r#"{"error": {"code": "context_length_exceeded"}}"#;
        let server = MockServer::start(vec![
            Canned::json(400, too_long),
            Canned::json(400, too_long),
        ]);
        let error = model(&server.base_url, "").decide(&request()).unwrap_err();
        assert!(
            matches!(error, LlmError::Http { status: 413, .. }),
            "{error:?}"
        );
        assert!(!crate::is_source_trouble(&error));
    }

    #[test]
    fn unauthorized_and_forbidden_map_to_auth() {
        for status in [401, 403] {
            let server = MockServer::start(vec![Canned::json(status, r#"{"error": "bad key"}"#)]);
            let error = model(&server.base_url, KEY).decide(&request()).unwrap_err();
            assert_eq!(error, LlmError::Auth);
            assert_eq!(server.requests().len(), 1);
        }
    }

    #[test]
    fn too_many_requests_reads_retry_after_seconds() {
        let server = MockServer::start(vec![
            Canned::json(429, "{}").with_header("Retry-After", "42"),
        ]);
        let error = model(&server.base_url, KEY).decide(&request()).unwrap_err();
        assert_eq!(
            error,
            LlmError::RateLimited {
                retry_after_secs: Some(42)
            }
        );
    }

    #[test]
    fn too_many_requests_without_a_usable_retry_after_has_none() {
        let server = MockServer::start(vec![
            Canned::json(429, "{}").with_header("Retry-After", "Wed, 21 Oct 2026 07:28:00 GMT"),
        ]);
        let error = model(&server.base_url, KEY).decide(&request()).unwrap_err();
        assert_eq!(
            error,
            LlmError::RateLimited {
                retry_after_secs: None
            }
        );
    }

    #[test]
    fn an_empty_key_sends_no_authorization_header() {
        let server = MockServer::start(vec![Canned::json(200, &completion("{}"))]);
        model(&server.base_url, "").decide(&request()).unwrap();
        assert_eq!(server.requests()[0].header("authorization"), None);
    }

    #[test]
    fn base_urls_with_or_without_v1_or_slash_join_without_doubling() {
        let cases = [
            (
                "https://api.example.test",
                "https://api.example.test/chat/completions",
            ),
            (
                "https://api.example.test/",
                "https://api.example.test/chat/completions",
            ),
            (
                "https://api.example.test/v1",
                "https://api.example.test/v1/chat/completions",
            ),
            (
                "https://api.example.test/v1/",
                "https://api.example.test/v1/chat/completions",
            ),
            (
                "https://api.example.test/v1/chat/completions",
                "https://api.example.test/v1/chat/completions",
            ),
            (
                " http://localhost:11434/v1 ",
                "http://localhost:11434/v1/chat/completions",
            ),
        ];
        for (base, expected) in cases {
            assert_eq!(model(base, "").endpoint_url(), expected, "base {base:?}");
        }
    }

    #[test]
    fn a_v1_base_url_is_posted_to_v1_chat_completions() {
        let server = MockServer::start(vec![Canned::json(200, &completion("{}"))]);
        model(&format!("{}/v1/", server.base_url), "")
            .decide(&request())
            .unwrap();
        assert_eq!(server.requests()[0].path, "/v1/chat/completions");
    }

    #[test]
    fn a_slow_endpoint_times_out() {
        let server = MockServer::start(vec![
            Canned::json(200, &completion("{}")).after(Duration::from_secs(3)),
        ]);
        let mut slow = model(&server.base_url, "");
        slow.timeout = Duration::from_millis(300);
        assert_eq!(slow.decide(&request()).unwrap_err(), LlmError::Timeout);
    }

    #[test]
    fn a_closed_port_is_a_network_error() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let error = model(&format!("http://{address}"), KEY)
            .decide(&request())
            .unwrap_err();
        assert!(matches!(error, LlmError::Network(_)), "got {error:?}");
    }

    #[test]
    fn a_server_error_is_reported_with_a_short_body_snippet() {
        let server = MockServer::start(vec![Canned::json(500, &"overloaded ".repeat(100))]);
        match model(&server.base_url, "").decide(&request()).unwrap_err() {
            LlmError::Http {
                status,
                body_snippet,
            } => {
                assert_eq!(status, 500);
                assert!(body_snippet.starts_with("overloaded"));
                assert!(body_snippet.chars().count() <= crate::http::BODY_SNIPPET_CHARS + 3);
            }
            other => panic!("expected Http, got {other:?}"),
        }
    }

    #[test]
    fn prose_answers_in_json_mode_are_still_extracted() {
        let server = MockServer::start(vec![Canned::json(
            200,
            &completion("Here are the decisions:\n{\"decisions\": [\"a\"]}\nDone."),
        )]);
        let answer = model(&server.base_url, "").decide(&request()).unwrap();
        assert_eq!(answer.json, json!({"decisions": ["a"]}));
    }

    #[test]
    fn an_answer_without_content_is_bad_output() {
        let server = MockServer::start(vec![Canned::json(200, r#"{"choices": []}"#)]);
        let error = model(&server.base_url, "").decide(&request()).unwrap_err();
        assert!(matches!(error, LlmError::BadOutput(_)));
    }

    #[test]
    fn an_answer_cut_off_at_the_token_limit_says_so() {
        let body = json!({"choices": [{"message": {"content": "{\"decisions\": ["}, "finish_reason": "length"}]});
        let server = MockServer::start(vec![Canned::json(200, &body.to_string())]);
        match model(&server.base_url, "").decide(&request()).unwrap_err() {
            LlmError::BadOutput(message) => assert!(message.contains("token limit")),
            other => panic!("expected BadOutput, got {other:?}"),
        }
    }

    #[test]
    fn a_missing_address_or_model_is_unavailable_without_a_request() {
        let mut unset = model("", KEY);
        assert!(matches!(
            unset.decide(&request()),
            Err(LlmError::Unavailable(_))
        ));
        unset.base_url = "http://127.0.0.1:9".to_string();
        unset.model = String::new();
        assert!(matches!(
            unset.decide(&request()),
            Err(LlmError::Unavailable(_))
        ));
    }

    #[test]
    fn the_key_never_appears_in_any_error_or_debug_text() {
        let echo = format!("{{\"error\": \"invalid key {KEY}\"}}");
        let server = MockServer::start(vec![
            Canned::json(401, &echo),
            Canned::json(429, &echo).with_header("Retry-After", "5"),
            Canned::json(500, &echo),
            Canned::json(200, &completion(&format!("not json, key was {KEY}"))),
            Canned::json(200, &format!("plain text {KEY}")),
            Canned::json(400, &echo),
            Canned::json(400, &echo),
        ]);
        let source = model(&server.base_url, KEY);
        let mut texts = vec![format!("{source:?}")];
        for _ in 0..6 {
            let error = source.decide(&request()).unwrap_err();
            texts.push(error.to_string());
            texts.push(format!("{error:?}"));
        }
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let closed = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);
        texts.push(
            model(&closed, KEY)
                .decide(&request())
                .unwrap_err()
                .to_string(),
        );

        for text in texts {
            assert!(!text.contains(KEY), "key leaked in: {text}");
        }
    }
}
