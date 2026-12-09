//! Where tidying's model comes from on this computer: an endpoint the person configured,
//! or one headless run of a client they already installed and logged into.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use fuli_clients::{ClientError, OneShotRequest};
use fuli_domain::{ModelSourceKind, paths};
use fuli_llm::{
    ClientBacked, ClientCandidate, DecisionModel, LlmError, ModelEndpoint, NoSourceReason,
    OneShotRunner, SourceChoice, SourceInputs, pick_source,
};
use fuli_store::{Store, StoreResult};

use crate::settings;

/// The order clients are tried in when the person named none.
const CLIENT_ORDER: [&str; 3] = ["codex", "claude-code", "antigravity"];
/// The model a client tidies with, such as a small, cheap one. Empty: the client's own
/// default.
pub const TIDY_CLIENT_MODEL: &str = "tidy.client_model";

/// A model ready to be asked.
pub struct Picked {
    pub kind: ModelSourceKind,
    pub model: Box<dyn DecisionModel>,
}

/// Decides the source from the settings and the clients found on this computer.
pub fn choose(store: &Store, installed: &[String]) -> StoreResult<SourceChoice> {
    let base_url = settings::text(store, settings::MODEL_BASE_URL)?;
    let model = settings::text(store, settings::MODEL_NAME)?;
    let mut clients = Vec::new();
    for id in CLIENT_ORDER {
        let Some(client) = fuli_clients::get(id) else {
            continue;
        };
        let info = client.info();
        clients.push(ClientCandidate {
            id: id.to_string(),
            installed: installed.iter().any(|i| i == id),
            one_shot_json: info.capabilities.one_shot_json && client.one_shot().is_some(),
            needs_opt_in: info.needs_opt_in_for_one_shot,
            opted_in: opted_in(store, id)?,
        });
    }
    Ok(pick_source(&SourceInputs {
        // A local server needs no key, so an address and a model name are enough.
        api_key_configured: !base_url.is_empty() && !model.is_empty(),
        clients,
        preferred_client: Some(settings::text(store, settings::TIDY_CLIENT)?)
            .filter(|c| !c.is_empty()),
        allow_clients: settings::flag(store, settings::TIDY_ALLOW_CLIENTS, true)?,
    }))
}

/// Builds the model for a choice. `None` when there is no source.
pub fn build(store: &Store, data_dir: &Path, choice: &SourceChoice) -> StoreResult<Option<Picked>> {
    let timeout = Duration::from_secs(settings::tidy_settings(store)?.caps.timeout_secs);
    Ok(match choice {
        SourceChoice::ApiKey => Some(Picked {
            kind: ModelSourceKind::ApiKey,
            model: Box::new(ModelEndpoint {
                base_url: settings::text(store, settings::MODEL_BASE_URL)?,
                model: settings::text(store, settings::MODEL_NAME)?,
                api_key: settings::text(store, settings::MODEL_API_KEY)?,
                timeout,
            }),
        }),
        SourceChoice::Client(id) => Some(Picked {
            kind: ModelSourceKind::Client,
            model: Box::new(ClientBacked::new(ClientRunner {
                client_id: id.clone(),
                cwd: paths::sandbox_dir(data_dir),
                timeout,
                model: client_model(store)?,
                opted_in: opted_in(store, id)?,
            })),
        }),
        SourceChoice::None { .. } => None,
    })
}

/// Why there is no source, in words a person can act on.
pub fn why_none(reason: NoSourceReason) -> &'static str {
    match reason {
        NoSourceReason::NothingConfigured => {
            "no model address is set and no installed client can tidy"
        }
        NoSourceReason::ClientsNotAllowed => {
            "no model address is set and tidying with installed clients is switched off"
        }
        NoSourceReason::NoUsableClient => {
            "the installed clients cannot tidy (or need your permission first)"
        }
    }
}

/// The model the person picked for tidying with a client, if any.
fn client_model(store: &Store) -> StoreResult<Option<String>> {
    Ok(Some(settings::text(store, TIDY_CLIENT_MODEL)?).filter(|m| !m.trim().is_empty()))
}

fn opted_in(store: &Store, client_id: &str) -> StoreResult<bool> {
    settings::flag(
        store,
        &format!("{}{client_id}", settings::TIDY_OPT_IN_PREFIX),
        false,
    )
}

/// Ids of the clients whose program is on this computer.
pub fn installed_clients() -> Vec<String> {
    fuli_clients::installed()
        .iter()
        .map(|c| c.info().id.to_string())
        .collect()
}

/// Runs one prompt in an installed client, inside FULI's own folder so the run can reach
/// no project and its hooks know not to record it.
pub struct ClientRunner {
    client_id: String,
    cwd: PathBuf,
    timeout: Duration,
    /// `None`: the client's own default model.
    model: Option<String>,
    opted_in: bool,
}

impl OneShotRunner for ClientRunner {
    fn id(&self) -> String {
        self.client_id.clone()
    }

    fn run_json(&self, prompt: &str, json_schema: &Value) -> Result<String, LlmError> {
        let one_shot = fuli_clients::get(&self.client_id)
            .and_then(|c| c.one_shot())
            .ok_or_else(|| {
                LlmError::Unavailable(format!("{} cannot answer a single prompt", self.client_id))
            })?;
        std::fs::create_dir_all(&self.cwd).map_err(|e| LlmError::Unavailable(e.to_string()))?;
        one_shot
            .one_shot_json(&OneShotRequest {
                prompt: prompt.to_string(),
                json_schema: json_schema.clone(),
                timeout: self.timeout,
                model: self.model.clone(),
                cwd: self.cwd.clone(),
                opted_in: self.opted_in,
            })
            .map(|out| out.text)
            .map_err(sort_client_error)
    }
}

