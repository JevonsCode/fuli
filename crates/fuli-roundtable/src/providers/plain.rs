//! Plain-text output: every line printed is part of the answer. Used as the fallback for
//! clients whose structured mode is not available on this machine.

use super::{Driver, LiveEvent, Out};

#[derive(Debug, Default)]
pub struct PlainText {
    lines: Vec<String>,
}

impl Driver for PlainText {
    fn line(&mut self, line: &str) -> Vec<Out> {
        let line = line.trim_end();
        if line.trim().is_empty() && self.lines.is_empty() {
            return Vec::new();
        }
        self.lines.push(line.to_string());
        vec![
            Out::Event(LiveEvent::Delta(format!("{line}\n"))),
            Out::Event(LiveEvent::Answer(self.lines.join("\n"))),
        ]
    }

    fn uses_stdin(&self) -> bool {
        false
    }
}
