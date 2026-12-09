//! The six tools a bot (or the window, or the command line) can call. Defined here, away
//! from the database, so the `fuli` command can list them without the daemon running.
//! Descriptions are short on purpose: every client pays for them on every session.

use serde_json::{Value, json};

pub const TOOL_START: &str = "fuli_start";
pub const TOOL_RECALL: &str = "fuli_recall";
pub const TOOL_SAVE: &str = "fuli_save";
pub const TOOL_BOARD: &str = "fuli_board";
pub const TOOL_MESSAGE: &str = "fuli_message";
pub const TOOL_MANAGE: &str = "fuli_manage";

/// Who is calling a tool. Travels as `IpcRequest::Tool::source`.
pub const SOURCE_MCP: &str = "mcp";
pub const SOURCE_UI: &str = "ui";
pub const SOURCE_CLI: &str = "cli";

#[derive(Debug, Clone, PartialEq)]
pub struct ToolDef {
    pub name: &'static str,
    pub description: &'static str,
    pub input_schema: Value,
}

fn object(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false
    })
}

/// Shared by the tools that write into a project.
const PROJECT: &str = "Name or id; default this folder's.";

/// Every tool, in the order clients list them.
pub fn tool_defs() -> Vec<ToolDef> {
    // An empty description is left out: every client pays for each byte of this list.
    let described = |mut field: Value, description: &str| {
        if !description.is_empty() {
            field["description"] = json!(description);
        }
        field
    };
    let text = |description: &str| described(json!({"type": "string"}), description);
    let choice = |values: &[&str], description: &str| {
        described(json!({"type": "string", "enum": values}), description)
    };
    vec![
        ToolDef {
            name: TOOL_START,
            description: "Call once when a task starts. Returns who you are here, the project, the person's hard rules and habits, recent work and unread messages.",
            input_schema: object(
                json!({
                    "task": text("What the person asked, in one line."),
                    "work_item_id": text("Resume this board row; returns its last checkpoint."),
                    "bot": text("Only when the person addressed a bot by name."),
                    "folder": text("Your working folder (full path), when FULI cannot tell it."),
                }),
                &["task"],
            ),
        },
        ToolDef {
            name: TOOL_RECALL,
            description: "Look something up in memory before asking the person or guessing. Returns small pieces and says which words it did not find. Put key words in both languages in one query (发版 release).",
            input_schema: object(
                json!({
                    "query": text("Keywords or a short question."),
                    "kinds": {
                        "type": "array",
                        "items": {"type": "string", "enum": ["knowledge", "habit", "bot_memory", "workflow", "episode", "source_doc"]},
                        "description": "Default: knowledge, habits, your own notes, workflows. Name `episode` to search raw past conversation."
                    },
                    "id": text("Read one piece in full by its id."),
                    "limit": {"type": "integer", "minimum": 1, "maximum": 30},
                }),
                &[],
            ),
        },
        ToolDef {
            name: TOOL_SAVE,
            description: "Keep something for later work. `note` goes to your own notes at once. `knowledge`, `habit` and `workflow` become shared memory: applied when the person said it outright, otherwise they wait for the person.",
            input_schema: object(
                json!({
                    "kind": choice(&["note", "knowledge", "habit", "workflow"], ""),
                    "title": text("Short. For a habit: a stable topic key like reply.style."),
                    "body": text("One small, self-contained piece."),
                    "quote": text("The person's exact words this rests on, if any."),
                    "knowledge_kind": choice(&["fact", "runbook", "experience", "decision"], ""),
                    "habit_class": choice(&["hard_rule", "preference"], ""),
                    "steps": {"type": "array", "items": {"type": "string"}, "description": "For a workflow."},
                    "scope": choice(&["project", "global"], "Default project."),
                    "project": text(PROJECT),
                    "id": text("Rewrite one of your own notes."),
                }),
                &["kind", "title", "body"],
            ),
        },
        ToolDef {
            name: TOOL_BOARD,
            description: "The progress board: one row per piece of work. Open a row when real work starts, checkpoint when you stop or hand over, mark what needs the person's decision.",
            input_schema: object(
                json!({
                    "action": choice(&["list", "open", "update", "checkpoint", "done"], ""),
                    "work_item_id": text("Required except for list and open."),
                    "title": text(""),
                    "status": choice(&["doing", "waiting_you", "paused", "done"], ""),
                    "state": text("Where the work stands, in a sentence or two."),
                    "next_steps": text(""),
                    "needs_decision": text("What the person has to decide; empty clears it."),
                    "summary": text("For checkpoint: what was done and what is left."),
                    "decisions": text("For checkpoint: what was decided."),
                    "project": text(PROJECT),
                    "all_projects": {"type": "boolean", "description": "For list: all projects."},
                    "full": {"type": "boolean"},
                }),
                &["action"],
            ),
        },
        ToolDef {
            name: TOOL_MESSAGE,
            description: "Talk to another bot. `send` leaves a message (and wakes the bot when `wake` is true); `inbox` reads yours; `reply` answers one; `wait` blocks briefly for an answer.",
            input_schema: object(
                json!({
                    "action": choice(&["send", "inbox", "reply", "wait"], ""),
                    "to": text("Bot name, for send."),
                    "body": text(""),
                    "kind": choice(&["ask", "notice"], "Default ask."),
                    "message_id": text("For reply and wait."),
                    "wake": {"type": "boolean", "description": "Start the other bot now if it is not running."},
                }),
                &["action"],
            ),
        },
        ToolDef {
            name: TOOL_MANAGE,
            description: "Everything else in FULI (projects, bots, what waits for the person, knowledge, habits, a summary of past work, call log, tidying, settings). Call with action `help` to list actions; `help` with `args.action` explains one.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": text("For example proposal.list, knowledge.forget, bot.create."),
                    "args": {"type": "object"},
                },
                "required": ["action"],
                "additionalProperties": false
            }),
        },
    ]
}

