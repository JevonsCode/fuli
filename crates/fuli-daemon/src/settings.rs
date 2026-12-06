//! Everything the person can set, by name, with what it means and what applies when it
//! was never set. Stored as text in the settings table.

use fuli_domain::ApplyPolicy;
use fuli_store::{Store, StoreResult};
use fuli_tidy::{TidyCaps, TidySettings};

pub const TIDY_ENABLED: &str = "tidy.enabled";
pub const TIDY_POLICY: &str = "tidy.policy";
pub const TIDY_ALLOW_CLIENTS: &str = "tidy.allow_clients";
pub const TIDY_CLIENT: &str = "tidy.client";
pub const TIDY_PROMOTE_AFTER: &str = "tidy.promote_global_after";
pub const TIDY_MIN_NEW_TURNS: &str = "tidy.min_new_turns";
pub const TIDY_MAX_WAIT_HOURS: &str = "tidy.max_wait_hours";
pub const TIDY_IDLE_MINUTES: &str = "tidy.idle_minutes";
pub const TIDY_MAX_RUNS_PER_DAY: &str = "tidy.max_runs_per_day";
pub const TIDY_MAX_TURNS_PER_RUN: &str = "tidy.max_turns_per_run";
pub const TIDY_TIMEOUT_SECS: &str = "tidy.timeout_secs";
/// Written by FULI itself after a rate limit; tidying waits until then.
pub const TIDY_BACKOFF_UNTIL: &str = "tidy.backoff_until";
/// `tidy.opt_in.<client>` = the person allowed tidying to run in that client.
pub const TIDY_OPT_IN_PREFIX: &str = "tidy.opt_in.";
pub const WAKE_ENABLED: &str = "wake.enabled";
pub const WAKE_CLIENT: &str = "wake.client";
pub const WAKE_TIMEOUT_SECS: &str = "wake.timeout_secs";
pub const WAKE_MAX_PER_DAY: &str = "wake.max_per_day";
pub const SOURCES_REFRESH_MINUTES: &str = "sources.refresh_minutes";
pub const MODEL_BASE_URL: &str = "model.base_url";
pub const MODEL_NAME: &str = "model.name";
pub const MODEL_API_KEY: &str = "model.api_key";

pub struct Known {
    pub key: &'static str,
    pub default: &'static str,
    pub about: &'static str,
}

/// The settings a person may change, in the order the window lists them.
pub const KNOWN: &[Known] = &[
    Known {
        key: TIDY_ENABLED,
        default: "true",
        about: "Tidy memory in the background when you are idle.",
    },
    Known {
        key: TIDY_POLICY,
        default: "auto_routine",
        about: "auto_routine: apply what you said outright inside a project, ask for the rest. ask_all: always ask.",
    },
    Known {
        key: MODEL_BASE_URL,
        default: "",
        about: "An OpenAI- or Anthropic-compatible endpoint for tidying. Empty: use an installed client instead.",
    },
    Known {
        key: MODEL_NAME,
        default: "",
        about: "The model to ask at that endpoint.",
    },
    Known {
        key: MODEL_API_KEY,
        default: "",
        about: "The key for that endpoint. Never shown again once saved.",
    },
    Known {
        key: TIDY_ALLOW_CLIENTS,
        default: "true",
        about: "Without a key, tidy by running one headless session of an installed client.",
    },
    Known {
        key: TIDY_CLIENT,
        default: "",
        about: "Which installed client to tidy with. Empty: the first that can.",
    },
    Known {
        key: crate::model_source::TIDY_CLIENT_MODEL,
        default: "",
        about: "The model that client tidies with, such as a small one. Empty: the client's own default.",
    },
    Known {
        key: TIDY_PROMOTE_AFTER,
        default: "0",
        about: "Make a habit global without asking once it holds in this many projects. 0: always ask.",
    },
    Known {
        key: TIDY_MIN_NEW_TURNS,
        default: "4",
        about: "Tidy a project once this many new turns wait.",
    },
    Known {
        key: TIDY_MAX_WAIT_HOURS,
        default: "24",
        about: "Tidy fewer turns than that once the oldest waited this long.",
    },
    Known {
        key: TIDY_IDLE_MINUTES,
        default: "10",
        about: "Only tidy a project nobody touched for this long.",
    },
    Known {
        key: TIDY_MAX_RUNS_PER_DAY,
        default: "6",
        about: "Tidying runs per day at most.",
    },
    Known {
        key: TIDY_MAX_TURNS_PER_RUN,
        default: "40",
        about: "Turns read in one run at most.",
    },
    Known {
        key: TIDY_TIMEOUT_SECS,
        default: "120",
        about: "Give up on one question to the model after this many seconds.",
    },
    Known {
        key: WAKE_ENABLED,
        default: "true",
        about: "Let a bot's message wake another bot by starting its client in the background.",
    },
    Known {
        key: WAKE_CLIENT,
        default: "",
        about: "The client to wake bots in when a bot has none of its own. Empty: where the bot last worked.",
    },
    Known {
        key: WAKE_TIMEOUT_SECS,
        default: "600",
        about: "Stop a woken bot that has not answered after this many seconds.",
    },
    Known {
        key: WAKE_MAX_PER_DAY,
        default: "30",
        about: "Wakes per day at most.",
    },
    Known {
        key: SOURCES_REFRESH_MINUTES,
        default: "30",
        about: "Read connected folders and repos again after this many minutes. 0: only when asked.",
    },
];

/// A value that must never be shown, logged or returned.
pub fn is_secret(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    key.ends_with("api_key") || key.ends_with(".secret") || key.ends_with(".token")
}

pub fn text(store: &Store, key: &str) -> StoreResult<String> {
    Ok(store
        .get_setting(key)?
        .map(|v| v.trim().to_string())
        .unwrap_or_default())
}

