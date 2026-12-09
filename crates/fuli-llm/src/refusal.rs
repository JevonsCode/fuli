//! Sorts a refusal (an endpoint's 400 or 422, or a failure a client reported itself) by
//! what it said: trouble with the source as a whole, or trouble with this one batch.

use crate::port::LlmError;

/// The error for a refused request, by what the endpoint (or a client) said.
///
/// - Words about logging in, a used-up quota or a rate limit: the source cannot answer
///   anything right now, so tidying waits for it.
/// - A prompt that did not fit: this batch's trouble, sent as a 413 so a smaller batch is
///   tried.
/// - Anything else (a filtered prompt, a field the endpoint does not take): also this
///   batch's trouble, as a plain 400. Tidying halves the batch; when nothing anywhere gets
///   an answer it waits for the source instead of giving up on turns.
pub fn refused(what: &str, said: &str) -> LlmError {
    let text = if said.is_empty() {
        what.to_string()
    } else {
        format!("{what}: {said}")
    };
    if sounds_source_wide(said) {
        return LlmError::Unavailable(text);
    }
    LlmError::Http {
        status: if looks_too_long(said) { 413 } else { 400 },
        body_snippet: text,
    }
}

/// Whether a refusal is about the account rather than the request: a login, a quota, a
/// balance or a rate limit.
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
    ]
    .iter()
    .any(|sign| said.contains(sign))
}

/// Whether a refusal says the prompt did not fit.
fn looks_too_long(said: &str) -> bool {
    let said = said.to_lowercase();
    [
        "context_length",
        "context length",
        "context window",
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
