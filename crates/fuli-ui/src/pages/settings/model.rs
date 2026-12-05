//! What the settings page says about each setting: which card it belongs on, its name
//! and one line about it in the person's language, whether it is an on/off switch, and
//! the plain sentences for where tidying gets its model and how its last run went.

use chrono::{DateTime, Utc};
use fuli_ui_kit::Locale;
use serde_json::Value;

use crate::daemon::{count, list, text};
use crate::when::ago;

#[derive(Debug, Clone, PartialEq)]
pub struct Setting {
    pub key: String,
    pub value: String,
}

pub fn parse_settings(answer: &Value) -> Vec<Setting> {
    list(answer, "settings")
        .iter()
        .map(|s| Setting {
            key: text(s, "key").to_string(),
            value: text(s, "value").to_string(),
        })
        .filter(|s| !s.key.is_empty())
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Card {
    Tidy,
    Model,
    Wake,
    More,
}

/// The card a setting is shown on. Keys the window does not know yet go to 更多.
pub fn card_of(key: &str) -> Card {
    match key {
        "tidy.enabled" | "tidy.policy" | "tidy.allow_clients" | "tidy.client" => Card::Tidy,
        "model.base_url" | "model.name" | "model.api_key" => Card::Model,
        k if k.starts_with("wake.") => Card::Wake,
        _ => Card::More,
    }
}

/// Settings shown as a switch rather than a value.
pub fn is_switch(key: &str) -> bool {
    matches!(key, "tidy.enabled" | "tidy.allow_clients" | "wake.enabled")
}

/// Settings picked from the installed clients.
pub fn is_client_choice(key: &str) -> bool {
    matches!(key, "tidy.client" | "wake.client")
}

pub fn is_secret(key: &str) -> bool {
    key.ends_with("api_key")
}

/// How the service writes "on" (it accepts several spellings).
pub fn is_on(value: &str) -> bool {
    !matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "" | "0" | "false" | "off" | "no"
    )
}

/// The setting's name and one line about it. `None` for a key the window does not
/// know: it is then shown by its key with the service's own words.
pub fn words(key: &str, l: Locale) -> Option<(&'static str, &'static str)> {
    Some(match key {
        "tidy.enabled" => (l.s("set.tidy_enabled"), l.s("set.tidy_enabled_about")),
        "tidy.policy" => (l.s("set.tidy_policy"), l.s("set.tidy_policy_about")),
        "tidy.allow_clients" => (l.s("set.allow_clients"), l.s("set.allow_clients_about")),
        "tidy.client" => (l.s("set.tidy_client"), l.s("set.tidy_client_about")),
        "model.base_url" => (l.s("set.model_url"), l.s("set.model_url_about")),
        "model.name" => (l.s("set.model_name"), l.s("set.model_name_about")),
        "model.api_key" => (l.s("set.model_key"), l.s("set.model_key_about")),
        "wake.enabled" => (l.s("set.wake_enabled"), l.s("set.wake_enabled_about")),
        "wake.client" => (l.s("set.wake_client"), l.s("set.wake_client_about")),
        "wake.timeout_secs" => (l.s("set.wake_timeout"), l.s("set.wake_timeout_about")),
        "wake.max_per_day" => (l.s("set.wake_per_day"), l.s("set.wake_per_day_about")),
        "tidy.promote_global_after" => (l.s("set.promote_after"), l.s("set.promote_after_about")),
        "tidy.min_new_turns" => (l.s("set.min_turns"), l.s("set.min_turns_about")),
        "tidy.max_wait_hours" => (l.s("set.max_wait"), l.s("set.max_wait_about")),
        "tidy.idle_minutes" => (l.s("set.idle"), l.s("set.idle_about")),
        "tidy.max_runs_per_day" => (l.s("set.runs_per_day"), l.s("set.runs_per_day_about")),
        "tidy.max_turns_per_run" => (l.s("set.turns_per_run"), l.s("set.turns_per_run_about")),
        "tidy.timeout_secs" => (l.s("set.tidy_timeout"), l.s("set.tidy_timeout_about")),
        _ => return None,
    })
}

/// Where tidying gets its model, from `tidy.status`'s `source`.
pub fn source_sentence(source: &Value, l: Locale) -> String {
    match text(source, "kind") {
        "api_key" => match text(source, "name") {
            "" => l.s("set.source_key").to_string(),
            name => l.f("set.source_key_named", &[("name", &name)]),
        },
        "client" => l.f("set.source_client", &[("name", &text(source, "name"))]),
        _ => {
            let why = text(source, "why");
            match () {
                _ if why.contains("switched off") => l.s("set.source_none_off"),
                _ if why.contains("cannot tidy") => l.s("set.source_none_clients"),
                _ => l.s("set.source_none"),
            }
            .to_string()
        }
    }
}

