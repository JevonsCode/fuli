//! Read first, edit in place: a value shown as text that turns into a field when
//! clicked, and saves when the person presses Enter or clicks away. Both states have
//! the same height, so nothing around it moves.

use std::rc::Rc;

use gpui_kit::{
    App, AppContext as _, Context, ElementId, Entity, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Render, SharedString, StatefulInteractiveElement as _, Styled, Subscription,
    Window,
    component::input::{InputEvent, InputState},
    div, px,
};

use crate::brand::icon;
use crate::icons;
use crate::motion::hover_fill;
use crate::primitives::inputs::text_input;
use crate::tokens::{ControlSize, colors, layout, typography};

type Commit = Rc<dyn Fn(String, &mut Window, &mut App)>;

pub struct InlineEdit {
    id: SharedString,
    value: SharedString,
    placeholder: SharedString,
    /// For a secret: the word shown once it is set ("已设置"). What was typed is never
    /// kept or shown again.
    secret: Option<SharedString>,
    secret_is_set: bool,
    editing: bool,
    input: Entity<InputState>,
    on_commit: Option<Commit>,
    _subscriptions: Vec<Subscription>,
}

impl InlineEdit {
    pub fn new(
        id: impl Into<SharedString>,
        value: impl Into<SharedString>,
        placeholder: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder: SharedString = placeholder.into();
        let hint = placeholder.clone();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(hint));
        let subscription = cx.subscribe_in(&input, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                this.finish(window, cx);
            }
        });
        Self {
            id: id.into(),
            value: value.into(),
            placeholder,
            secret: None,
            secret_is_set: false,
            editing: false,
            input,
            on_commit: None,
            _subscriptions: vec![subscription],
        }
    }

    /// Write-only: shows `set_word` once a value is set and never reveals it.
    pub fn secret(mut self, set_word: impl Into<SharedString>, is_set: bool) -> Self {
        self.secret = Some(set_word.into());
        self.secret_is_set = is_set;
        self
    }

    pub fn on_commit(mut self, f: impl Fn(String, &mut Window, &mut App) + 'static) -> Self {
        self.on_commit = Some(Rc::new(f));
        self
    }

    fn is_secret(&self) -> bool {
        self.secret.is_some()
    }

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let start_with = match self.is_secret() {
            true => SharedString::default(),
            false => self.value.clone(),
        };
        self.input.update(cx, |input, cx| {
            input.set_value(start_with, window, cx);
            input.focus(window, cx);
        });
        self.editing = true;
        cx.notify();
    }

    fn finish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.editing {
            return;
        }
        self.editing = false;
        cx.notify();
        let typed = self.input.read(cx).value().trim().to_string();
        let changed = match self.is_secret() {
            // An empty secret field means "leave it as it is".
            true => !typed.is_empty(),
            false => typed != self.value.as_ref(),
        };
        if !changed {
            return;
        }
        match self.is_secret() {
            true => self.secret_is_set = true,
            false => self.value = typed.clone().into(),
        }
        if let Some(commit) = self.on_commit.clone() {
            commit(typed, window, cx);
        }
    }
}

impl Render for InlineEdit {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let size = ControlSize::Sm;
        if self.editing {
            return div()
                .w_full()
                .h(size.height())
                .child(text_input(&self.input, size))
                .into_any_element();
        }
        let (shown, color) = match (&self.secret, self.value.is_empty()) {
            (Some(word), _) if self.secret_is_set => (word.clone(), colors::ink()),
            (Some(_), _) | (None, true) => (self.placeholder.clone(), colors::muted()),
            (None, false) => (self.value.clone(), colors::ink()),
        };
        div()
            .id(ElementId::Name(self.id.clone()))
            .w_full()
            .min_w(px(0.0))
            .h(size.height())
            .px(px(8.0))
            .ml(px(-8.0))
            .rounded(layout::radius_control())
            .flex()
            .items_center()
            .gap(px(8.0))
            .cursor_pointer()
            .relative()
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_click(cx.listener(|this, _, window, cx| this.start(window, cx)))
            .child(hover_fill(
                "hover",
                layout::radius_control(),
                colors::hover(),
            ))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .text_size(typography::body_size())
                    .text_color(color)
                    .truncate()
                    .child(shown),
            )
            .child(icon(icons::EDIT, 12.0, colors::muted()))
            .into_any_element()
    }
}
