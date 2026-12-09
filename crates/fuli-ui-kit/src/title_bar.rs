//! The window frame: frameless window options and the title bar that replaces the
//! system one (drag area, and on Windows the minimise / maximise / close buttons that
//! keep Snap Layouts working through `WindowControlArea`).

use gpui_kit::{
    AnyElement, App, Bounds, ClickEvent, Decorations, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Pixels, RenderOnce, Rgba, SharedString, Size, StatefulInteractiveElement as _,
    Styled, TitlebarOptions, Window, WindowBackgroundAppearance, WindowBounds, WindowControlArea,
    WindowOptions,
    component::{Icon, IconName, Sizable as _},
    div, point, px, rgb,
};

use crate::motion::{hover_fill, hover_text};
use crate::tokens::{colors, glass_window, layout};

/// Height of the title bar.
pub const TITLE_BAR_HEIGHT: f32 = 48.0;

/// Frameless window: no system title bar, native corners, shadow, resize borders and
/// Snap on Windows; traffic lights inside our bar on macOS. Where the system can blur
/// what is behind the window, the window is glass.
pub fn window_options(
    title: impl Into<SharedString>,
    bounds: Bounds<Pixels>,
    min_size: Size<Pixels>,
) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(min_size),
        titlebar: Some(TitlebarOptions {
            title: Some(title.into()),
            appears_transparent: true,
            traffic_light_position: Some(point(px(16.0), px(16.0))),
        }),
        app_owns_titlebar_drag: true,
        window_background: match glass_window() {
            true => WindowBackgroundAppearance::Blurred,
            false => WindowBackgroundAppearance::Opaque,
        },
        ..WindowOptions::default()
    }
}

/// The title bar: `left` (brand), a drag area, then `right` and the caption buttons.
#[derive(IntoElement)]
pub struct TitleBar {
    left: AnyElement,
    right: AnyElement,
}

impl TitleBar {
    pub fn new(left: AnyElement, right: AnyElement) -> Self {
        Self { left, right }
    }
}

fn caption_button(
    id: &'static str,
    icon: IconName,
    area: WindowControlArea,
    is_close: bool,
    on_linux_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let (fill, pressed, glyph): (Rgba, Rgba, Rgba) = match is_close {
        // The system's own close red, so the button reads as the window's close.
        true => (rgb(0xe81123), rgb(0xc50f1f), rgb(0xffffff)),
        false => (colors::hover(), colors::pressed(), colors::ink()),
    };
    let mut button = div()
        .id(id)
        .w(px(44.0))
        .h_full()
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .relative()
        .child(hover_fill("hover", px(0.0), fill).pressed(pressed));
    if cfg!(target_os = "windows") {
        button = button.window_control_area(area);
    }
    if cfg!(target_os = "linux") {
        button = button
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_click(move |ev, window, cx| {
                cx.stop_propagation();
                on_linux_click(ev, window, cx);
            });
    }
    button
        .child(hover_text(
            "hover",
            colors::muted(),
            glyph,
            Icon::new(icon).small(),
        ))
        .into_any_element()
}

impl RenderOnce for TitleBar {
    fn render(self, window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let is_macos = cfg!(target_os = "macos");
        let is_windows = cfg!(target_os = "windows");
        let is_linux = cfg!(target_os = "linux");
        let client_decorated = matches!(window.window_decorations(), Decorations::Client { .. });
        let caption_buttons = is_windows || (is_linux && client_decorated);
        let left_pad = match is_macos && !window.is_fullscreen() {
            true => px(82.0),
            false => px(16.0),
        };

        let mut bar = div()
            .id("title-bar")
            .w_full()
            .h(px(TITLE_BAR_HEIGHT))
            .pl(left_pad)
            .pr(if caption_buttons {
                px(0.0)
            } else {
                layout::page_pad()
            })
            .flex()
            .items_center()
            .flex_shrink_0();
        if is_macos {
            bar = bar.on_click(|ev, window, _| {
                if ev.click_count() == 2 {
                    window.titlebar_double_click();
                }
            });
        } else if is_linux {
            bar = bar.on_click(|ev, window, _| {
                if ev.click_count() == 2 {
                    window.zoom_window();
                }
            });
        }

        let mut drag = div()
            .id("title-bar-drag")
            .flex_1()
            .min_w(px(24.0))
            .h_full()
            .window_control_area(WindowControlArea::Drag)
            .on_mouse_down(MouseButton::Left, |_, window, _| {
                if cfg!(not(target_os = "windows")) {
                    window.start_window_move();
                }
            });
        if is_linux && client_decorated {
            drag = drag.on_mouse_down(MouseButton::Right, |ev, window, _| {
                window.show_window_menu(ev.position);
            });
        }

        let mut right = div()
            .h_full()
            .flex()
            .items_center()
            .flex_shrink_0()
            .child(self.right);
        if caption_buttons {
            let max_icon = match window.is_maximized() {
                true => IconName::WindowRestore,
                false => IconName::WindowMaximize,
            };
            right = right
                .child(div().w(px(12.0)))
                .child(caption_button(
                    "window-minimize",
                    IconName::WindowMinimize,
                    WindowControlArea::Min,
                    false,
                    |_, window, _| window.minimize_window(),
                ))
                .child(caption_button(
                    "window-maximize",
                    max_icon,
                    WindowControlArea::Max,
                    false,
                    |_, window, _| window.zoom_window(),
                ))
                .child(caption_button(
                    "window-close",
                    IconName::WindowClose,
                    WindowControlArea::Close,
                    true,
                    |_, window, _| window.remove_window(),
                ));
        }

        bar.child(
            div()
                .h_full()
                .flex()
                .items_center()
                .flex_shrink_0()
                .child(self.left),
        )
        .child(drag)
        .child(right)
    }
}
