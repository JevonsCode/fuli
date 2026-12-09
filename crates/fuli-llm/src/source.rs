//! Chooses where tidying's model comes from: a configured API key, an
//! installed client, or nothing (with the reason why).

/// The chosen model source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceChoice {
    /// Use the configured OpenAI-compatible endpoint and key.
    ApiKey,
    /// Use the installed client with this id.
    Client(String),
    /// No source can be used right now.
    None { reason: NoSourceReason },
}

/// Why no model source was chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoSourceReason {
    /// No key is configured and no usable client is installed.
    NothingConfigured,
    /// No key is configured and a usable client exists, but clients are not allowed.
    ClientsNotAllowed,
    /// Clients are allowed and some are installed, but none can be used.
    NoUsableClient,
}

/// One installed-or-not client as seen by the caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientCandidate {
    pub id: String,
    pub installed: bool,
    /// The client can run one headless session that answers in JSON.
    pub one_shot_json: bool,
    /// The person must turn this client on before tidying may use it.
    pub needs_opt_in: bool,
    pub opted_in: bool,
}

impl ClientCandidate {
    /// Installed, can answer one-shot JSON, and opted in when that is required.
    pub fn is_usable(&self) -> bool {
        self.installed && self.one_shot_json && (!self.needs_opt_in || self.opted_in)
    }
}

/// Everything the choice depends on.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SourceInputs {
    pub api_key_configured: bool,
    /// Candidates in the order they should be tried.
    pub clients: Vec<ClientCandidate>,
    pub preferred_client: Option<String>,
    pub allow_clients: bool,
}

/// Picks the source: a configured key wins; otherwise, when clients are
/// allowed, the preferred client if usable, else the first usable candidate
/// in the order given.
pub fn pick_source(inputs: &SourceInputs) -> SourceChoice {
    if inputs.api_key_configured {
        return SourceChoice::ApiKey;
    }
    let any_usable = inputs.clients.iter().any(ClientCandidate::is_usable);
    if !inputs.allow_clients {
        let reason = if any_usable {
            NoSourceReason::ClientsNotAllowed
        } else {
            NoSourceReason::NothingConfigured
        };
        return SourceChoice::None { reason };
    }
    let preferred = inputs
        .preferred_client
        .as_deref()
        .and_then(|id| inputs.clients.iter().find(|c| c.id == id && c.is_usable()));
    if let Some(client) = preferred.or_else(|| inputs.clients.iter().find(|c| c.is_usable())) {
        return SourceChoice::Client(client.id.clone());
    }
    let reason = if inputs.clients.iter().any(|c| c.installed) {
        NoSourceReason::NoUsableClient
    } else {
        NoSourceReason::NothingConfigured
    };
    SourceChoice::None { reason }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usable(id: &str) -> ClientCandidate {
        ClientCandidate {
            id: id.to_string(),
            installed: true,
            one_shot_json: true,
            needs_opt_in: false,
            opted_in: false,
        }
    }

    fn inputs(
        key: bool,
        allow: bool,
        preferred: Option<&str>,
        clients: Vec<ClientCandidate>,
    ) -> SourceInputs {
        SourceInputs {
            api_key_configured: key,
            clients,
            preferred_client: preferred.map(str::to_string),
            allow_clients: allow,
        }
    }

    fn client(id: &str) -> SourceChoice {
        SourceChoice::Client(id.to_string())
    }

    fn none(reason: NoSourceReason) -> SourceChoice {
        SourceChoice::None { reason }
    }

    #[test]
    fn a_client_is_usable_only_when_installed_json_capable_and_opted_in_if_required() {
        let base = usable("a");
        assert!(base.is_usable());
        assert!(
            !ClientCandidate {
                installed: false,
                ..base.clone()
            }
            .is_usable()
        );
        assert!(
            !ClientCandidate {
                one_shot_json: false,
                ..base.clone()
            }
            .is_usable()
        );
        assert!(
            !ClientCandidate {
                needs_opt_in: true,
                ..base.clone()
            }
            .is_usable()
        );
        assert!(
            ClientCandidate {
                needs_opt_in: true,
                opted_in: true,
                ..base
            }
            .is_usable()
        );
    }

    #[test]
    fn source_choice_follows_the_ordering_table() {
        let not_installed = ClientCandidate {
            installed: false,
            ..usable("gone")
        };
        let not_opted_in = ClientCandidate {
            needs_opt_in: true,
            ..usable("shy")
        };
        let no_json = ClientCandidate {
            one_shot_json: false,
            ..usable("chatty")
        };
        let cases: Vec<(&str, SourceInputs, SourceChoice)> = vec![
            (
                "a configured key wins over every client",
                inputs(true, true, Some("a"), vec![usable("a")]),
                SourceChoice::ApiKey,
            ),
            (
                "a configured key wins even when clients are not allowed",
                inputs(true, false, None, vec![]),
                SourceChoice::ApiKey,
            ),
            (
                "the preferred client is used when usable",
                inputs(false, true, Some("b"), vec![usable("a"), usable("b")]),
                client("b"),
            ),
            (
                "an unusable preferred client falls back to the first usable one",
                inputs(
                    false,
                    true,
                    Some("shy"),
                    vec![not_opted_in.clone(), usable("a"), usable("b")],
                ),
                client("a"),
            ),
            (
                "an unknown preferred client falls back to the first usable one",
                inputs(false, true, Some("missing"), vec![usable("a")]),
                client("a"),
            ),
            (
                "without a preference the first usable candidate in order wins",
                inputs(
                    false,
                    true,
                    None,
                    vec![
                        not_installed.clone(),
                        no_json.clone(),
                        usable("c"),
                        usable("d"),
                    ],
                ),
                client("c"),
            ),
            (
                "an opted-in client that needs opt-in is usable",
                inputs(
                    false,
                    true,
                    None,
                    vec![ClientCandidate {
                        opted_in: true,
                        ..not_opted_in.clone()
                    }],
                ),
                client("shy"),
            ),
            (
                "usable clients are ignored when clients are not allowed",
                inputs(false, false, Some("a"), vec![usable("a")]),
                none(NoSourceReason::ClientsNotAllowed),
            ),
            (
                "nothing installed and clients not allowed is nothing configured",
                inputs(false, false, None, vec![not_installed.clone()]),
                none(NoSourceReason::NothingConfigured),
            ),
            (
                "installed but unusable clients mean no usable client",
                inputs(false, true, None, vec![not_opted_in, no_json]),
                none(NoSourceReason::NoUsableClient),
            ),
            (
                "no key and no installed client is nothing configured",
                inputs(false, true, None, vec![not_installed]),
                none(NoSourceReason::NothingConfigured),
            ),
            (
                "no key and no candidates at all is nothing configured",
                SourceInputs::default(),
                none(NoSourceReason::NothingConfigured),
            ),
        ];
        for (sentence, input, expected) in cases {
            assert_eq!(pick_source(&input), expected, "{sentence}");
        }
    }
}
