//! Every list scrolls on its own: two lists side by side (知识 libraries | items,
//! 偏好 personal | project) each keep their own position (Jevons 11-29).
use fuli_ui_kit::{apple_view_transition, fuli_shell, scroll_area, section_card};
use gpui_kit::{
    AppContext, Bounds, Context, InteractiveElement, IntoElement, ParentElement, Point, Render,
    ScrollDelta, Styled, TestAppContext, TestSupportExt, Window, WindowBounds, WindowOptions, div,
    point, px, size, test::TestWindowExt,
};

struct Page;
impl Render for Page {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let rows = |prefix: &str| {
            let mut rows = div().flex().flex_col().gap(px(10.0));
            for i in 0..30 {
                rows = rows.child(
                    div()
                        .id(format!("{prefix}-{i}"))
                        .test_support()
                        .h(px(100.0))
                        .child(format!("{prefix} {i}")),
                );
            }
            rows
        };
        let card = section_card()
            .flex_1()
            .min_h(px(0.0))
            .child(div().h(px(40.0)))
            .child(scroll_area("right-list", rows("right")));
        let body = div()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .gap(px(18.0))
            .child(
                section_card()
                    .w(px(310.0))
                    .min_h(px(0.0))
                    .child(scroll_area("left-list", rows("left"))),
            )
            .child(card);
        let page = div()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(div().h(px(40.0)))
            .child(apple_view_transition("sub", body.into_any_element()));
        fuli_shell(
            div().into_any_element(),
            div().into_any_element(),
            apple_view_transition("nav", page.into_any_element()),
            div().into_any_element(),
        )
    }
}

#[gpui_kit::test]
fn memory_list_scrolls_inside_its_card(cx: &mut TestAppContext) {
    cx.update(gpui_kit::component::init);
    let handle = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(1180.), px(780.)),
                })),
                ..Default::default()
            },
            cx,
            |_, cx| cx.new(|_| Page),
        )
        .unwrap()
        .0
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        // Two lists on one page, as on 知识 (libraries | items) and 偏好 (personal | project).
        for side in ["right", "left"] {
            let row = gpui_kit::SharedString::from(format!("{side}-5"));
            let before = window.find(row.clone()).bounds().origin.y;
            window.scroll(
                gpui_kit::SharedString::from(format!("{side}-2")),
                ScrollDelta::Pixels(point(px(0.), px(-400.))),
                cx,
            );
            window.render_frame(cx);
            let after = window.find(row.clone()).bounds().origin.y;
            assert!(after < before, "{side} list did not scroll");
        }
    })
    .unwrap();
}