pub fn flag(store: &Store, key: &str, default: bool) -> StoreResult<bool> {
    Ok(match text(store, key)?.to_ascii_lowercase().as_str() {
        "" => default,
        "0" | "false" | "off" | "no" => false,
        _ => true,
    })
}

pub(crate) fn number<T: std::str::FromStr>(store: &Store, key: &str, default: T) -> StoreResult<T> {
    Ok(text(store, key)?.parse().unwrap_or(default))
}

/// How waking is set up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WakeSettings {
    pub enabled: bool,
    /// The client for bots that have none of their own; empty = FULI picks.
    pub client: String,
    pub timeout: std::time::Duration,
    pub max_per_day: usize,
}

pub fn wake_settings(store: &Store) -> StoreResult<WakeSettings> {
    Ok(WakeSettings {
        enabled: flag(store, WAKE_ENABLED, true)?,
        client: text(store, WAKE_CLIENT)?,
        timeout: std::time::Duration::from_secs(number(store, WAKE_TIMEOUT_SECS, 600u64)?.max(30)),
        max_per_day: number(store, WAKE_MAX_PER_DAY, 30)?,
    })
}

/// The tidying settings as the person left them.
pub fn tidy_settings(store: &Store) -> StoreResult<TidySettings> {
    let base = TidySettings::default();
    let caps = TidyCaps::default();
    Ok(TidySettings {
        policy: ApplyPolicy::parse(&text(store, TIDY_POLICY)?).unwrap_or(base.policy),
        caps: TidyCaps {
            min_new_turns: number(store, TIDY_MIN_NEW_TURNS, caps.min_new_turns)?,
            max_wait_hours: number(store, TIDY_MAX_WAIT_HOURS, caps.max_wait_hours)?,
            idle_minutes: number(store, TIDY_IDLE_MINUTES, caps.idle_minutes)?,
            max_runs_per_day: number(store, TIDY_MAX_RUNS_PER_DAY, caps.max_runs_per_day)?,
            max_turns_per_run: number(store, TIDY_MAX_TURNS_PER_RUN, caps.max_turns_per_run)?
                .max(1),
            timeout_secs: number(store, TIDY_TIMEOUT_SECS, caps.timeout_secs)?.max(10),
        },
        promote_global_after: number(store, TIDY_PROMOTE_AFTER, base.promote_global_after)?,
        ..base
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unset_settings_fall_back_and_set_ones_are_read() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(tidy_settings(&store).unwrap(), TidySettings::default());
        assert!(flag(&store, TIDY_ENABLED, true).unwrap());

        store.set_setting(TIDY_POLICY, "ask_all").unwrap();
        store.set_setting(TIDY_MIN_NEW_TURNS, "9").unwrap();
        store
            .set_setting(TIDY_IDLE_MINUTES, "not a number")
            .unwrap();
        store.set_setting(TIDY_ENABLED, "off").unwrap();
        let read = tidy_settings(&store).unwrap();
        assert_eq!(read.policy, ApplyPolicy::AskAll);
        assert_eq!(read.caps.min_new_turns, 9);
        assert_eq!(read.caps.idle_minutes, TidyCaps::default().idle_minutes);
        assert!(!flag(&store, TIDY_ENABLED, true).unwrap());
    }

    #[test]
    fn waking_has_its_defaults_and_reads_what_was_set() {
        let store = Store::open_in_memory().unwrap();
        let unset = wake_settings(&store).unwrap();
        let default_of = |key: &str| KNOWN.iter().find(|k| k.key == key).unwrap().default;
        assert!(unset.enabled && default_of(WAKE_ENABLED) == "true");
        assert_eq!(
            unset.timeout.as_secs().to_string(),
            default_of(WAKE_TIMEOUT_SECS)
        );
        assert_eq!(unset.max_per_day.to_string(), default_of(WAKE_MAX_PER_DAY));
        assert_eq!(unset.client, default_of(WAKE_CLIENT));

        store.set_setting(WAKE_ENABLED, "no").unwrap();
        store.set_setting(WAKE_TIMEOUT_SECS, "5").unwrap();
        store.set_setting(WAKE_CLIENT, " codex ").unwrap();
        let set = wake_settings(&store).unwrap();
        assert!(!set.enabled);
        assert_eq!(
            set.timeout.as_secs(),
            30,
            "never so short that no client can answer"
        );
        assert_eq!(set.client, "codex");
    }

    #[test]
    fn every_known_default_matches_the_code_and_keys_are_secret_by_name() {
        let caps = TidyCaps::default();
        let default_of = |key: &str| KNOWN.iter().find(|k| k.key == key).unwrap().default;
        assert_eq!(
            default_of(TIDY_MIN_NEW_TURNS),
            caps.min_new_turns.to_string()
        );
        assert_eq!(
            default_of(TIDY_MAX_WAIT_HOURS),
            caps.max_wait_hours.to_string()
        );
        assert_eq!(default_of(TIDY_IDLE_MINUTES), caps.idle_minutes.to_string());
        assert_eq!(
            default_of(TIDY_MAX_RUNS_PER_DAY),
            caps.max_runs_per_day.to_string()
        );
        assert_eq!(
            default_of(TIDY_MAX_TURNS_PER_RUN),
            caps.max_turns_per_run.to_string()
        );
        assert_eq!(default_of(TIDY_TIMEOUT_SECS), caps.timeout_secs.to_string());
        assert_eq!(
            default_of(TIDY_POLICY),
            TidySettings::default().policy.as_str()
        );
        assert!(is_secret(MODEL_API_KEY));
        assert!(!is_secret(MODEL_NAME));
    }
}
