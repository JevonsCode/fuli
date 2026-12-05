//! The window frame: title bar, the navigation on the left, the current page on the
//! right, and above them the page's drawer or dialog and the toast. When the service
//! stops answering, the whole content area shows the calm offline page instead.

use fuli_ui_kit::{
    ButtonKind, ControlSize, FuliAssets, Locale, TitleBar, apply_fuli_theme, button, colors,
    logo_mark, nav_item, sidebar_layout, toast, view_transition, window_options, wordmark,
};
use gpui_kit::{
    AnyElement, AppContext as _, Bounds, Context, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement as _, Styled, Subscription, Window, div, px, size,
};
use serde_json::Value;
use std::time::Duration;

use crate::args::Args;
use crate::daemon::{Daemon, Pipe};
use crate::pages::board::Overview;
use crate::pages::{Opened, Page, offline};
use crate::shell::Shell;
use crate::ui::Ui;

/// Opens the window and runs until it closes. Closing tells the service at once and
/// ends the process.
pub fn run(args: Args) {
    let daemon = Daemon::new(Pipe::new(args.ipc_name.clone()));
    let l = match fuli_domain::lang::detect() {
        fuli_domain::lang::Lang::Zh => Locale::ZhCn,
        fuli_domain::lang::Lang::En => Locale::EnUs,
    };
    gpui_kit::application()
        .with_assets(FuliAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            apply_fuli_theme(cx);
            let closing = daemon.clone();
            cx.on_window_closed(move |cx, _| {
                if cx.windows().is_empty() {
                    closing.closing();
                    std::process::exit(0);
                }
            })
            .detach();
            let bounds = Bounds::centered(None, size(px(1180.0), px(780.0)), cx);
            let title = fuli_domain::version::full_name(env!("CARGO_PKG_VERSION"));
            let options = window_options(title, bounds, size(px(900.0), px(620.0)));
            let opened = cx.open_window(options, move |window, cx| {
                let shell = cx.new(|_| Shell::default());
                let ui = Ui { daemon, l, shell };
                let app = cx.new(|cx| FuliApp::new(ui, args.page, args.open_first, window, cx));
                // The kit paints the window root white. Ours is clear, so the window
                // itself can be glass; the frame lays its own wash over it.
                cx.new(|cx| gpui_kit::base::Root::new(app, window, cx).bg(colors::clear()))
            });
            if let Err(err) = opened {
                eprintln!("fuli-ui: the window could not open: {err}");
                std::process::exit(1);
            }
        });
}

/// How often the window asks the service whether anything was written. One small read,
/// so a board left open beside the work stays current without a click.
const WATCH_EVERY: Duration = Duration::from_secs(3);

pub struct FuliApp {
    ui: Ui,
    current: Page,
    /// Pages opened so far, kept so going back shows what was there while it refreshes.
    opened: Vec<(Page, Opened)>,
    counts: Overview,
    /// The service's change count when the numbers were last read; `None` before the
    /// first answer.
    seen_changes: Option<u64>,
    /// 重试 on the offline page is running.
    retrying: bool,
    open_first: bool,
    _subscriptions: Vec<Subscription>,
}

