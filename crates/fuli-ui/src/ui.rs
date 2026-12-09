//! What every page is handed: the service, the language, and the shared frame state,
//! plus the one way to run a service call off the UI thread and bring its answer back.

use std::rc::Rc;

use fuli_ui_kit::{Locale, Tone};
use gpui_kit::{App, Context, Entity, SharedString};
use serde_json::Value;

use crate::daemon::{Daemon, UiError};
use crate::pages::{Page, PageView};
use crate::shell::{Shell, UndoFn};

/// The change that takes back another one, and the toast that says so.
#[derive(Clone)]
pub struct Undo {
    pub action: &'static str,
    pub args: Value,
    pub said: String,
}

#[derive(Clone)]
pub struct Ui {
    pub daemon: Daemon,
    pub l: Locale,
    pub shell: Entity<Shell>,
}

impl Ui {
    /// Runs `work` (blocking service calls) on the background executor and hands the
    /// result to `done` on the UI thread. A service that is gone switches the window to
    /// its offline state; `done` still gets the error to clear its own pending flag.
    pub fn run<V: 'static, T: Send + 'static>(
        &self,
        cx: &mut Context<V>,
        work: impl FnOnce(&Daemon) -> Result<T, UiError> + Send + 'static,
        done: impl FnOnce(&mut V, Result<T, UiError>, &mut Context<V>) + 'static,
    ) {
        let daemon = self.daemon.clone();
        let shell = self.shell.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { work(&daemon) })
                .await;
            let _ = this.update(cx, |view, cx| {
                if let Err(err) = &result
                    && err.is_unreachable()
                {
                    shell.update(cx, |shell, cx| shell.set_offline(true, cx));
                }
                done(view, result, cx);
            });
        })
        .detach();
    }

    /// A toast naming what just happened.
    pub fn done(&self, cx: &mut App, text: impl Into<SharedString>) {
        let text = text.into();
        self.shell
            .update(cx, |shell, cx| shell.toast(text, Tone::Success, None, cx));
    }

    /// A toast with 撤销.
    pub fn done_with_undo(&self, cx: &mut App, text: impl Into<SharedString>, undo: UndoFn) {
        let text = text.into();
        self.shell.update(cx, |shell, cx| {
            shell.toast(text, Tone::Success, Some(undo), cx)
        });
    }

    /// A toast saying a change did not work, in plain words.
    pub fn failed(&self, cx: &mut App, err: &UiError) {
        if err.is_unreachable() {
            return;
        }
        let text = err.plain(self.l);
        self.shell
            .update(cx, |shell, cx| shell.toast(text, Tone::Danger, None, cx));
    }

    /// One `fuli_manage` change from a page: runs it, says what happened in a toast
    /// (with 撤销 when `undo` is given), then reads the page again either way.
    pub fn change<V: PageView + 'static>(
        &self,
        cx: &mut Context<V>,
        action: &'static str,
        args: Value,
        said: String,
        undo: Option<Undo>,
    ) {
        let ui = self.clone();
        self.run(
            cx,
            move |daemon| daemon.manage(action, args),
            move |page, result, cx| {
                match (result, undo) {
                    (Ok(_), Some(undo)) => {
                        let entity = cx.entity();
                        let again = ui.clone();
                        ui.done_with_undo(
                            cx,
                            said,
                            Rc::new(move |_, cx| {
                                let (again, undo) = (again.clone(), undo.clone());
                                entity.update(cx, |_, cx| {
                                    again.change(cx, undo.action, undo.args, undo.said, None)
                                });
                            }),
                        );
                    }
                    (Ok(_), None) => ui.done(cx, said),
                    (Err(err), _) => ui.failed(cx, &err),
                }
                page.reload(cx);
            },
        );
    }

    pub fn goto(&self, cx: &mut App, page: Page) {
        self.shell.update(cx, |shell, cx| shell.goto(page, cx));
    }
}

/// A page's data with its loading state. Loaded data stays shown while a refresh runs.
pub struct Loaded<T> {
    pub data: Option<T>,
    pub pending: bool,
    pub error: Option<UiError>,
    /// Rises with every read; the answer to an older read is dropped, so a quick change
    /// of filter never shows the list of the filter before it.
    generation: u64,
}

impl<T> Default for Loaded<T> {
    fn default() -> Self {
        Self {
            data: None,
            pending: false,
            error: None,
            generation: 0,
        }
    }
}

impl<T> Loaded<T> {
    /// A read starts; hand the number to `finish`.
    pub fn start(&mut self) -> u64 {
        self.pending = true;
        self.generation += 1;
        self.generation
    }

    /// A read for a change made elsewhere starts: what is shown stays as it is, with no
    /// loading sign, until the answer replaces it.
    pub fn start_quietly(&mut self) -> u64 {
        self.generation += 1;
        self.generation
    }

    /// The answer of read `generation`. Ignored (and `false`) when a newer read started.
    pub fn finish(&mut self, generation: u64, result: Result<T, UiError>) -> bool {
        if generation != self.generation {
            return false;
        }
        self.pending = false;
        match result {
            Ok(data) => {
                self.data = Some(data);
                self.error = None;
            }
            Err(err) => self.error = Some(err),
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loaded_data_stays_while_a_refresh_runs_and_after_it_fails() {
        let mut state: Loaded<u32> = Loaded::default();
        let first = state.start();
        assert!(state.finish(first, Ok(3)));
        assert!(!state.pending);
        let second = state.start();
        assert_eq!(state.data, Some(3), "kept while refreshing");
        state.finish(second, Err(UiError::new("internal", "x")));
        assert_eq!(state.data, Some(3), "kept after a failed refresh");
        assert!(state.error.is_some());
        let third = state.start();
        state.finish(third, Ok(4));
        assert!(state.error.is_none());
    }

    #[test]
    fn an_answer_to_an_older_read_is_dropped() {
        let mut state: Loaded<&str> = Loaded::default();
        let old = state.start();
        let new = state.start();
        assert!(state.finish(new, Ok("new filter")));
        assert!(!state.finish(old, Ok("old filter")));
        assert_eq!(state.data, Some("new filter"));
    }
}
