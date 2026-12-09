//! The small icon in the system tray (Windows) or menu bar (macOS): the one visible sign
//! that FULI is running. A click opens the window; a dot says something waits for the
//! person; the bars move while a client is using FULI.

use std::sync::Arc;
use std::time::Duration;

use fuli_domain::lang::Lang;
use fuli_domain::{BoardQuery, WorkStatus};
use fuli_ipc::{IpcRequest, IpcResponse, send_request};

use crate::app::App;
use crate::daemon_log;

/// The mark on its white rounded-square plate, as straight RGBA so the service carries
/// no image decoder. 32 px is 16 pt at 2x on macOS.
const SIZE: u32 = 32;
const STILL_RGBA: &[u8] = include_bytes!("../../../brand/png/tray/fuli-tray-32.rgba");
/// The still mark with a dot in the corner.
const ATTENTION_RGBA: &[u8] = include_bytes!("../../../brand/png/tray/fuli-tray-32-attention.rgba");
/// The bars rising and falling, frames back to back.
const BUSY_RGBA: &[u8] = include_bytes!("../../../brand/png/tray/fuli-tray-32-busy.rgba");
const FRAME_BYTES: usize = (SIZE * SIZE * 4) as usize;

/// One wave of the bars takes about a second.
const FRAME_EVERY: Duration = Duration::from_millis(120);
/// How often what waits for the person is counted again.
const COUNT_EVERY: Duration = Duration::from_secs(5);
/// How long the loop rests when nothing is moving. Clicks and menu choices wake it at
/// once on Windows and macOS, so this only bounds how late the animation may start.
const REST: Duration = Duration::from_millis(250);

/// While both the released app and this one are installed, the tooltip tells them apart.
fn product_name() -> &'static str {
    fuli_domain::version::product(env!("CARGO_PKG_VERSION"))
}

/// Product and build, so two FULIs in the tray can be told apart by hovering.
fn build_name() -> String {
    fuli_domain::version::full_name(env!("CARGO_PKG_VERSION"))
}

/// The few words the tray shows.
struct Words {
    lang: Lang,
}

impl Words {
    fn open(&self) -> String {
        match self.lang {
            Lang::Zh => format!("打开 {}", product_name()),
            Lang::En => format!("Open {}", product_name()),
        }
    }

    fn quit(&self) -> String {
        match self.lang {
            Lang::Zh => format!("退出 {}", product_name()),
            Lang::En => format!("Quit {}", product_name()),
        }
    }

    /// The greyed line in the menu: what is going on, in a few words.
    fn status(&self, waiting: usize) -> String {
        match (self.lang, waiting) {
            (Lang::Zh, 0) => "后台运行中".to_string(),
            (Lang::En, 0) => "Running in the background".to_string(),
            (Lang::Zh, n) => format!("有 {n} 件事等你点头"),
            (Lang::En, 1) => "1 thing waits for you".to_string(),
            (Lang::En, n) => format!("{n} things wait for you"),
        }
    }

    fn tooltip(&self, waiting: usize) -> String {
        match waiting {
            0 => build_name(),
            n => format!("{} · {}", build_name(), self.status(n)),
        }
    }
}

/// What the icon shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Picture {
    Still,
    Attention,
    Busy(usize),
}

/// The picture to switch to, or `None` to leave the icon alone. The moving bars win
/// while a client is using FULI; otherwise the dot shows whenever something waits.
fn next_picture(
    shown: Picture,
    busy: bool,
    waiting: usize,
    since_swap: Duration,
    frames: usize,
) -> Option<Picture> {
    let wanted = match (busy && frames > 0, shown) {
        (true, Picture::Busy(_)) if since_swap < FRAME_EVERY => return None,
        (true, Picture::Busy(frame)) => Picture::Busy((frame + 1) % frames),
        (true, _) => Picture::Busy(0),
        (false, _) if waiting > 0 => Picture::Attention,
        (false, _) => Picture::Still,
    };
    (wanted != shown).then_some(wanted)
}

fn busy_frames() -> impl Iterator<Item = &'static [u8]> {
    BUSY_RGBA
        .as_chunks::<FRAME_BYTES>()
        .0
        .iter()
        .map(|frame| frame.as_slice())
}

