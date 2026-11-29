//! The concierge's dropdowns and the detected-project chip float over the page: opening a
//! dropdown or swapping the chip never moves the content around them (Jevons 11-29).
use std::rc::Rc;

use fuli_ui_kit::{PickerItem, detected_chip_swap, picker_chip, search_picker};
use gpui_kit::component::input::InputState;
use gpui_kit::{
    AppContext, Bounds, Context, Entity, InteractiveElement, IntoElement, ParentElement, Point,
    Render, Styled, TestAppContext, TestSupportExt, Window, WindowBounds, WindowOptions, div, px,
    size, test::TestWindowExt,
};

struct Page {
    open: bool,
    previous: bool,
    query: Entity<InputState>,
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let items: Vec<PickerItem> = (0..40)
            .map(|i| PickerItem::new(format!("p{i}"), format!("项目 {i}")))
            .collect();
        let picker = search_picker(
            "test-picker",
            picker_chip("trigger", "bot", "复利 (Fuli)").into_any_element(),
            self.open,
            &self.query,
            &items,
            Some("p1"),
            "没有",
            Rc::new(|_, _, _| {}),
            Rc::new(|_, _| {}),
            cx,
        );
        let previous = self
            .previous
            .then(|| picker_chip("old-chip", "bot", "一个名字很长很长的旧项目").into_any_element());
        let chip = detected_chip_swap(
            "swap",
            if self.previous { 2 } else { 1 },
            picker_chip("new-chip", "bot", "新").into_any_element(),
            previous,
        );
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(picker)
            .child(
                div()
                    .id("below")
                    .test_support()
                    .h(px(40.0))
                    .child("下面的内容"),
            )
            .child(
                div()
                    .flex()
                    .child(chip)
                    .child(div().id("after-chip").test_support().child("在")),
            )
    }
}

#[gpui_kit::test]
fn opening_a_dropdown_or_swapping_the_chip_moves_nothing(cx: &mut TestAppContext) {
    cx.update(gpui_kit::component::init);
    let (handle, view) = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(900.), px(700.)),
                })),
                ..Default::default()
            },
            cx,
            |window, cx| {
                cx.new(|cx| Page {
                    open: false,
                    previous: false,
                    query: cx.new(|cx| InputState::new(window, cx)),
                })
            },
        )
        .unwrap()
    });
    cx.run_until_parked();
    let measure = |cx: &mut TestAppContext| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            (
                window.find("below").bounds().origin,
                window.find("after-chip").bounds().origin,
            )
        })
        .unwrap()
    };
    let (below_closed, after_single) = measure(cx);

    view.update(cx, |p, cx| {
        p.open = true;
        p.previous = true;
        cx.notify();
    });
    cx.run_until_parked();
    let (below_open, after_swapping) = measure(cx);
    assert_eq!(
        below_closed, below_open,
        "the open dropdown pushed content down"
    );
    assert_eq!(
        after_single, after_swapping,
        "the outgoing chip took up room in the row"
    );
}

/// The composer's client chip opens its dropdown over the page, like the project picker.
struct ClientPage {
    open: bool,
    query: Entity<InputState>,
}

impl Render for ClientPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let items: Vec<PickerItem> = ["claude-code", "codex", "opencode", "cursor", "kiro", "pi"]
            .iter()
            .map(|c| PickerItem::new(*c, *c))
            .collect();
        let picker = search_picker(
            "client-picker",
            fuli_ui_kit::client_chip("client-trigger", "codex", "Codex", 36.0).into_any_element(),
            self.open,
            &self.query,
            &items,
            Some("codex"),
            "没有",
            Rc::new(|_, _, _| {}),
            Rc::new(|_, _| {}),
            cx,
        );
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div().flex().items_center().child(picker).child(
                    div()
                        .id("input")
                        .test_support()
                        .w(px(300.0))
                        .child("输入框"),
                ),
            )
            .child(fuli_ui_kit::client_switch_marker(
                "switch",
                "claude-code",
                "codex",
                "从 Claude Code 换到 Codex 接着做",
                true,
            ))
            .child(div().id("thread").test_support().h(px(40.0)).child("对话"))
    }
}

#[gpui_kit::test]
fn the_client_dropdown_floats_over_the_composer(cx: &mut TestAppContext) {
    cx.update(gpui_kit::component::init);
    let (handle, view) = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(900.), px(700.)),
                })),
                ..Default::default()
            },
            cx,
            |window, cx| {
                cx.new(|cx| ClientPage {
                    open: false,
                    query: cx.new(|cx| InputState::new(window, cx)),
                })
            },
        )
        .unwrap()
    });
    cx.run_until_parked();
    let measure = |cx: &mut TestAppContext| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            (
                window.find("input").bounds().origin,
                window.find("thread").bounds().origin,
            )
        })
        .unwrap()
    };
    let closed = measure(cx);
    view.update(cx, |p, cx| {
        p.open = true;
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(
        closed,
        measure(cx),
        "opening the client dropdown moved the composer or thread"
    );
}
