use std::sync::Arc;

use crate::server::DaemonState;

/// Brand tray icon: the micro cut of the FULI mark on the white rounded-square plate
/// (brand/README: micro cut below 28 px, rounded-square backdrop, never a disc).
/// Pre-rendered straight RGBA (`brand/scripts/render-tray.swift`), so the resident daemon
/// needs no image decoder. 32 px everywhere: on macOS that is 16 pt at 2x, the same size
/// the original icon had in the menu bar.
const TRAY_SIZE: u32 = 32;
const TRAY_RGBA: &[u8] = include_bytes!("../../../brand/png/tray/fuli-tray-32.rgba");
/// Busy animation: the three bars rise and fall in a staggered wave, frames back to back.
const TRAY_BUSY_RGBA: &[u8] = include_bytes!("../../../brand/png/tray/fuli-tray-32-busy.rgba");
const TRAY_FRAME_BYTES: usize = (TRAY_SIZE * TRAY_SIZE * 4) as usize;
/// 8 frames at 120 ms ≈ one wave per second.
const TRAY_FRAME_MS: u128 = 120;

fn build_tray_rgba() -> (Vec<u8>, u32, u32) {
    debug_assert_eq!(TRAY_RGBA.len(), TRAY_FRAME_BYTES);
    (TRAY_RGBA.to_vec(), TRAY_SIZE, TRAY_SIZE)
}

fn busy_frames() -> impl Iterator<Item = &'static [u8]> {
    TRAY_BUSY_RGBA
        .as_chunks::<TRAY_FRAME_BYTES>()
        .0
        .iter()
        .map(|f| f.as_slice())
}

/// Swaps the tray icon between the still mark and the busy frames. Called from the
/// tray loop every ~50 ms; only touches the status item when the picture changes.
#[cfg(any(windows, target_os = "macos"))]
struct TrayAnimator {
    still: tray_icon::Icon,
    frames: Vec<tray_icon::Icon>,
    /// Index into `frames` currently shown, `None` while the still icon is up.
    shown: Option<usize>,
    last_swap: std::time::Instant,
}

#[cfg(any(windows, target_os = "macos"))]
impl TrayAnimator {
    fn new() -> std::io::Result<Self> {
        let icon = |rgba: Vec<u8>| {
            tray_icon::Icon::from_rgba(rgba, TRAY_SIZE, TRAY_SIZE)
                .map_err(|err| std::io::Error::other(format!("tray icon error: {err}")))
        };
        let (rgba, _, _) = build_tray_rgba();
        Ok(Self {
            still: icon(rgba)?,
            frames: busy_frames()
                .map(|f| icon(f.to_vec()))
                .collect::<std::io::Result<_>>()?,
            shown: None,
            last_swap: std::time::Instant::now(),
        })
    }

    fn tick(&mut self, tray: &tray_icon::TrayIcon, busy: bool) {
        let next = if busy && !self.frames.is_empty() {
            if self.shown.is_some() && self.last_swap.elapsed().as_millis() < TRAY_FRAME_MS {
                return;
            }
            Some(self.shown.map_or(0, |i| (i + 1) % self.frames.len()))
        } else {
            None
        };
        if next == self.shown {
            return;
        }
        let icon = next.map_or_else(|| self.still.clone(), |i| self.frames[i].clone());
        let _ = tray.set_icon(Some(icon));
        self.shown = next;
        self.last_swap = std::time::Instant::now();
    }
}

