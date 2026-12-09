//! What every tidying test needs: a scripted model, a way to record a turn and run one
//! project's tidying. Synthetic data only.

#![allow(dead_code)]

use std::cell::RefCell;

use serde_json::{Value, json};

use fuli_domain::{EpisodeOrigin, ModelSourceKind};
use fuli_llm::{DecisionModel, DecisionRequest, DecisionResponse, LlmError};
use fuli_store::{EpisodeStart, Store};
use fuli_tidy::{TidySettings, tidy_project};

/// Answers with a fixed JSON value and remembers what it was shown.
pub struct Scripted {
    pub answer: Result<Value, LlmError>,
    pub shown: RefCell<Vec<String>>,
}

impl Scripted {
    pub fn answering(ops: Value) -> Self {
        Self {
            answer: Ok(json!({ "ops": ops })),
            shown: RefCell::new(Vec::new()),
        }
    }
}

impl DecisionModel for Scripted {
    fn name(&self) -> String {
        "scripted".into()
    }

    fn decide(&self, req: &DecisionRequest) -> Result<DecisionResponse, LlmError> {
        self.shown.borrow_mut().push(req.user.clone());
        self.answer.clone().map(|json| DecisionResponse {
            json,
            model: "small-model".into(),
            tokens_in: 800,
            tokens_out: 90,
        })
    }
}

pub fn turn(store: &Store, session: &str, project: Option<&str>, prompt: &str, reply: &str) {
    store
        .begin_episode(&EpisodeStart {
            client_id: "claude-code".into(),
            session_id: session.into(),
            project_id: project.map(str::to_string),
            prompt: prompt.into(),
            origin: EpisodeOrigin::User,
            ..Default::default()
        })
        .unwrap();
    store
        .finish_episode("claude-code", session, reply, &[], None)
        .unwrap();
}

pub fn run(store: &Store, model: &Scripted, project: Option<&str>) -> fuli_tidy::TidyOutcome {
    tidy_project(
        store,
        model,
        ModelSourceKind::ApiKey,
        project,
        &TidySettings::default(),
    )
    .unwrap()
    .expect("something was waiting")
}

pub const HABIT: &str = "发版前一定要先跑端到端测试，以后都这样。";

pub fn stated_habit() -> Value {
    json!({
        "op": "add_habit", "scope": "project", "habit_class": "preference",
        "habit_key": "release.checks", "body": "发版前先跑端到端测试",
        "spans": ["S1"], "excerpt": "发版前一定要先跑端到端测试", "basis": "stated", "reason": "你明确说过",
    })
}
