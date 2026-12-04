//! A drop-down filter several pages share (which project, which source, which tool).
//! Its first option means "all". It rebuilds its options when they change and tells its
//! page the picked value (`None` = all).

use fuli_ui_kit::ControlSize;
use fuli_ui_kit::controls::{Choices, IndexPath, PickState, SelectEvent, choices, pick};
use gpui_kit::{
    AppContext as _, Context, Entity, IntoElement, ParentElement, SharedString, Styled,
    Subscription, Window, div, px,
};

pub struct ChoiceFilter {
    /// The words for "all", already in the person's language.
    all: &'static str,
    width: f32,
    state: Option<Entity<PickState>>,
    /// `(value, label)` the options were built from.
    built_from: Vec<(String, String)>,
    selected: Option<String>,
    _subscription: Option<Subscription>,
}

impl ChoiceFilter {
    pub fn new(all: &'static str, width: f32) -> Self {
        Self {
            all,
            width,
            state: None,
            built_from: Vec::new(),
            selected: None,
            _subscription: None,
        }
    }

    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    /// Call from the page's `render`: keeps the options in step with `options`
    /// (`(value, label)`) and reports a new pick through `changed`.
    pub fn sync<V: 'static>(
        &mut self,
        options: &[(String, String)],
        window: &mut Window,
        cx: &mut Context<V>,
        changed: fn(&mut V, &mut Context<V>),
        this: fn(&mut V) -> &mut ChoiceFilter,
    ) {
        if self.state.is_some() && self.built_from == options {
            return;
        }
        if self
            .selected
            .as_ref()
            .is_some_and(|v| !options.iter().any(|(value, _)| value == v))
        {
            self.selected = None;
        }
        let mut labels: Vec<SharedString> = vec![self.all.into()];
        labels.extend(
            options
                .iter()
                .map(|(_, label)| SharedString::from(label.clone())),
        );
        let selected_row = self
            .selected
            .as_ref()
            .and_then(|v| options.iter().position(|(value, _)| value == v))
            .map_or(0, |i| i + 1);
        let list: Choices = choices(labels);
        let state =
            cx.new(|cx| PickState::new(list, Some(IndexPath::new(selected_row)), window, cx));
        let lookup = options.to_vec();
        let subscription = cx.subscribe_in(
            &state,
            window,
            move |view, _, event: &SelectEvent<Choices>, _window, cx| {
                let SelectEvent::Confirm(label) = event;
                let picked = label.as_ref().and_then(|label| {
                    lookup
                        .iter()
                        .find(|(_, l)| l.as_str() == label.as_ref())
                        .map(|(value, _)| value.clone())
                });
                this(view).selected = picked;
                changed(view, cx);
            },
        );
        self.state = Some(state);
        self.built_from = options.to_vec();
        self._subscription = Some(subscription);
    }

    pub fn render(&self) -> impl IntoElement {
        div().w(px(self.width)).flex_shrink_0().children(
            self.state
                .as_ref()
                .map(|state| pick(state, self.all, ControlSize::Sm)),
        )
    }
}