/// Work rows waiting for the person plus suggestions waiting for a yes or no.
fn waiting_for_person(app: &App) -> usize {
    let store = app.store();
    let rows = store
        .board(&BoardQuery {
            include_done: false,
            limit: Some(500),
            ..Default::default()
        })
        .map(|rows| {
            rows.iter()
                .filter(|row| row.status == WorkStatus::WaitingYou)
                .count()
        })
        .unwrap_or(0);
    rows + store.pending_proposal_count().unwrap_or(0)
}

fn open_window(app: &App) {
    if let IpcResponse::Error { message, .. } = app.handle(IpcRequest::OpenUi { page: None }) {
        daemon_log::note(app.data_dir(), &format!("window not opened: {message}"));
    }
}

/// Tells the service to leave and wakes its pipe so it notices.
fn quit(app: &App, endpoint: &str) {
    app.request_shutdown();
    let _ = send_request(endpoint, &IpcRequest::Ping);
}

#[cfg(any(windows, target_os = "macos"))]
mod shown {
    //! The icon and its menu as the system holds them; shared by Windows and macOS.

    use std::io;
    use std::time::Instant;

    use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

    use super::*;

    pub struct Tray {
        tray: TrayIcon,
        status: MenuItem,
        open_id: MenuId,
        quit_id: MenuId,
        still: Icon,
        attention: Icon,
        frames: Vec<Icon>,
        picture: Picture,
        last_swap: Instant,
        waiting: usize,
        last_count: Option<Instant>,
        words: Words,
    }

    pub enum Chosen {
        Open,
        Quit,
    }

    fn icon(rgba: &[u8]) -> io::Result<Icon> {
        Icon::from_rgba(rgba.to_vec(), SIZE, SIZE)
            .map_err(|err| io::Error::other(format!("tray icon: {err}")))
    }

    impl Tray {
        pub fn new() -> io::Result<Self> {
            let words = Words {
                lang: fuli_domain::lang::detect(),
            };
            let open = MenuItem::new(words.open(), true, None);
            let status = MenuItem::new(words.status(0), false, None);
            let quit = MenuItem::new(words.quit(), true, None);
            let menu = Menu::new();
            let _ = menu.append(&open);
            let _ = menu.append(&status);
            let _ = menu.append(&PredefinedMenuItem::separator());
            let _ = menu.append(&quit);
            let still = icon(STILL_RGBA)?;
            let tray = TrayIconBuilder::new()
                .with_tooltip(words.tooltip(0))
                .with_menu(Box::new(menu))
                .with_icon(still.clone())
                .build()
                .map_err(|err| io::Error::other(format!("tray: {err}")))?;
            Ok(Self {
                tray,
                status,
                open_id: open.id().clone(),
                quit_id: quit.id().clone(),
                still,
                attention: icon(ATTENTION_RGBA)?,
                frames: busy_frames().map(icon).collect::<io::Result<_>>()?,
                picture: Picture::Still,
                last_swap: Instant::now(),
                waiting: 0,
                last_count: None,
                words,
            })
        }

        /// What the person picked from the menu since the last look.
        pub fn chosen(&self) -> Vec<Chosen> {
            let mut picked = Vec::new();
            while let Ok(event) = MenuEvent::receiver().try_recv() {
                if event.id == self.open_id {
                    picked.push(Chosen::Open);
                } else if event.id == self.quit_id {
                    picked.push(Chosen::Quit);
                }
            }
            picked
        }

        /// Brings the count, the words and the picture up to date. Returns how long the
        /// loop may rest before the next look.
        pub fn refresh(&mut self, app: &App) -> Duration {
            if self.last_count.is_none_or(|at| at.elapsed() >= COUNT_EVERY) {
                self.last_count = Some(Instant::now());
                let waiting = waiting_for_person(app);
                if waiting != self.waiting {
                    self.waiting = waiting;
                    let _ = self.tray.set_tooltip(Some(self.words.tooltip(waiting)));
                    self.status.set_text(self.words.status(waiting));
                }
            }
            let busy = app.is_busy();
            if let Some(next) = next_picture(
                self.picture,
                busy,
                self.waiting,
                self.last_swap.elapsed(),
                self.frames.len(),
            ) {
                let icon = match next {
                    Picture::Still => &self.still,
                    Picture::Attention => &self.attention,
                    Picture::Busy(frame) => &self.frames[frame],
                };
                let _ = self.tray.set_icon(Some(icon.clone()));
                self.picture = next;
                self.last_swap = Instant::now();
            }
            match busy {
                true => FRAME_EVERY / 2,
                false => REST,
            }
        }
    }
}