impl FuliApp {
    pub fn new(
        ui: Ui,
        first: Page,
        open_first: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let watch = cx.observe_in(&ui.shell, window, |app, _, window, cx| {
            app.shell_changed(window, cx)
        });
        // Bots and tidying change the numbers while the window is in the background, so
        // the badges are read again each time the person comes back to it.
        let back = cx.observe_window_activation(window, |app, window, cx| {
            if window.is_window_active() {
                app.load_counts(cx);
            }
        });
        let mut app = Self {
            ui,
            current: first,
            opened: Vec::new(),
            counts: Overview::default(),
            seen_changes: None,
            retrying: false,
            open_first,
            _subscriptions: vec![watch, back],
        };
        app.show(first, window, cx);
        app.load_counts(cx);
        // Bots and tidying write while the window just sits there, often beside the
        // client the person is working in, so it keeps looking on its own.
        cx.spawn(async move |app, cx| {
            loop {
                cx.background_executor().timer(WATCH_EVERY).await;
                let alive = app.update(cx, |app, cx| {
                    if !app.ui.shell.read(cx).offline {
                        app.load_counts(cx);
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        app
    }

    fn show(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if page != self.current {
            self.load_counts(cx);
        }
        match self.opened.iter().find(|(p, _)| *p == page) {
            Some((_, opened)) if page != self.current => opened.reload(cx),
            Some(_) => {}
            None => {
                let open_first = std::mem::take(&mut self.open_first);
                let opened = Opened::open(page, &self.ui, open_first, window, cx);
                self.opened.push((page, opened));
            }
        }
        self.current = page;
        cx.notify();
    }

    fn shell_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (goto, stale) = self.ui.shell.update(cx, |shell, _| {
            (shell.goto.take(), std::mem::take(&mut shell.counts_stale))
        });
        if let Some(page) = goto {
            self.show(page, window, cx);
        }
        if stale {
            self.load_counts(cx);
        }
        cx.notify();
    }

    fn load_counts(&mut self, cx: &mut Context<Self>) {
        self.ui.run(
            cx,
            |daemon| daemon.manage("overview", Value::Null),
            |app, result, cx| {
                if let Ok(answer) = result {
                    app.counts = Overview::from_answer(&answer);
                    let before = app.seen_changes.replace(app.counts.changes);
                    // Written since the last look: the page on screen reads again.
                    if before.is_some_and(|seen| seen != app.counts.changes)
                        && let Some(opened) = app.opened()
                    {
                        opened.refresh(cx);
                    }
                    cx.notify();
                }
            },
        );
    }

    /// The service answered again: leave the offline page and read every open page anew.
    fn retry(&mut self, cx: &mut Context<Self>) {
        if self.retrying {
            return;
        }
        self.retrying = true;
        cx.notify();
        self.ui.run(
            cx,
            |daemon| daemon.manage("overview", Value::Null),
            |app, result, cx| {
                app.retrying = false;
                if let Ok(answer) = result {
                    app.counts = Overview::from_answer(&answer);
                    app.ui
                        .shell
                        .update(cx, |shell, cx| shell.set_offline(false, cx));
                    for (_, opened) in &app.opened {
                        opened.reload(cx);
                    }
                }
                cx.notify();
            },
        );
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let l = self.ui.l;
        div()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .children(Page::ALL.map(|page| {
                let count = match page {
                    Page::Board => Some(self.counts.work_waiting as usize),
                    Page::Nods => Some(self.counts.suggestions_waiting as usize),
                    _ => None,
                };
                nav_item(
                    SharedString::from(format!("nav-{page:?}")),
                    page.icon(),
                    page.title(l),
                    page == self.current,
                    count,
                )
                .on_click(cx.listener(move |app, _, window, cx| app.show(page, window, cx)))
            }))
            .into_any_element()
    }

    fn toast(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let l = self.ui.l;
        let shell = self.ui.shell.read(cx);
        let shown = shell.toast.as_ref()?;
        let undo = shown.undo.clone().map(|undo| {
            let shell = self.ui.shell.clone();
            button(
                "toast-undo",
                ButtonKind::Ghost,
                l.s("common.undo"),
                ControlSize::Sm,
            )
            .on_click(move |_, window, cx| {
                undo(window, cx);
                shell.update(cx, |shell, cx| shell.clear_toast(cx));
            })
            .into_any_element()
        });
        Some(toast(
            SharedString::from(format!("toast-{}", shown.seq)),
            shown.text.clone(),
            shown.tone,
            undo,
        ))
    }

    fn opened(&self) -> Option<&Opened> {
        self.opened
            .iter()
            .find(|(p, _)| *p == self.current)
            .map(|(_, opened)| opened)
    }
}

impl Render for FuliApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let l = self.ui.l;
        let offline_now = self.ui.shell.read(cx).offline;
        let content = match (offline_now, self.opened()) {
            (false, Some(opened)) => view_transition(
                SharedString::from(format!("page-{:?}", self.current)),
                opened.view().into_any_element(),
            ),
            _ => offline::view(l, self.retrying, cx.listener(|app, _, _, cx| app.retry(cx))),
        };
        let overlay = match offline_now {
            true => None,
            false => self.opened().and_then(|opened| opened.overlay(window, cx)),
        };
        let brand = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .pl(px(16.0))
            .child(logo_mark(20.0))
            .child(wordmark(13.0))
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(colors::muted())
                    .child(fuli_domain::version::name(env!("CARGO_PKG_VERSION"))),
            )
            .into_any_element();
        div()
            .size_full()
            .relative()
            .bg(colors::window())
            .text_color(colors::ink())
            .flex()
            .flex_col()
            .child(TitleBar::new(brand, div().into_any_element()))
            .child(sidebar_layout(self.sidebar(cx), content))
            .children(overlay)
            .children(self.toast(cx))
    }
}

#[cfg(test)]
mod tests;
