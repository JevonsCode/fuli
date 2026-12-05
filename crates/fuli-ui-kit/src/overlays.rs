//! Things that float over the page: the right-hand drawer with details, the centred
//! dialog (forms, and the one question asked before erasing), and the toast that names
//! what just happened. All are panels of glass floating clear of the window edge, and
//! spring in; none of them pushes page content.

use std::rc::Rc;
use std::time::Duration;

use gpui_kit::{
    AnyElement, App, ElementId, InteractiveElement, IntoElement, MouseButton, ParentElement,
    SharedString, Styled, Window, div, px,
};

use crate::brand::icon;
use crate::icons;
use crate::motion::{backdrop_fade, countdown_bar, sheet_entrance, spring_entrance_fill};
use crate::primitives::badges::Tone;
use crate::primitives::surfaces::scroll_area;
use crate::tokens::{colors, elevation, layout, typography};

/// Called when the person clicks outside a drawer or dialog.
pub type Dismiss = Rc<dyn Fn(&mut Window, &mut App)>;

/// The dim layer: clicking it dismisses, everything under it is out of reach.
fn scrim(id: &ElementId, dismiss: Dismiss, content: gpui_kit::Div) -> AnyElement {
    backdrop_fade(
        ElementId::NamedChild(id.clone().into(), "scrim".into()),
        colors::backdrop(),
        content
            .id(ElementId::NamedChild(id.clone().into(), "layer".into()))
            .absolute()
            .inset_0()
            .occlude()
            .on_mouse_down(MouseButton::Left, move |_, window, cx| dismiss(window, cx)),
    )
}

/// Keeps a click inside a panel from reaching the scrim behind it.
fn keep_clicks<E: InteractiveElement>(el: E) -> E {
    el.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

fn heading(title: SharedString, subtitle: Option<SharedString>) -> gpui_kit::Div {
    div()
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(
            div()
                .text_size(typography::page_title_size())
                .font_weight(typography::WEIGHT_STRONG)
                .text_color(colors::ink())
                .child(title),
        )
        .children(subtitle.map(|s| {
            div()
                .text_size(typography::group_size())
                .text_color(colors::muted())
                .truncate()
                .child(s)
        }))
}

/// The parts of a drawer.
pub struct DrawerParts {
    pub title: SharedString,
    pub subtitle: Option<SharedString>,
    /// The close button (the caller owns what closing means).
    pub close: AnyElement,
    pub body: AnyElement,
    /// Actions at the bottom, right-aligned. `None` for read-only details.
    pub footer: Option<AnyElement>,
}

/// A panel of glass on the right with the details of one thing: its heading fixed at
/// the top, the body scrolling under it.
pub fn drawer(id: impl Into<ElementId>, parts: DrawerParts, dismiss: Dismiss) -> AnyElement {
    let id: ElementId = id.into();
    let header = div()
        .flex_shrink_0()
        .px(px(20.0))
        .py(px(14.0))
        .border_b_1()
        .border_color(colors::border())
        .flex()
        .items_start()
        .gap(px(10.0))
        .child(heading(parts.title, parts.subtitle))
        .child(parts.close);
    let body = scroll_area(
        ElementId::NamedChild(id.clone().into(), "body".into()),
        div()
            .p(px(20.0))
            .flex()
            .flex_col()
            .gap(px(16.0))
            .child(parts.body)
            .into_any_element(),
    );
    let sheet = keep_clicks(
        div()
            .id(ElementId::NamedChild(id.clone().into(), "sheet".into()))
            .w(layout::drawer_width())
            .h_full()
            .bg(colors::glass())
            .border_1()
            .border_color(colors::glass_border())
            .rounded(layout::radius_sheet())
            .shadow(elevation::float())
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(header)
            .child(body)
            .children(parts.footer.map(|footer| {
                div()
                    .flex_shrink_0()
                    .px(px(20.0))
                    .py(px(12.0))
                    .border_t_1()
                    .border_color(colors::border())
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.0))
                    .child(footer)
            })),
    );
    scrim(
        &id,
        dismiss,
        div()
            .flex()
            .justify_end()
            .p(layout::frame_gap())
            .child(spring_entrance_fill(
                ElementId::NamedChild(id.clone().into(), "in".into()),
                36.0,
                0.0,
                sheet.into_any_element(),
            )),
    )
}

