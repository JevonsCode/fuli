use std::sync::Arc;

use crate::server::DaemonState;

/// Brand tray icon: the micro cut of the FULI mark on the white rounded-square plate
/// (brand/README: micro cut below 28 px, rounded-square backdrop, never a disc).
/// Pre-rendered straight RGBA from `brand/svg/mark/fuli-mark-micro-color.svg`, so the
/// resident daemon needs no image decoder. 44 px = 22 pt menu bar at 2x; 32 px on Windows.
#[cfg(target_os = "macos")]
const TRAY_RGBA: (&[u8], u32) = (
    include_bytes!("../../../brand/png/tray/fuli-tray-44.rgba"),
    44,
);
#[cfg(not(target_os = "macos"))]
const TRAY_RGBA: (&[u8], u32) = (
    include_bytes!("../../../brand/png/tray/fuli-tray-32.rgba"),
    32,
);

fn build_tray_rgba() -> (Vec<u8>, u32, u32) {
    let (bytes, size) = TRAY_RGBA;
    debug_assert_eq!(bytes.len(), (size * size * 4) as usize);
    (bytes.to_vec(), size, size)
}

#[cfg(windows)]
pub fn run_tray_loop(state: Arc<DaemonState>) -> std::io::Result<()> {
    use std::mem::zeroed;
    use std::sync::atomic::Ordering;
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage, WM_QUIT,
    };

    let (rgba, w, h) = build_tray_rgba();
    let icon = Icon::from_rgba(rgba, w, h)
        .map_err(|err| std::io::Error::other(format!("tray icon error: {err}")))?;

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

    let _tray = TrayIconBuilder::new()
        .with_tooltip("FULI 复利 · 低内存后台核心")
        .with_menu(Box::new(menu))
        .with_icon(icon)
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
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, TrayIconBuilder};

    let mtm = MainThreadMarker::new()
        .ok_or_else(|| std::io::Error::other("tray must run on the main thread"))?;
    let app = NSApplication::sharedApplication(mtm);
    // Accessory: menu-bar only, no Dock icon, no app menu.
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    app.finishLaunching();

    let (rgba, w, h) = build_tray_rgba();
    let icon = Icon::from_rgba(rgba, w, h)
        .map_err(|err| std::io::Error::other(format!("tray icon error: {err}")))?;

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

    let _tray = TrayIconBuilder::new()
        .with_tooltip("FULI")
        .with_menu(Box::new(menu))
        .with_icon(icon)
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
    }
    Ok(())
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn run_tray_loop(state: Arc<DaemonState>) -> std::io::Result<()> {
    use std::sync::atomic::Ordering;
    let _ = build_tray_rgba();
    // Linux: GTK tray loop not wired yet; keep the daemon alive until Shutdown over IPC.
    while !state.shutting_down.load(Ordering::SeqCst) {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::build_tray_rgba;

    #[test]
    fn tray_icon_is_square_rgba_of_declared_size() {
        let (rgba, w, h) = build_tray_rgba();
        assert_eq!(w, h);
        assert_eq!(rgba.len(), (w * h * 4) as usize);
        // Rounded-square plate: corners transparent, centre opaque.
        assert_eq!(rgba[3], 0, "top-left corner should be transparent");
        let mid = ((h / 2 * w + w / 2) * 4 + 3) as usize;
        assert_eq!(rgba[mid], 0xff, "centre should be opaque");
    }
}
