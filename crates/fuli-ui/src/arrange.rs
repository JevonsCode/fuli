//! Drag to arrange: drop a Bot on another Bot to merge, between Bots to reorder,
//! and drop a knowledge item on a knowledge base to move it.

use fuli_ui_kit::drag_chip;
use gpui_kit::{Context, IntoElement, Render, Window};

/// A FULI Bot row being dragged.
#[derive(Debug, Clone)]
pub struct DraggedBot {
    pub id: String,
    pub name: String,
}

/// A knowledge item being dragged.
#[derive(Debug, Clone)]
pub struct DraggedKbItem {
    pub id: String,
    pub title: String,
    pub kb_id: String,
}

/// The chip that follows the pointer.
pub struct DragChip {
    label: String,
    avatar: bool,
}

impl DragChip {
    pub fn bot(name: &str) -> Self {
        Self {
            label: name.to_string(),
            avatar: true,
        }
    }

    pub fn item(title: &str) -> Self {
        Self {
            label: title.to_string(),
            avatar: false,
        }
    }
}

impl Render for DragChip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let avatar = self.avatar.then_some(self.label.as_str());
        drag_chip(self.label.clone(), avatar)
    }
}

/// Where over a Bot row the pointer is: the top and bottom edges insert, the middle merges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotDrop {
    Before,
    Merge,
    After,
}

impl BotDrop {
    /// `rel` = pointer height inside the row, 0.0 (top) to 1.0 (bottom).
    pub fn at(rel: f32) -> Self {
        if rel < 0.28 {
            Self::Before
        } else if rel > 0.72 {
            Self::After
        } else {
            Self::Merge
        }
    }
}

/// The Bot list after moving `dragged` next to `target`. `None` if nothing would change.
pub fn reordered(
    ids: &[String],
    dragged: &str,
    target: &str,
    zone: BotDrop,
) -> Option<Vec<String>> {
    if dragged == target || zone == BotDrop::Merge {
        return None;
    }
    let mut out: Vec<String> = ids.iter().filter(|i| *i != dragged).cloned().collect();
    let at = out.iter().position(|i| i == target)?;
    let at = if zone == BotDrop::After { at + 1 } else { at };
    out.insert(at, dragged.to_string());
    (out != ids).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn edges_insert_and_middle_merges() {
        assert_eq!(BotDrop::at(0.05), BotDrop::Before);
        assert_eq!(BotDrop::at(0.5), BotDrop::Merge);
        assert_eq!(BotDrop::at(0.95), BotDrop::After);
    }

    #[test]
    fn reorder_moves_the_dragged_bot_next_to_the_target() {
        let ids = v(&["a", "b", "c", "d"]);
        assert_eq!(
            reordered(&ids, "a", "c", BotDrop::After),
            Some(v(&["b", "c", "a", "d"]))
        );
        assert_eq!(
            reordered(&ids, "d", "a", BotDrop::Before),
            Some(v(&["d", "a", "b", "c"]))
        );
        assert_eq!(
            reordered(&ids, "c", "b", BotDrop::Before),
            Some(v(&["a", "c", "b", "d"]))
        );
    }

    #[test]
    fn no_change_merge_or_self_drop_gives_none() {
        let ids = v(&["a", "b", "c"]);
        assert_eq!(reordered(&ids, "a", "b", BotDrop::Before), None);
        assert_eq!(reordered(&ids, "b", "a", BotDrop::After), None);
        assert_eq!(reordered(&ids, "a", "b", BotDrop::Merge), None);
        assert_eq!(reordered(&ids, "a", "a", BotDrop::After), None);
        assert_eq!(reordered(&ids, "a", "zz", BotDrop::After), None);
    }
}
