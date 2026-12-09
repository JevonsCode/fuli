//! What a woken bot may do, from its [`BotPermissions`].
//!
//! Two layers, both narrower than or equal to `fuli_clients::policy`:
//! - the launch switch: a `read_only` bot starts without write access, every other bot with
//!   it, so the client's own driver applies `permission_policy` (looking is fine, edits in the
//!   folder go ahead, changes in a read-only run are refused);
//! - the asks that policy leaves to "the person": nobody is watching a woken bot, so each is
//!   answered here. Only tool kinds (or named tools) listed in `wake_tools` are allowed, and
//!   only once; everything else, every question and every edit outside the folder is refused.
//!   With an empty `wake_tools` every such ask is refused: the policy's own default for "ask
//!   the person" when there is no person.
//!
//! One exception: FULI's own tools are always allowed. They are how a woken bot reads its
//! inbox, looks things up and answers, and FULI checks the bot's rights inside each call (a
//! read-only bot cannot write through them), so allowing the call hands the bot nothing its
//! FULI permissions do not already give it.

use fuli_clients::live::{Answer, Ask, AskSubject, BlockReason, OptionKind};
use fuli_clients::policy::ToolKind;
use fuli_clients::setup_plan::MCP_SERVER_KEY;
use fuli_domain::BotPermissions;

/// The answers a woken bot's client gets, decided without a person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WakePolicy {
    allow_write: bool,
    kinds: Vec<ToolKind>,
    /// Named tools (MCP tools and the like), folded by [`tool_key`].
    tools: Vec<String>,
}

impl WakePolicy {
    pub fn from_permissions(p: &BotPermissions) -> Self {
        let mut kinds = Vec::new();
        let mut tools = Vec::new();
        for entry in p
            .wake_tools
            .iter()
            .map(|t| t.trim())
            .filter(|t| !t.is_empty())
        {
            match kind_named(entry) {
                Some(kind) if !kinds.contains(&kind) => kinds.push(kind),
                Some(_) => {}
                None => tools.push(tool_key(entry)),
            }
        }
        Self {
            allow_write: !p.read_only,
            kinds,
            tools,
        }
    }

    /// `LaunchRequest::allow_write` for this bot.
    pub fn allow_write(&self) -> bool {
        self.allow_write
    }

    /// Whether this ask may go ahead.
    pub fn allows(&self, ask: &Ask) -> bool {
        if ask.reason != BlockReason::Permission {
            return false;
        }
        match &ask.subject {
            AskSubject::RunCommand { .. } => self.allows_kind(ToolKind::Execute),
            AskSubject::Action { tool, .. } => self.allows_kind(*tool),
            AskSubject::UseTool { name } => {
                is_fulis_own(name)
                    || self.tools.contains(&tool_key(name))
                    || self.kinds.contains(&ToolKind::Other)
            }
            // Its own folder is where it works; outside it, nobody approved anything.
            AskSubject::EditOutsideProject | AskSubject::Question => false,
        }
    }

    fn allows_kind(&self, kind: ToolKind) -> bool {
        let changes = matches!(
            kind,
            ToolKind::Edit | ToolKind::Delete | ToolKind::Move | ToolKind::Execute
        );
        self.kinds.contains(&kind) && (self.allow_write || !changes)
    }

    /// The reply sent back to the client. An allowed step is allowed once, never "always" or
    /// "for this session": that would let the client skip later asks this policy decides.
    pub fn answer(&self, ask: &Ask) -> Answer {
        let pick = |kind: OptionKind, allow: bool| {
            ask.options
                .iter()
                .find(|o| o.kind == kind && o.allow == allow)
                .map(|o| Answer::Choose(o.id.clone()))
        };
        let picked = if self.allows(ask) {
            pick(OptionKind::AllowOnce, true)
        } else {
            pick(OptionKind::RejectOnce, false)
        };
        picked.unwrap_or(Answer::Cancel)
    }
}

/// A `wake_tools` entry that names a tool kind (`execute`, `edit`, `fetch`…).
fn kind_named(entry: &str) -> Option<ToolKind> {
    let kind = ToolKind::parse(entry);
    (kind != ToolKind::Other || entry.eq_ignore_ascii_case("other")).then_some(kind)
}

/// A tool of the FULI server this build installs into clients (`fuli_recall`,
/// `fuli_message`…). The server name is part of the match, so another server cannot pass
/// by naming a tool `fuli_something`.
fn is_fulis_own(name: &str) -> bool {
    tool_key(name).starts_with(&format!("{MCP_SERVER_KEY} · fuli_"))
}

/// One spelling for a named tool: clients report `mcp__server__tool` as `server · tool`.
fn tool_key(name: &str) -> String {
    let name = name.trim();
    name.strip_prefix("mcp__")
        .map(|t| t.replace("__", " · "))
        .unwrap_or_else(|| name.to_string())
        .to_lowercase()
}

#[cfg(test)]
mod tests {
    use fuli_clients::live::AskOption;

