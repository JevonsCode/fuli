//! Decides how long tidying waits before asking a model again after failures.

use std::time::Duration;

use crate::port::LlmError;

/// The wait for errors that will not fix themselves (rejected credentials).
/// Tidying should wait for a settings change instead of this timer.
pub const PERMANENT_WAIT: Duration = Duration::from_secs(365 * 24 * 60 * 60);
/// The shortest wait after a rate limit, whatever the endpoint asked for.
pub const MIN_RATE_LIMIT_WAIT: Duration = Duration::from_secs(15 * 60);
/// The first wait after any other failure; it doubles with each failure.
pub const BASE_WAIT: Duration = Duration::from_secs(5 * 60);
/// The longest wait after any other failure.
pub const MAX_WAIT: Duration = Duration::from_secs(6 * 60 * 60);

/// True when retrying cannot help until the person changes settings.
pub fn is_permanent(error: &LlmError) -> bool {
    matches!(error, LlmError::Auth)
}

/// True when the trouble is the model source itself (credentials, a login, a quota, a rate
/// limit, the network, a server error), so asking it again for any other batch would fail
/// too. False when the trouble may be this one batch: an answer that could not be used, a
/// call that ran too long, or a request the endpoint refused (400, 413, 422): a smaller
/// batch may pass.
pub fn is_source_trouble(error: &LlmError) -> bool {
    match error {
        LlmError::Auth
        | LlmError::RateLimited { .. }
        | LlmError::Network(_)
        | LlmError::Unavailable(_) => true,
        LlmError::Http { status, .. } => !matches!(status, 400 | 413 | 422),
        LlmError::BadOutput(_) | LlmError::Timeout => false,
    }
}

/// How long to wait after `consecutive_failures` failures in a row, the last
/// of which was `last_error`. Zero failures is treated as one.
pub fn next_attempt_after(consecutive_failures: u32, last_error: &LlmError) -> Duration {
    if is_permanent(last_error) {
        return PERMANENT_WAIT;
    }
    if let LlmError::RateLimited { retry_after_secs } = last_error {
        let asked = Duration::from_secs(retry_after_secs.unwrap_or(0));
        return asked.max(MIN_RATE_LIMIT_WAIT);
    }
    // 5 min, 10, 20, 40, ... capped at 6 h. The shift is bounded so it never overflows.
    let doublings = consecutive_failures.saturating_sub(1).min(16);
    BASE_WAIT.saturating_mul(1 << doublings).min(MAX_WAIT)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: u64 = 60;

    fn network() -> LlmError {
        LlmError::Network("connection refused".to_string())
    }

    #[test]
    fn only_auth_errors_are_permanent() {
        assert!(is_permanent(&LlmError::Auth));
        assert!(!is_permanent(&LlmError::Timeout));
        assert!(!is_permanent(&LlmError::RateLimited {
            retry_after_secs: None
        }));
        assert!(!is_permanent(&network()));
    }

    #[test]
    fn only_trouble_with_the_source_itself_counts_as_source_trouble() {
        assert!(is_source_trouble(&LlmError::Auth));
        assert!(is_source_trouble(&network()));
        assert!(is_source_trouble(&LlmError::Unavailable("x".into())));
        assert!(is_source_trouble(&LlmError::RateLimited {
            retry_after_secs: None
        }));
        let http = |status| LlmError::Http {
            status,
            body_snippet: String::new(),
        };
        assert!(is_source_trouble(&http(503)));
        assert!(!is_source_trouble(&http(400)), "too long a prompt, say");
        assert!(!is_source_trouble(&http(413)));
        assert!(!is_source_trouble(&LlmError::BadOutput("x".into())));
        assert!(
            !is_source_trouble(&LlmError::Timeout),
            "a big batch may take too long where a small one does not"
        );
    }

    #[test]
    fn auth_errors_wait_until_settings_change() {
        assert_eq!(next_attempt_after(1, &LlmError::Auth), PERMANENT_WAIT);
        assert_eq!(next_attempt_after(50, &LlmError::Auth), PERMANENT_WAIT);
    }

    #[test]
    fn rate_limits_honor_a_long_retry_after() {
        let error = LlmError::RateLimited {
            retry_after_secs: Some(3600),
        };
        assert_eq!(next_attempt_after(1, &error), Duration::from_secs(3600));
    }

    #[test]
    fn rate_limits_wait_at_least_fifteen_minutes() {
        let short = LlmError::RateLimited {
            retry_after_secs: Some(10),
        };
        let unknown = LlmError::RateLimited {
            retry_after_secs: None,
        };
        assert_eq!(next_attempt_after(1, &short), MIN_RATE_LIMIT_WAIT);
        assert_eq!(next_attempt_after(3, &unknown), MIN_RATE_LIMIT_WAIT);
    }

    #[test]
    fn other_failures_double_from_five_minutes() {
        let waits: Vec<u64> = (1..=5)
            .map(|n| next_attempt_after(n, &network()).as_secs() / MIN)
            .collect();
        assert_eq!(waits, vec![5, 10, 20, 40, 80]);
    }

    #[test]
    fn other_failures_are_capped_at_six_hours() {
        // The 7th failure waits 320 minutes; the 8th would be 640 and is capped.
        assert_eq!(
            next_attempt_after(7, &LlmError::Timeout),
            Duration::from_secs(320 * MIN)
        );
        assert_eq!(next_attempt_after(8, &LlmError::Timeout), MAX_WAIT);
        assert_eq!(next_attempt_after(u32::MAX, &network()), MAX_WAIT);
    }

    #[test]
    fn zero_failures_waits_like_one() {
        assert_eq!(next_attempt_after(0, &LlmError::Timeout), BASE_WAIT);
    }

    #[test]
    fn bad_output_and_unavailable_back_off_like_network_errors() {
        let bad = LlmError::BadOutput("x".to_string());
        let gone = LlmError::Unavailable("x".to_string());
        assert_eq!(next_attempt_after(2, &bad), Duration::from_secs(10 * MIN));
        assert_eq!(next_attempt_after(2, &gone), Duration::from_secs(10 * MIN));
    }
}
