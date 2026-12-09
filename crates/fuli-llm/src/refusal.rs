//! Sorts a refusal (an endpoint's 400 or 422, or a failure a client reported itself) by
//! what it said: trouble with the source as a whole, or trouble with this one batch.

use crate::port::LlmError;

/// What a failure a client reported about itself is called in messages.
const CLIENT_REPORTED: &str = "the client reported a failure";

/// The error for a refused request, by what the endpoint said.
///
/// - A prompt that did not fit: this batch's trouble, sent as a 413 so a smaller batch is
///   tried. This is looked at first, so a message such as Claude Code's "Context limit
///   reached" or a token count that happens to hold "529" is never taken for an outage.
/// - Words about logging in, a used-up quota, a rate limit or a busy or failing service:
///   the source cannot answer anything right now, so tidying waits for it.
/// - Anything else (a filtered prompt, a field the endpoint does not take): also this
///   batch's trouble, as a plain 400. Tidying halves the batch; when nothing anywhere gets
///   an answer it waits for the source instead of giving up on turns.
pub fn refused(what: &str, said: &str) -> LlmError {
    sort(what, said, false)
}

/// The error for a failure a client (Claude Code, Antigravity) reported about its own run.
/// Sorted like [`refused`], except that a call that "timed out" counts as trouble with the
/// source too: the client is telling us its own call to the model's service did not come
/// back, not that our prompt was too big.
pub fn client_reported(said: &str) -> LlmError {
    sort(CLIENT_REPORTED, said, true)
}

fn sort(what: &str, said: &str, from_client: bool) -> LlmError {
    let text = if said.is_empty() {
        what.to_string()
    } else {
        format!("{what}: {said}")
    };
    // A busy source may say "too many tokens" too ("too many tokens per minute, please
    // wait"): that is the source asking us to wait, not a prompt that did not fit.
    if sounds_busy(said) {
        return LlmError::Unavailable(text);
    }
    if looks_too_long(said) {
        return LlmError::Http {
            status: 413,
            body_snippet: text,
        };
    }
    let client_timeout = from_client && said.to_lowercase().contains("timed out");
    if client_timeout || sounds_source_wide(said) {
        return LlmError::Unavailable(text);
    }
    LlmError::Http {
        status: 400,
        body_snippet: text,
    }
}

/// Whether a refusal asks us to slow down: a rate limit or a throttle.
fn sounds_busy(said: &str) -> bool {
    let said = said.to_lowercase();
    [
        "rate limit",
        "rate_limit",
        "rate-limit",
        "ratelimit",
        "too many requests",
        "per minute",
        "please wait",
        "throttl",
        "slow down",
    ]
    .iter()
    .any(|word| said.contains(word))
}

/// Whether a refusal is about the account or the service rather than the request: a login,
/// a quota or usage limit, a balance, a rate limit, a busy service, a server error or a
/// connection that failed.
fn sounds_source_wide(said: &str) -> bool {
    let said = said.to_lowercase();
    [
        "log in",
        "login",
        "logged in",
        "quota",
        "credit balance",
        "insufficient balance",
        "billing",
        "rate limit",
        "rate_limit",
        "rate-limit",
        "ratelimit",
        "too many requests",
        // Claude Code's own words when the plan's limit is used up.
        "usage limit",
        "limit reached",
        "hit your limit",
        // A busy or failing service, as Claude Code reports it.
        "overloaded",
        "api error: 5",
        "connection error",
        "econnrefused",
    ]
    .iter()
    .any(|sign| said.contains(sign))
        || holds_number(&said, "529")
}

/// Whether `number` stands on its own in `text`, not as part of a longer number such as a
/// token count.
fn holds_number(text: &str, number: &str) -> bool {
    text.match_indices(number).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + number.len()..].chars().next();
        !before.is_some_and(|c| c.is_ascii_digit()) && !after.is_some_and(|c| c.is_ascii_digit())
    })
}