/// Sorts a client's failure the way tidying retries it: trouble with this one batch (it
/// ran too long, answered without what was asked, the prompt was too long to pass on,
/// or it reported a failure that is not about logging in, a limit, a busy service or its
/// own call timing out) is tried again with fewer turns; anything else means the client
/// cannot be used right now.
fn sort_client_error(err: ClientError) -> LlmError {
    match err {
        ClientError::Timeout { .. } => LlmError::Timeout,
        ClientError::BadOutput(what) => LlmError::BadOutput(what),
        ClientError::Reported(said) => fuli_llm::client_reported(&said),
        ClientError::PromptTooLong { .. } => LlmError::Http {
            status: 413,
            body_snippet: err.to_string(),
        },
        ClientError::NeedsLogin { .. } => LlmError::Auth,
        other => LlmError::Unavailable(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn installed(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_configured_address_wins_then_codex_then_claude_code() {
        let store = Store::open_in_memory().unwrap();
        let both = installed(&["claude-code", "codex", "antigravity"]);
        assert_eq!(
            choose(&store, &both).unwrap(),
            SourceChoice::Client("codex".into())
        );
        assert_eq!(
            choose(&store, &installed(&["claude-code"])).unwrap(),
            SourceChoice::Client("claude-code".into())
        );
        store
            .set_setting(settings::TIDY_CLIENT, "claude-code")
            .unwrap();
        assert_eq!(
            choose(&store, &both).unwrap(),
            SourceChoice::Client("claude-code".into())
        );
        store
            .set_setting(settings::MODEL_BASE_URL, "http://127.0.0.1:9/v1")
            .unwrap();
        store.set_setting(settings::MODEL_NAME, "small").unwrap();
        assert_eq!(choose(&store, &both).unwrap(), SourceChoice::ApiKey);
        let picked = build(&store, Path::new("unused"), &SourceChoice::ApiKey)
            .unwrap()
            .unwrap();
        assert_eq!(picked.kind, ModelSourceKind::ApiKey);
    }

    #[test]
    fn a_client_tidies_with_its_own_default_model_unless_the_person_picked_one() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(client_model(&store).unwrap(), None);
        store.set_setting(TIDY_CLIENT_MODEL, "  ").unwrap();
        assert_eq!(client_model(&store).unwrap(), None);
        store.set_setting(TIDY_CLIENT_MODEL, "small-model").unwrap();
        assert_eq!(
            client_model(&store).unwrap().as_deref(),
            Some("small-model")
        );
    }

    #[test]
    fn a_client_failure_about_one_batch_is_told_apart_from_a_client_that_cannot_run() {
        assert_eq!(
            sort_client_error(ClientError::Timeout { secs: 120 }),
            LlmError::Timeout
        );
        assert!(matches!(
            sort_client_error(ClientError::BadOutput("no structured output".into())),
            LlmError::BadOutput(_)
        ));
        assert!(matches!(
            sort_client_error(ClientError::PromptTooLong { len: 40_000 }),
            LlmError::Http { status: 413, .. }
        ));
        assert_eq!(
            sort_client_error(ClientError::NeedsLogin {
                client: "codex".into()
            }),
            LlmError::Auth
        );
        assert!(matches!(
            sort_client_error(ClientError::NotInstalled {
                program: "codex".into()
            }),
            LlmError::Unavailable(_)
        ));
    }

    #[test]
    fn a_failure_the_client_reports_itself_is_sorted_by_what_it_says() {
        for said in [
            "quota",
            "Credit balance is too low",
            "Rate limit reached",
            "API Error: Request timed out.",
            "API Error: 529 Overloaded",
        ] {
            let error = sort_client_error(ClientError::Reported(said.into()));
            assert!(matches!(error, LlmError::Unavailable(_)), "{error:?}");
            assert!(
                fuli_llm::is_source_trouble(&error),
                "{said}: the source is waited for, no project spends its tries"
            );
        }
        let too_long = sort_client_error(ClientError::Reported("Prompt is too long".into()));
        assert!(
            matches!(too_long, LlmError::Http { status: 413, .. }),
            "{too_long:?}"
        );
        let filtered = sort_client_error(ClientError::Reported(
            "the request was blocked by the content filter".into(),
        ));
        assert!(
            matches!(filtered, LlmError::Http { status: 400, .. }),
            "{filtered:?}"
        );
        for batch_trouble in [too_long, filtered, sort_client_error(timeout())] {
            assert!(!fuli_llm::is_source_trouble(&batch_trouble));
        }
    }

    fn timeout() -> ClientError {
        ClientError::Timeout { secs: 300 }
    }

    #[test]
    fn a_client_that_needs_permission_is_used_only_after_it_was_given() {
        let store = Store::open_in_memory().unwrap();
        let only = installed(&["antigravity"]);
        assert_eq!(
            choose(&store, &only).unwrap(),
            SourceChoice::None {
                reason: NoSourceReason::NoUsableClient
            }
        );
        store
            .set_setting("tidy.opt_in.antigravity", "true")
            .unwrap();
        assert_eq!(
            choose(&store, &only).unwrap(),
            SourceChoice::Client("antigravity".into())
        );
        store
            .set_setting(settings::TIDY_ALLOW_CLIENTS, "false")
            .unwrap();
        assert_eq!(
            choose(&store, &only).unwrap(),
            SourceChoice::None {
                reason: NoSourceReason::ClientsNotAllowed
            }
        );
        assert_eq!(
            choose(&store, &[]).unwrap(),
            SourceChoice::None {
                reason: NoSourceReason::NothingConfigured
            }
        );
    }
}
