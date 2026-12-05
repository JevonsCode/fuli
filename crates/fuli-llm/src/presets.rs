//! Endpoint presets offered on the settings screen. Each one only fills in
//! defaults; the person can edit every field afterwards.

/// One endpoint preset. `suggested_model` is a suggestion only; an empty
/// string means the person picks the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Preset {
    pub id: &'static str,
    pub label: &'static str,
    pub base_url: &'static str,
    pub suggested_model: &'static str,
    pub needs_key: bool,
}

/// The presets in the order the settings screen lists them.
pub const PRESETS: &[Preset] = &[
    Preset {
        id: "deepseek",
        label: "DeepSeek",
        base_url: "https://api.deepseek.com",
        suggested_model: "deepseek-flash",
        needs_key: true,
    },
    Preset {
        id: "openai",
        label: "OpenAI",
        base_url: "https://api.openai.com/v1",
        suggested_model: "",
        needs_key: true,
    },
    Preset {
        id: "ollama",
        label: "Ollama (local)",
        base_url: "http://localhost:11434/v1",
        suggested_model: "",
        needs_key: false,
    },
    // A custom endpoint starts empty; its key is optional because many
    // custom endpoints are local servers.
    Preset {
        id: "custom",
        label: "Custom",
        base_url: "",
        suggested_model: "",
        needs_key: false,
    },
];

/// Looks a preset up by id.
pub fn preset(id: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn every_preset_has_a_unique_id_and_a_label() {
        let ids: HashSet<_> = PRESETS.iter().map(|p| p.id).collect();
        assert_eq!(ids.len(), PRESETS.len());
        assert!(PRESETS.iter().all(|p| !p.label.is_empty()));
    }

    #[test]
    fn deepseek_suggests_its_flash_model_and_needs_a_key() {
        let p = preset("deepseek").unwrap();
        assert_eq!(p.base_url, "https://api.deepseek.com");
        assert_eq!(p.suggested_model, "deepseek-flash");
        assert!(p.needs_key);
    }

    #[test]
    fn openai_and_ollama_leave_the_model_to_the_person() {
        assert_eq!(preset("openai").unwrap().suggested_model, "");
        assert_eq!(preset("ollama").unwrap().suggested_model, "");
    }

    #[test]
    fn local_ollama_needs_no_key() {
        let p = preset("ollama").unwrap();
        assert_eq!(p.base_url, "http://localhost:11434/v1");
        assert!(!p.needs_key);
    }

    #[test]
    fn custom_starts_empty_and_unknown_ids_are_not_found() {
        assert_eq!(preset("custom").unwrap().base_url, "");
        assert!(preset("nope").is_none());
    }
}