#[cfg(windows)]
pub fn run_tray_loop(state: Arc<DaemonState>) -> std::io::Result<()> {
    use std::mem::zeroed;
    use std::sync::atomic::Ordering;
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage, WM_QUIT,
    };

    let mut animator = TrayAnimator::new()?;

    let item_open = MenuItem::new("打开 FULI / Open FULI", true, None);
    let item_status = MenuItem::new("fuli-context 运行中 (低内存常驻)", false, None);
    let item_quit = MenuItem::new("退出 FULI / Quit", true, None);

    let open_id = item_open.id().clone();
    let quit_id = item_quit.id().clone();

    let menu = Menu::new();
    let _ = menu.append(&item_open);
    let _ = menu.append(&item_status);
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&item_quit);

    let tray = TrayIconBuilder::new()
        .with_tooltip("FULI 复利 · 低内存后台核心")
        .with_menu(Box::new(menu))
        .with_icon(animator.still.clone())
        .build()
        .map_err(|err| std::io::Error::other(format!("tray build error: {err}")))?;

    let menu_rx = MenuEvent::receiver();
    let tray_rx = TrayIconEvent::receiver();

    unsafe {
        let mut msg: MSG = zeroed();
        while !state.shutting_down.load(Ordering::SeqCst) {
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                if msg.message == WM_QUIT {
                    state.request_shutdown();
                    return Ok(());
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            while let Ok(event) = menu_rx.try_recv() {
                if event.id == open_id {
                    if let Err(err) = state.ui.open_or_focus() {
                        eprintln!("fuli-context open UI failed: {err}");
                    }
                } else if event.id == quit_id {
                    state.request_shutdown();
                    return Ok(());
                }
            }

            while let Ok(event) = tray_rx.try_recv() {
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = event
                    && let Err(err) = state.ui.open_or_focus()
                {
                    eprintln!("fuli-context open UI failed: {err}");
                }
            }

            animator.tick(&tray, state.is_busy());
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    Ok(())
}

/// macOS menu-bar tray. Must run on the main thread: AppKit status items only
/// live on the main run loop. We pump events ourselves (50 ms slices) instead of
/// `NSApplication::run`, so an IPC `Shutdown` from another thread ends the loop.
#[cfg(target_os = "macos")]
pub fn run_tray_loop(state: Arc<DaemonState>) -> std::io::Result<()> {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSEventMask};
    use objc2_foundation::{NSDate, NSDefaultRunLoopMode};
    use std::sync::atomic::Ordering;
    use tray_icon::TrayIconBuilder;
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};

    let mtm = MainThreadMarker::new()
        .ok_or_else(|| std::io::Error::other("tray must run on the main thread"))?;
    let app = NSApplication::sharedApplication(mtm);
    // Accessory: menu-bar only, no Dock icon, no app menu.
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    app.finishLaunching();

    let mut animator = TrayAnimator::new()?;

    let item_open = MenuItem::new("打开 FULI", true, None);
    let item_status = MenuItem::new("后台运行中", false, None);
    let item_quit = MenuItem::new("退出 FULI", true, None);
    let open_id = item_open.id().clone();
    let quit_id = item_quit.id().clone();

    let menu = Menu::new();
    let _ = menu.append(&item_open);
    let _ = menu.append(&item_status);
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&item_quit);

    let tray = TrayIconBuilder::new()
        .with_tooltip("FULI")
        .with_menu(Box::new(menu))
        .with_icon(animator.still.clone())
        .build()
        .map_err(|err| std::io::Error::other(format!("tray build error: {err}")))?;

    let menu_rx = MenuEvent::receiver();
    while !state.shutting_down.load(Ordering::SeqCst) {
        let until = NSDate::dateWithTimeIntervalSinceNow(0.05);
        // SAFETY: NSDefaultRunLoopMode is an immutable AppKit constant.
        let mode = unsafe { NSDefaultRunLoopMode };
        while let Some(event) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
            NSEventMask::Any,
            Some(&until),
            mode,
            true,
        ) {
            app.sendEvent(&event);
        }

        while let Ok(event) = menu_rx.try_recv() {
            if event.id == open_id {
                if let Err(err) = state.ui.open_or_focus() {
                    eprintln!("fuli-context open UI failed: {err}");
                }
            } else if event.id == quit_id {
                state.request_shutdown();
                return Ok(());
            }
        }
        animator.tick(&tray, state.is_busy());
    }
    Ok(())
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn run_tray_loop(state: Arc<DaemonState>) -> std::io::Result<()> {
    use std::sync::atomic::Ordering;
    let _ = (build_tray_rgba(), busy_frames());
    // Linux: GTK tray loop not wired yet; keep the daemon alive until Shutdown over IPC.
    while !state.shutting_down.load(Ordering::SeqCst) {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{TRAY_FRAME_BYTES, TRAY_SIZE, build_tray_rgba, busy_frames};

    fn alpha_at(rgba: &[u8], x: u32, y: u32) -> u8 {
        rgba[((y * TRAY_SIZE + x) * 4 + 3) as usize]
    }

    #[test]
    fn tray_icon_is_square_rgba_of_declared_size() {
        let (rgba, w, h) = build_tray_rgba();
        assert_eq!(
            (w, h),
            (32, 32),
            "32 px = 16 pt menu-bar icon, same as before"
        );
        assert_eq!(rgba.len(), TRAY_FRAME_BYTES);
        // Rounded-square plate: corners transparent, centre opaque.
        assert_eq!(
            alpha_at(&rgba, 0, 0),
            0,
            "top-left corner should be transparent"
        );
        assert_eq!(
            alpha_at(&rgba, w / 2, h / 2),
            0xff,
            "centre should be opaque"
        );
        // Plate reaches close to the edge, so the icon is not shrunk inside padding.
        assert_eq!(
            alpha_at(&rgba, 2, h / 2),
            0xff,
            "plate should fill the canvas"
        );
    }

    #[test]
    fn busy_frames_are_whole_distinct_frames() {
        let (still, _, _) = build_tray_rgba();
        let frames: Vec<&[u8]> = busy_frames().collect();
        assert_eq!(frames.len(), 8);
        assert_eq!(super::TRAY_BUSY_RGBA.len(), 8 * TRAY_FRAME_BYTES);
        for pair in frames.windows(2) {
            assert_ne!(pair[0], pair[1], "consecutive frames should differ");
        }
        assert!(frames.iter().any(|f| *f != still.as_slice()));
    }
}