pub fn is_known_tool(name: &str) -> bool {
    tool_defs().iter().any(|def| def.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_are_exactly_six_tools_and_each_schema_is_a_closed_object() {
        let defs = tool_defs();
        let names: Vec<&str> = defs.iter().map(|d| d.name).collect();
        assert_eq!(
            names,
            [
                TOOL_START,
                TOOL_RECALL,
                TOOL_SAVE,
                TOOL_BOARD,
                TOOL_MESSAGE,
                TOOL_MANAGE
            ]
        );
        for def in &defs {
            assert_eq!(def.input_schema["type"], "object", "{}", def.name);
            assert_eq!(
                def.input_schema["additionalProperties"], false,
                "{}",
                def.name
            );
            for required in def.input_schema["required"].as_array().unwrap() {
                let field = required.as_str().unwrap();
                assert!(
                    def.input_schema["properties"].get(field).is_some(),
                    "{} requires an undeclared field {field}",
                    def.name
                );
            }
        }
        assert!(is_known_tool("fuli_recall"));
        assert!(!is_known_tool("fuli_delete_everything"));
    }

    #[test]
    fn a_bot_can_name_the_project_it_saves_into_or_works_on() {
        // The service already reads `project`; a closed schema must let a bot send it.
        for def in tool_defs()
            .iter()
            .filter(|d| [TOOL_SAVE, TOOL_BOARD].contains(&d.name))
        {
            assert!(
                def.input_schema["properties"].get("project").is_some(),
                "{}",
                def.name
            );
        }
        let board = tool_defs()
            .into_iter()
            .find(|d| d.name == TOOL_BOARD)
            .unwrap();
        assert!(board.input_schema["properties"].get("decisions").is_some());
        // fuli_start's cut note points at a list with `full`: a bot must be able to send it.
        assert!(board.input_schema["properties"].get("full").is_some());
    }

    #[test]
    fn an_empty_description_is_left_out() {
        let save = tool_defs()
            .into_iter()
            .find(|d| d.name == TOOL_SAVE)
            .unwrap();
        assert!(
            save.input_schema["properties"]["kind"]
                .get("description")
                .is_none()
        );
    }

    #[test]
    fn the_whole_tool_list_stays_small() {
        // Every session of every client carries this text. Keep it under about 1k tokens.
        let listed: usize = tool_defs()
            .iter()
            .map(|d| d.description.len() + d.input_schema.to_string().len() + d.name.len())
            .sum();
        assert!(listed < 4600, "tool list is {listed} bytes");
    }
}