/// Shows the icon and serves it until the service is told to stop. Must be called on
/// the process's main thread (macOS only shows status items from there).
#[cfg(windows)]
pub fn run(app: &Arc<App>, endpoint: &str) -> std::io::Result<()> {
    use tray_icon::{MouseButton, MouseButtonState, TrayIconEvent};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW, QS_ALLINPUT,
        TranslateMessage, WM_QUIT,
    };

    let mut tray = shown::Tray::new()?;
    while !app.is_shutting_down() {
        // SAFETY: `msg` is a plain struct the system fills in; the calls only read and
        // dispatch this thread's own window messages.
        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                if msg.message == WM_QUIT {
                    quit(app, endpoint);
                    return Ok(());
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        for choice in tray.chosen() {
            match choice {
                shown::Chosen::Open => open_window(app),
                shown::Chosen::Quit => {
                    quit(app, endpoint);
                    return Ok(());
                }
            }
        }
        while let Ok(event) = TrayIconEvent::receiver().try_recv() {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                open_window(app);
            }
        }
        let rest = tray.refresh(app);
        // Sleeps until a click or menu message arrives, or the rest is over.
        // SAFETY: waits on no handles, only on this thread's message queue.
        unsafe {
            MsgWaitForMultipleObjects(0, std::ptr::null(), 0, rest.as_millis() as u32, QS_ALLINPUT);
        }
    }
    Ok(())
}

/// The macOS menu-bar item. Events are pumped here in short slices instead of handing
/// the thread to AppKit for good, so a stop request from the pipe ends the loop.
#[cfg(target_os = "macos")]
pub fn run(app: &Arc<App>, endpoint: &str) -> std::io::Result<()> {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSEventMask};
    use objc2_foundation::{NSDate, NSDefaultRunLoopMode};

    let main_thread = MainThreadMarker::new()
        .ok_or_else(|| std::io::Error::other("the tray must run on the main thread"))?;
    let ns_app = NSApplication::sharedApplication(main_thread);
    // Menu bar only: no Dock icon, no app menu.
    ns_app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    ns_app.finishLaunching();

    let mut tray = shown::Tray::new()?;
    let mut rest = REST;
    while !app.is_shutting_down() {
        let until = NSDate::dateWithTimeIntervalSinceNow(rest.as_secs_f64());
        // SAFETY: NSDefaultRunLoopMode is an immutable AppKit constant.
        let mode = unsafe { NSDefaultRunLoopMode };
        while let Some(event) = ns_app.nextEventMatchingMask_untilDate_inMode_dequeue(
            NSEventMask::Any,
            Some(&until),
            mode,
            true,
        ) {
            ns_app.sendEvent(&event);
        }
        for choice in tray.chosen() {
            match choice {
                shown::Chosen::Open => open_window(app),
                shown::Chosen::Quit => {
                    quit(app, endpoint);
                    return Ok(());
                }
            }
        }
        rest = tray.refresh(app);
    }
    Ok(())
}

