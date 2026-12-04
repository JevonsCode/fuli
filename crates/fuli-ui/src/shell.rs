//! What pages tell the window frame: show a toast, go to another page, the service is
//! gone. One small shared entity the frame observes, so pages never reach into it.

use std::rc::Rc;
use std::time::Duration;

use fuli_ui_kit::{Tone, overlays::TOAST_DURATION};
use gpui_kit::{App, Context, SharedString, Window};

use crate::pages::Page;

/// Takes back what a toast reports.
pub type UndoFn = Rc<dyn Fn(&mut Window, &mut App)>;

pub struct Toast {
    /// Rises with every toast so an old timer never closes a newer one.
    pub seq: u64,
    pub text: SharedString,
    pub tone: Tone,
    pub undo: Option<UndoFn>,
}

#[derive(Default)]
pub struct Shell {
    pub toast: Option<Toast>,
    seq: u64,
    /// The service did not answer; the frame shows the offline page until a retry works.
    pub offline: bool,
    /// A page asked to show another page.
    pub goto: Option<Page>,
    /// Something changed that the navigation counts depend on.
    pub counts_stale: bool,
}

impl Shell {
    pub fn toast(
        &mut self,
        text: impl Into<SharedString>,
        tone: Tone,
        undo: Option<UndoFn>,
        cx: &mut Context<Self>,
    ) {
        self.seq += 1;
        let seq = self.seq;
        self.toast = Some(Toast {
            seq,
            text: text.into(),
            tone,
            undo,
        });
        self.counts_stale = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(TOAST_DURATION + Duration::from_millis(200))
                .await;
            let _ = this.update(cx, |shell, cx| {
                if shell.toast.as_ref().is_some_and(|t| t.seq == seq) {
                    shell.toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn clear_toast(&mut self, cx: &mut Context<Self>) {
        self.toast = None;
        cx.notify();
    }

    pub fn set_offline(&mut self, offline: bool, cx: &mut Context<Self>) {
        if self.offline != offline {
            self.offline = offline;
            cx.notify();
        }
    }

    pub fn goto(&mut self, page: Page, cx: &mut Context<Self>) {
        self.goto = Some(page);
        cx.notify();
    }
}