/// The parts of a dialog.
pub struct DialogParts {
    pub title: SharedString,
    /// Shown with a crimson mark: the dialog asks before erasing.
    pub erases: bool,
    pub body: AnyElement,
    pub footer: AnyElement,
}

/// A centred card for a short form, or for the one question asked before erasing.
pub fn dialog(id: impl Into<ElementId>, parts: DialogParts, dismiss: Dismiss) -> AnyElement {
    let id: ElementId = id.into();
    let title_row = div()
        .flex()
        .items_center()
        .gap(px(10.0))
        .children(parts.erases.then(|| {
            div()
                .size(px(30.0))
                .rounded(layout::radius_pill())
                .bg(colors::danger_bg())
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .child(icon(icons::ALERT, 16.0, colors::danger()))
        }))
        .child(heading(parts.title, None));
    let card = keep_clicks(
        div()
            .id(ElementId::NamedChild(id.clone().into(), "card".into()))
            .w(px(500.0))
            .max_h(relative_height())
            .bg(colors::glass())
            .border_1()
            .border_color(colors::glass_border())
            .rounded(layout::radius_dialog())
            .shadow(elevation::float())
            .p(px(22.0))
            .flex()
            .flex_col()
            .gap(px(16.0))
            .child(title_row)
            .child(div().min_w(px(0.0)).child(parts.body))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.0))
                    .child(parts.footer),
            ),
    );
    scrim(
        &id,
        dismiss,
        div()
            .flex()
            .items_center()
            .justify_center()
            .p(px(24.0))
            .child(spring_entrance(
                ElementId::NamedChild(id.clone().into(), "in".into()),
                card.into_any_element(),
            )),
    )
}

fn relative_height() -> gpui_kit::DefiniteLength {
    gpui_kit::relative(0.9)
}

fn spring_entrance(id: ElementId, child: AnyElement) -> AnyElement {
    crate::motion::spring_entrance(id, 0.0, 14.0, child)
}

/// How long a toast stays: long enough to reach its undo button.
pub const TOAST_DURATION: Duration = Duration::from_millis(6000);

/// A toast naming what just happened ("已同意：提交前先跑测试"), floating on glass at
/// the bottom centre, with an optional action (撤销) and a bar that runs out.
pub fn toast(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    tone: Tone,
    action: Option<AnyElement>,
) -> AnyElement {
    let id: ElementId = id.into();
    let (icon_name, accent) = match tone {
        Tone::Danger => (icons::ALERT, colors::danger()),
        Tone::Warning => (icons::INFO, colors::warning()),
        Tone::Gold => (icons::SPARKLES, colors::gold()),
        Tone::Success | Tone::Neutral => (icons::CHECK, colors::success()),
    };
    let card = div()
        .w(px(420.0))
        .bg(colors::glass())
        .border_1()
        .border_color(colors::glass_border())
        .rounded(layout::radius_sheet())
        .shadow(elevation::float())
        .px(px(16.0))
        .pt(px(12.0))
        .pb(px(8.0))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(icon(icon_name, 16.0, accent))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_size(typography::body_size())
                        .font_weight(typography::WEIGHT_MEDIUM)
                        .text_color(colors::ink())
                        .child(text.into()),
                )
                .children(action),
        )
        .child(countdown_bar(
            ElementId::NamedChild(id.clone().into(), "bar".into()),
            TOAST_DURATION,
            accent,
        ));
    div()
        .absolute()
        .bottom(px(20.0))
        .left_0()
        .right_0()
        .flex()
        .justify_center()
        .child(sheet_entrance(id, 14.0, card.into_any_element()))
        .into_any_element()
}