/// How the last tidying run went, from `tidy.status`'s `last_run`.
pub fn last_run_sentence(run: &Value, now: DateTime<Utc>, l: Locale) -> String {
    if run.is_null() {
        return l.s("set.never_ran").to_string();
    }
    let at = match text(run, "ended_at") {
        "" => text(run, "started_at"),
        ended => ended,
    };
    let when = ago(at, now, l);
    match text(run, "status") {
        "running" => l.s("set.run_running").to_string(),
        "failed" => l.f("set.run_failed", &[("when", &when)]),
        "skipped" => l.f("set.run_skipped", &[("when", &when)]),
        _ => l.f(
            "set.run_done",
            &[
                ("when", &when),
                ("turns", &count(run, "turns")),
                ("n", &count(run, "proposals")),
            ],
        ),
    }
}

/// How many turns wait to be tidied, over every project.
pub fn turns_waiting(status: &Value) -> u64 {
    list(status, "waiting")
        .iter()
        .map(|batch| count(batch, "turns"))
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn every_setting_the_service_lists_today_has_its_own_words_and_card() {
        let keys = [
            "tidy.enabled",
            "tidy.policy",
            "model.base_url",
            "model.name",
            "model.api_key",
            "tidy.allow_clients",
            "tidy.client",
            "tidy.promote_global_after",
            "tidy.min_new_turns",
            "tidy.max_wait_hours",
            "tidy.idle_minutes",
            "tidy.max_runs_per_day",
            "tidy.max_turns_per_run",
            "tidy.timeout_secs",
            "wake.enabled",
            "wake.client",
            "wake.timeout_secs",
            "wake.max_per_day",
        ];
        for l in Locale::ALL {
            for key in keys {
                let (name, about) = words(key, l).unwrap_or_else(|| panic!("{key}"));
                assert!(!name.contains('.') && !about.is_empty(), "{key}");
            }
        }
        assert_eq!(card_of("wake.max_per_day"), Card::Wake);
        assert_eq!(card_of("model.api_key"), Card::Model);
        assert_eq!(card_of("tidy.policy"), Card::Tidy);
        assert_eq!(card_of("tidy.idle_minutes"), Card::More);
        assert_eq!(card_of("brand.new"), Card::More);
        assert!(words("brand.new", Locale::ZhCn).is_none());
        assert!(is_switch("wake.enabled") && !is_switch("wake.client"));
        assert!(is_client_choice("wake.client") && is_secret("model.api_key"));
        assert!(is_on("true") && is_on("1") && !is_on("off") && !is_on(""));
    }

    #[test]
    fn the_model_source_reads_as_a_plain_sentence() {
        let zh = Locale::ZhCn;
        assert_eq!(
            source_sentence(&json!({"kind": "client", "name": "claude-code"}), zh),
            "借用 claude-code 来整理"
        );
        assert_eq!(
            source_sentence(&json!({"kind": "api_key", "name": "deepseek-chat"}), zh),
            "用你设置的模型 deepseek-chat"
        );
        let off = json!({"kind": "none", "why": "no model address is set and tidying with installed clients is switched off"});
        let none = json!({"kind": "none", "why": "no model address is set and no installed client can tidy"});
        assert_ne!(source_sentence(&off, zh), source_sentence(&none, zh));
        assert!(!source_sentence(&none, Locale::EnUs).contains("installed client can tidy"));
    }

    #[test]
    fn the_last_run_and_the_waiting_turns_are_summed_up() {
        let now = DateTime::parse_from_rfc3339("2026-12-05T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let done = json!({"status": "done", "turns": 12, "proposals": 3, "ended_at": "2026-12-05T09:00:00Z"});
        assert_eq!(
            last_run_sentence(&done, now, Locale::ZhCn),
            "3 小时前，读了 12 段对话，提了 3 条建议"
        );
        assert_eq!(
            last_run_sentence(&Value::Null, now, Locale::ZhCn),
            "还没整理过"
        );
        let failed = json!({"status": "failed", "ended_at": "2026-12-05T11:55:00Z"});
        assert!(last_run_sentence(&failed, now, Locale::EnUs).contains("5 min ago"));
        let status = json!({"waiting": [{"turns": 4}, {"turns": 6}]});
        assert_eq!(turns_waiting(&status), 10);
        let parsed = parse_settings(
            &json!({"settings": [{"key": "tidy.enabled", "value": "true"}, {"key": ""}]}),
        );
        assert_eq!(
            parsed,
            [Setting {
                key: "tidy.enabled".into(),
                value: "true".into()
            }]
        );
    }
}
