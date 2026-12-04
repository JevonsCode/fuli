//! Decides, without any model, whether a tidying run should start now. Tidying spends the
//! person's model quota, so the default answer is "wait".

use chrono::{DateTime, Duration, Utc};

/// The person's limits on tidying. All of them are settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TidyCaps {
    /// Fewer waiting turns than this are not worth a call…
    pub min_new_turns: usize,
    /// …unless the oldest has waited this long.
    pub max_wait_hours: i64,
    /// A project is tidied only after it has been quiet this long.
    pub idle_minutes: i64,
    /// Hard cap on runs in any 24 hours, for clients that cannot report their quota.
    pub max_runs_per_day: usize,
    /// Turns read in one run; the rest wait for the next.
    pub max_turns_per_run: usize,
    /// A run that takes longer is stopped.
    pub timeout_secs: u64,
}

impl Default for TidyCaps {
    fn default() -> Self {
        Self {
            min_new_turns: 4,
            max_wait_hours: 24,
            idle_minutes: 10,
            max_runs_per_day: 6,
            max_turns_per_run: 40,
            timeout_secs: 120,
        }
    }
}

/// What is known when the question is asked. Times are RFC 3339.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GateInputs {
    /// Turns from the person's own sessions that tidying has not read yet.
    pub waiting_turns: usize,
    pub oldest_waiting_at: Option<String>,
    /// The last turn in the batch's project.
    pub last_activity_at: Option<String>,
    pub runs_last_24h: usize,
    /// Set after a rate limit or repeated failures.
    pub backoff_until: Option<String>,
    /// Whether a model source (a key, or a client the person allowed) is usable.
    pub source_available: bool,
    /// The person pressed "tidy now".
    pub manual: bool,
    pub now: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    Run,
    Wait(WaitReason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitReason {
    NothingNew,
    /// Nothing can tidy; the turns stay queued and the window says how many.
    NoModelSource,
    BackingOff,
    DailyCapReached,
    TooFewTurns,
    PersonIsWorking,
}

impl WaitReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NothingNew => "nothing_new",
            Self::NoModelSource => "no_model_source",
            Self::BackingOff => "backing_off",
            Self::DailyCapReached => "daily_cap_reached",
            Self::TooFewTurns => "too_few_turns",
            Self::PersonIsWorking => "person_is_working",
        }
    }
}

/// The one place that decides whether tidying starts.
///
/// Pressing "tidy now" skips the patience rules (too few turns, still working, daily
/// cap) but never a back-off: a rate limit is the provider's decision, not ours.
pub fn should_run(inputs: &GateInputs, caps: &TidyCaps) -> Gate {
    if inputs.waiting_turns == 0 {
        return Gate::Wait(WaitReason::NothingNew);
    }
    if !inputs.source_available {
        return Gate::Wait(WaitReason::NoModelSource);
    }
    let now = parse(&inputs.now).unwrap_or_else(Utc::now);
    if inputs
        .backoff_until
        .as_deref()
        .and_then(parse)
        .is_some_and(|until| until > now)
    {
        return Gate::Wait(WaitReason::BackingOff);
    }
    if inputs.manual {
        return Gate::Run;
    }
    if inputs.runs_last_24h >= caps.max_runs_per_day {
        return Gate::Wait(WaitReason::DailyCapReached);
    }
    let waited_long = inputs
        .oldest_waiting_at
        .as_deref()
        .and_then(parse)
        .is_some_and(|oldest| now - oldest >= Duration::hours(caps.max_wait_hours));
    if inputs.waiting_turns < caps.min_new_turns && !waited_long {
        return Gate::Wait(WaitReason::TooFewTurns);
    }
    let still_working = inputs
        .last_activity_at
        .as_deref()
        .and_then(parse)
        .is_some_and(|last| now - last < Duration::minutes(caps.idle_minutes));
    if still_working {
        return Gate::Wait(WaitReason::PersonIsWorking);
    }
    Gate::Run
}