/// Linux has no tray yet: the service runs without one and is stopped with `fuli stop`.
#[cfg(not(any(windows, target_os = "macos")))]
pub fn run(app: &Arc<App>, endpoint: &str) -> std::io::Result<()> {
    // Named so the shared pieces above stay checked on this platform too.
    let _ = (open_window, quit, endpoint, waiting_for_person, COUNT_EVERY);
    let _ = (STILL_RGBA, ATTENTION_RGBA, busy_frames, next_picture);
    let _ = (Words::open, Words::quit, Words::tooltip, |lang| Words {
        lang,
    });
    while !app.is_shutting_down() {
        std::thread::sleep(REST);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::testing::{app, shop_with_mira};

    fn alpha_at(rgba: &[u8], x: u32, y: u32) -> u8 {
        rgba[((y * SIZE + x) * 4 + 3) as usize]
    }

    #[test]
    fn the_pictures_are_whole_frames_of_the_declared_size() {
        assert_eq!(STILL_RGBA.len(), FRAME_BYTES);
        assert_eq!(ATTENTION_RGBA.len(), FRAME_BYTES);
        // A rounded-square plate: clear corners, solid centre, reaching close to the edge.
        assert_eq!(alpha_at(STILL_RGBA, 0, 0), 0);
        assert_eq!(alpha_at(STILL_RGBA, SIZE / 2, SIZE / 2), 0xff);
        assert_eq!(alpha_at(STILL_RGBA, 2, SIZE / 2), 0xff);
        // The dot sits in the top-right corner and leaves the mark alone.
        assert!(alpha_at(ATTENTION_RGBA, SIZE - 6, 6) > 0xf0);
        let mid = ((SIZE / 2 * SIZE + SIZE / 2) * 4) as usize;
        assert_eq!(&ATTENTION_RGBA[mid..mid + 4], &STILL_RGBA[mid..mid + 4]);

        let frames: Vec<&[u8]> = busy_frames().collect();
        assert_eq!(frames.len(), 8);
        assert_eq!(BUSY_RGBA.len(), 8 * FRAME_BYTES);
        assert!(frames.windows(2).all(|pair| pair[0] != pair[1]));
    }

    #[test]
    fn the_bars_move_while_busy_and_the_dot_shows_when_something_waits() {
        let soon = Duration::from_millis(10);
        let later = FRAME_EVERY;
        // Idle and nothing waiting: nothing to change.
        assert_eq!(next_picture(Picture::Still, false, 0, later, 8), None);
        assert_eq!(
            next_picture(Picture::Still, false, 2, later, 8),
            Some(Picture::Attention)
        );
        assert_eq!(
            next_picture(Picture::Attention, false, 0, later, 8),
            Some(Picture::Still)
        );
        // Work starts at once, then steps one frame at a time and wraps around.
        assert_eq!(
            next_picture(Picture::Attention, true, 2, soon, 8),
            Some(Picture::Busy(0))
        );
        assert_eq!(next_picture(Picture::Busy(0), true, 0, soon, 8), None);
        assert_eq!(
            next_picture(Picture::Busy(7), true, 0, later, 8),
            Some(Picture::Busy(0))
        );
        // Work ends: back to the dot if something still waits.
        assert_eq!(
            next_picture(Picture::Busy(3), false, 1, soon, 8),
            Some(Picture::Attention)
        );
        assert_eq!(
            next_picture(Picture::Busy(3), false, 0, soon, 8),
            Some(Picture::Still)
        );
        // No frames to show: never claims to be animating.
        assert_eq!(next_picture(Picture::Still, true, 0, later, 0), None);
    }

    #[test]
    fn the_words_count_what_waits_in_both_languages() {
        let zh = Words { lang: Lang::Zh };
        let en = Words { lang: Lang::En };
        assert_eq!(zh.status(0), "后台运行中");
        assert_eq!(zh.status(3), "有 3 件事等你点头");
        assert_eq!(en.status(1), "1 thing waits for you");
        assert_eq!(en.status(2), "2 things wait for you");
        assert_eq!(zh.tooltip(0), build_name());
        assert!(en.tooltip(2).starts_with(&build_name()));
        assert!(en.tooltip(2).ends_with(&en.status(2)));
        assert!(zh.open().ends_with(product_name()) && en.quit().ends_with(product_name()));
    }

    #[test]
    fn rows_waiting_for_the_person_and_open_suggestions_are_counted() {
        let app = app("tray-count");
        let (project_id, bot_id) = shop_with_mira(&app);
        assert_eq!(waiting_for_person(&app), 0);
        {
            let store = app.store();
            let row = store
                .create_work_item(&project_id, Some(&bot_id), "Checkout page", "half done")
                .unwrap();
            store
                .create_work_item(&project_id, Some(&bot_id), "Search", "going")
                .unwrap();
            store
                .update_work_item(
                    &row.id,
                    &fuli_store::WorkItemUpdate {
                        status: Some(WorkStatus::WaitingYou),
                        ..Default::default()
                    },
                )
                .unwrap();
        }
        assert_eq!(waiting_for_person(&app), 1);
    }
}
