//! The shape of the model's answer: a list of operations on memory, each citing the
//! numbered pieces it rests on. One flat object per operation with every field present,
//! because strict JSON-schema modes accept nothing looser.

use serde::Deserialize;
use serde_json::{Value, json};

use fuli_domain::ProposalOp;

/// What the model may ask for. Promoting a habit to global is found by code (the same
/// habit active in several projects), never by the model.
pub const MODEL_OPS: [ProposalOp; 6] = [
    ProposalOp::AddKnowledge,
    ProposalOp::UpdateKnowledge,
    ProposalOp::RetireKnowledge,
    ProposalOp::AddHabit,
    ProposalOp::AddWorkflow,
    ProposalOp::FlagConflict,
];

/// One operation exactly as the model wrote it, before any check. Missing fields read
/// as empty so a sloppy answer is judged field by field instead of thrown away whole.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct RawOp {
    pub op: String,
    /// `project` or `global`.
    pub scope: String,
    /// Id of the known memory an update, retire or conflict is about.
    pub target_id: String,
    /// The other side of a conflict, when it is also a known memory.
    pub other_id: String,
    /// Knowledge kind: fact, runbook, experience, decision.
    pub kind: String,
    pub title: String,
    /// The knowledge text, the habit itself, a workflow's summary, or a conflict note.
    pub body: String,
    pub aliases: Vec<String>,
    pub habit_class: String,
    pub habit_aspect: String,
    pub habit_key: String,
    /// When the habit applies, in plain words; empty = always.
    pub occasion: String,
    pub steps: Vec<String>,
    /// Numbers of the pieces this rests on (`S3`).
    pub spans: Vec<String>,
    /// A few words copied from one cited piece, to show which sentence carries it.
    pub excerpt: String,
    /// stated, repeated or inferred.
    pub basis: String,
    /// Why, in one plain sentence for the person.
    pub reason: String,
}

/// The JSON schema of the whole answer.
pub fn answer_schema() -> Value {
    let text = || json!({"type": "string"});
    let list = || json!({"type": "array", "items": {"type": "string"}});
    let op_names: Vec<&str> = MODEL_OPS.iter().map(|op| op.as_str()).collect();
    let fields = [
        ("op", json!({"type": "string", "enum": op_names})),
        (
            "scope",
            json!({"type": "string", "enum": ["project", "global"]}),
        ),
        ("target_id", text()),
        ("other_id", text()),
        (
            "kind",
            json!({"type": "string", "enum": ["", "fact", "runbook", "experience", "decision"]}),
        ),
        ("title", text()),
        ("body", text()),
        ("aliases", list()),
        (
            "habit_class",
            json!({"type": "string", "enum": ["", "hard_rule", "preference"]}),
        ),
        (
            "habit_aspect",
            json!({"type": "string", "enum": ["", "hard_rule", "taste", "personality", "judgment"]}),
        ),
        ("habit_key", text()),
        ("occasion", text()),
        ("steps", list()),
        ("spans", list()),
        ("excerpt", text()),
        (
            "basis",
            json!({"type": "string", "enum": ["stated", "repeated", "inferred"]}),
        ),
        ("reason", text()),
    ];
    let required: Vec<&str> = fields.iter().map(|(name, _)| *name).collect();
    let properties: serde_json::Map<String, Value> = fields
        .into_iter()
        .map(|(name, shape)| (name.to_string(), shape))
        .collect();
    json!({
        "type": "object",
        "properties": {
            "ops": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": properties,
                    "required": required,
                    "additionalProperties": false
                }
            }
        },
        "required": ["ops"],
        "additionalProperties": false
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_schema_names_every_field_of_a_raw_op_and_requires_all_of_them() {
        let schema = answer_schema();
        let item = &schema["properties"]["ops"]["items"];
        let required: Vec<&str> = item["required"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        // An op filled from the schema's own field names must read back with nothing lost.
        let mut filled = serde_json::Map::new();
        for name in &required {
            let shape = &item["properties"][*name];
            let value = if shape["type"] == "array" {
                json!(["x"])
            } else {
                json!("x")
            };
            filled.insert((*name).to_string(), value);
        }
        let raw: RawOp = serde_json::from_value(Value::Object(filled)).unwrap();
        assert_eq!(raw.op, "x");
        assert_eq!(raw.reason, "x");
        assert_eq!(raw.spans, vec!["x"]);
        assert_eq!(required.len(), 17);
        assert_eq!(item["additionalProperties"], false);
        assert_eq!(
            item["properties"].as_object().unwrap().len(),
            required.len()
        );
    }

    #[test]
    fn the_model_is_never_offered_promotion_to_global() {
        let schema = answer_schema();
        let ops = schema["properties"]["ops"]["items"]["properties"]["op"]["enum"]
            .as_array()
            .unwrap()
            .clone();
        assert!(!ops.contains(&json!("promote_habit")));
        assert!(ops.contains(&json!("add_knowledge")));
    }

    #[test]
    fn an_older_answer_with_kinds_of_work_still_reads() {
        let raw: RawOp = serde_json::from_value(
            json!({"op": "add_habit", "work_kinds": ["prd"], "occasion": "写需求时"}),
        )
        .unwrap();
        assert_eq!(raw.occasion, "写需求时");
    }

    #[test]
    fn a_sloppy_op_reads_with_empty_fields_instead_of_failing() {
        let raw: RawOp =
            serde_json::from_value(json!({"op": "add_knowledge", "title": "t"})).unwrap();
        assert_eq!(raw.title, "t");
        assert!(raw.spans.is_empty());
        assert!(raw.body.is_empty());
    }
}