/// When to stop trying after a rate limit: a full day, whatever the provider hinted.
pub fn rate_limit_backoff_until(now: &str) -> String {
    (parse(now).unwrap_or_else(Utc::now) + Duration::hours(24)).to_rfc3339()
}

fn parse(raw: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw.trim())
        .ok()
        .map(|t| t.with_timezone(&Utc))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: &str = "2026-12-05T12:00:00Z";

    fn ready() -> GateInputs {
        GateInputs {
            waiting_turns: 10,
            oldest_waiting_at: Some("2026-12-05T09:00:00Z".into()),
            last_activity_at: Some("2026-12-05T11:00:00Z".into()),
            runs_last_24h: 0,
            backoff_until: None,
            source_available: true,
            manual: false,
            now: NOW.into(),
        }
    }

    fn gate(change: impl FnOnce(&mut GateInputs)) -> Gate {
        let mut inputs = ready();
        change(&mut inputs);
        should_run(&inputs, &TidyCaps::default())
    }

    #[test]
    fn a_quiet_project_with_enough_new_turns_is_tidied() {
        assert_eq!(gate(|_| {}), Gate::Run);
    }

    #[test]
    fn each_reason_to_wait_is_reported_as_itself() {
        assert_eq!(
            gate(|i| i.waiting_turns = 0),
            Gate::Wait(WaitReason::NothingNew)
        );
        assert_eq!(
            gate(|i| i.source_available = false),
            Gate::Wait(WaitReason::NoModelSource)
        );
        assert_eq!(
            gate(|i| i.backoff_until = Some("2026-12-06T00:00:00Z".into())),
            Gate::Wait(WaitReason::BackingOff)
        );
        assert_eq!(
            gate(|i| i.runs_last_24h = 6),
            Gate::Wait(WaitReason::DailyCapReached)
        );
        assert_eq!(
            gate(|i| i.waiting_turns = 2),
            Gate::Wait(WaitReason::TooFewTurns)
        );
        assert_eq!(
            gate(|i| i.last_activity_at = Some("2026-12-05T11:55:00Z".into())),
            Gate::Wait(WaitReason::PersonIsWorking)
        );
    }

    #[test]
    fn a_few_turns_that_waited_a_day_are_tidied_anyway() {
        let g = gate(|i| {
            i.waiting_turns = 1;
            i.oldest_waiting_at = Some("2026-12-04T11:00:00Z".into());
        });
        assert_eq!(g, Gate::Run);
    }

    #[test]
    fn an_expired_back_off_no_longer_blocks() {
        assert_eq!(
            gate(|i| i.backoff_until = Some("2026-12-05T11:00:00+00:00".into())),
            Gate::Run
        );
    }

    #[test]
    fn tidy_now_skips_patience_but_not_a_back_off_or_a_missing_model() {
        let manual = |change: fn(&mut GateInputs)| {
            gate(|i| {
                i.manual = true;
                change(i);
            })
        };
        assert_eq!(manual(|i| i.waiting_turns = 1), Gate::Run);
        assert_eq!(manual(|i| i.runs_last_24h = 99), Gate::Run);
        assert_eq!(
            manual(|i| i.last_activity_at = Some("2026-12-05T11:59:00Z".into())),
            Gate::Run
        );
        assert_eq!(
            manual(|i| i.backoff_until = Some("2026-12-06T00:00:00Z".into())),
            Gate::Wait(WaitReason::BackingOff)
        );
        assert_eq!(
            manual(|i| i.source_available = false),
            Gate::Wait(WaitReason::NoModelSource)
        );
        assert_eq!(
            manual(|i| i.waiting_turns = 0),
            Gate::Wait(WaitReason::NothingNew)
        );
    }

    #[test]
    fn a_rate_limit_stops_tidying_for_a_day() {
        let until = rate_limit_backoff_until(NOW);
        assert_eq!(parse(&until), parse("2026-12-06T12:00:00Z"));
    }
}