    use super::*;

    fn perms(read_only: bool, tools: &[&str]) -> WakePolicy {
        WakePolicy::from_permissions(&BotPermissions {
            read_only,
            wake_tools: tools.iter().map(|t| t.to_string()).collect(),
            ..Default::default()
        })
    }

    fn ask(subject: AskSubject) -> Ask {
        let opt = |id: &str, kind, allow| AskOption {
            id: id.into(),
            kind,
            name: id.into(),
            allow,
        };
        Ask {
            id: "a1".into(),
            reason: if subject == AskSubject::Question {
                BlockReason::Question
            } else {
                BlockReason::Permission
            },
            subject,
            detail: None,
            options: vec![
                opt("always", OptionKind::AllowAlways, true),
                opt("once", OptionKind::AllowOnce, true),
                opt("no", OptionKind::RejectOnce, false),
                opt("never", OptionKind::RejectAlways, false),
            ],
            questions: Vec::new(),
        }
    }

    #[test]
    fn fulis_own_tools_are_allowed_for_every_bot_and_look_alikes_are_not() {
        let tool = |name: &str| AskSubject::UseTool { name: name.into() };
        for policy in [perms(true, &[]), perms(false, &[])] {
            assert!(policy.allows(&ask(tool("mcp__fuli-next__fuli_recall"))));
            assert!(policy.allows(&ask(tool("fuli-next · fuli_message"))));
            assert_eq!(
                policy.answer(&ask(tool("mcp__fuli-next__fuli_message"))),
                Answer::Choose("once".into()),
                "allowed once, never always"
            );
            // Another server, or a tool that only borrows the prefix of the name.
            assert!(!policy.allows(&ask(tool("mcp__other__fuli_recall"))));
            assert!(!policy.allows(&ask(tool("mcp__fuli-next-fake__fuli_recall"))));
            assert!(!policy.allows(&ask(tool("mcp__fuli-next__delete_everything"))));
        }
    }

    fn run(command: &str) -> AskSubject {
        AskSubject::RunCommand {
            command: command.into(),
        }
    }

    fn action(tool: ToolKind) -> AskSubject {
        AskSubject::Action { tool, title: None }
    }

    #[test]
    fn read_only_switches_off_writes_and_everything_else_keeps_them() {
        assert!(!perms(true, &[]).allow_write());
        assert!(perms(false, &[]).allow_write());
    }

    #[test]
    fn with_no_list_every_ask_is_refused_once() {
        let p = perms(false, &[]);
        for subject in [
            run("cargo test"),
            action(ToolKind::Fetch),
            action(ToolKind::Other),
        ] {
            let a = ask(subject);
            assert!(!p.allows(&a));
            assert_eq!(p.answer(&a), Answer::Choose("no".into()));
        }
    }

    #[test]
    fn only_listed_kinds_are_allowed_and_only_once() {
        let p = perms(false, &["Execute", " fetch "]);
        assert_eq!(
            p.answer(&ask(run("cargo test"))),
            Answer::Choose("once".into())
        );
        assert_eq!(
            p.answer(&ask(action(ToolKind::Fetch))),
            Answer::Choose("once".into())
        );
        assert_eq!(
            p.answer(&ask(action(ToolKind::Delete))),
            Answer::Choose("no".into())
        );
    }

    #[test]
    fn a_read_only_bot_never_changes_anything_even_when_listed() {
        let p = perms(true, &["execute", "edit", "fetch"]);
        assert!(!p.allows(&ask(run("cargo test"))));
        assert!(!p.allows(&ask(action(ToolKind::Edit))));
        assert!(p.allows(&ask(action(ToolKind::Fetch))));
    }

    #[test]
    fn named_tools_match_in_either_spelling() {
        let p = perms(false, &["mcp__docs__search"]);
        let named = |name: &str| ask(AskSubject::UseTool { name: name.into() });
        assert!(p.allows(&named("docs · search")));
        assert!(p.allows(&named("mcp__docs__search")));
        assert!(!p.allows(&named("docs · write")));
        assert!(perms(false, &["other"]).allows(&named("anything")));
    }

    #[test]
    fn questions_and_edits_outside_the_folder_are_never_allowed() {
        let p = perms(false, &["other", "edit", "execute"]);
        let q = ask(AskSubject::Question);
        assert!(!p.allows(&q));
        assert_eq!(p.answer(&q), Answer::Choose("no".into()));
        assert!(!p.allows(&ask(AskSubject::EditOutsideProject)));
    }

    #[test]
    fn without_a_matching_option_the_ask_is_cancelled() {
        let p = perms(false, &["execute"]);
        let mut a = ask(run("cargo test"));
        // Only "always" left: allowing it would widen what the policy allows.
        a.options.retain(|o| o.kind == OptionKind::AllowAlways);
        assert_eq!(p.answer(&a), Answer::Cancel);
        a.options.clear();
        assert_eq!(perms(false, &[]).answer(&a), Answer::Cancel);
    }
}