/// Whether a refusal says the prompt did not fit. A refusal about the answer's own limit
/// (`max_tokens` set higher than the model allows) is not one, even when it also names the
/// model's maximum context length: a smaller batch does not change it.
fn looks_too_long(said: &str) -> bool {
    let said = said.to_lowercase();
    let about_the_answer_limit = ["max_tokens", "max_completion_tokens", "max_output_tokens"]
        .iter()
        .any(|sign| said.contains(sign));
    if about_the_answer_limit {
        return false;
    }
    [
        "context_length",
        "context length",
        "context window",
        "context limit",
        "maximum context",
        "prompt is too long",
        "too long",
        "too many tokens",
        "too large",
    ]
    .iter()
    .any(|sign| said.contains(sign))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::is_source_trouble;

    fn status(error: &LlmError) -> Option<u16> {
        match error {
            LlmError::Http { status, .. } => Some(*status),
            _ => None,
        }
    }

    #[test]
    fn a_prompt_that_did_not_fit_is_a_413_for_this_batch() {
        for said in [
            r#"{"error": {"code": "context_length_exceeded"}}"#,
            "prompt is too long: 210000 tokens > 200000 maximum",
            "This model's maximum context length is 8192 tokens",
            "Request too large",
        ] {
            let error = refused("rejected", said);
            assert_eq!(status(&error), Some(413), "{said}: {error:?}");
            assert!(!is_source_trouble(&error));
        }
    }

    #[test]
    fn an_answer_limit_set_too_high_is_not_a_prompt_that_is_too_long() {
        for said in [
            "max_tokens is too large: 100000. This model supports at most 8192 completion tokens",
            r#"{"error": "max_completion_tokens too large"}"#,
            // vLLM names the model's maximum context length in the same sentence.
            "'max_tokens' or 'max_completion_tokens' is too large: 8000. This model's maximum \
             context length is 4096 tokens and your request has 100 input tokens \
             (8000 > 4096 - 100).",
        ] {
            let error = refused("rejected", said);
            assert_eq!(status(&error), Some(400), "{said}: {error:?}");
        }
    }

    #[test]
    fn a_busy_source_that_counts_tokens_is_waited_for_not_given_smaller_batches() {
        for said in [
            "Too many tokens, please wait before trying again.",
            "rate limit exceeded: too many tokens per minute",
        ] {
            let error = refused("the client reported a failure", said);
            assert!(
                matches!(error, LlmError::Unavailable(_)),
                "{said}: {error:?}"
            );
        }
    }

    #[test]
    fn login_quota_and_rate_words_mean_the_source_cannot_answer_now() {
        for said in [
            "Not logged in. Please run /login",
            "You exceeded your current quota",
            "Credit balance is too low",
            "rate limit reached for requests",
        ] {
            let error = refused("the client reported a failure", said);
            assert!(
                matches!(error, LlmError::Unavailable(_)),
                "{said}: {error:?}"
            );
            assert!(is_source_trouble(&error));
        }
    }

    #[test]
    fn claude_code_s_own_failure_texts_mean_the_source_cannot_answer_now() {
        for said in [
            "Claude AI usage limit reached|1765300000",
            "5-hour limit reached \u{2219} resets 3pm",
            "You've hit your limit \u{b7} resets 5pm",
            r#"API Error: 529 {"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#,
            "API Error: 500 Internal server error",
            "API Error: 503 Service Unavailable",
            "Repeated 529 errors",
            "API Error: Connection error.",
            "connect ECONNREFUSED 127.0.0.1:443",
            "API Error: Request timed out.",
        ] {
            let error = client_reported(said);
            assert!(
                matches!(error, LlmError::Unavailable(_)),
                "{said}: {error:?}"
            );
            assert!(is_source_trouble(&error));
            assert!(error.to_string().contains(CLIENT_REPORTED));
        }
    }

    #[test]
    fn timed_out_counts_against_the_source_only_when_a_client_reports_it() {
        let from_endpoint = refused("rejected", "the upstream call timed out");
        assert_eq!(status(&from_endpoint), Some(400), "{from_endpoint:?}");
        assert!(matches!(
            client_reported("the upstream call timed out"),
            LlmError::Unavailable(_)
        ));
    }

    #[test]
    fn a_full_context_or_a_token_count_holding_529_still_did_not_fit() {
        for said in [
            "Context limit reached \u{b7} /compact or /clear to continue",
            "prompt is too long: 215290 tokens > 200000 maximum",
        ] {
            let error = client_reported(said);
            assert_eq!(status(&error), Some(413), "{said}: {error:?}");
        }
        let error = client_reported("the batch held 15290 numbers we could not read");
        assert_eq!(status(&error), Some(400), "{error:?}");
    }

    #[test]
    fn any_other_refusal_is_this_batch_s_trouble() {
        for said in [
            "",
            r#"{"error": "model 'gpt-typo' does not exist"}"#,
            "The response was filtered due to the prompt triggering content management policy",
        ] {
            let error = refused("rejected", said);
            assert_eq!(status(&error), Some(400), "{said}: {error:?}");
            assert!(!is_source_trouble(&error));
            assert!(error.to_string().contains("rejected"));
        }
    }
}
