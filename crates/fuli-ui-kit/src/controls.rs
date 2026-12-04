//! A drop-down to pick one of a list of names (a project filter, a source filter),
//! on the `ControlSize` scale. Built on the component library's keyboard-ready select.

use gpui_kit::{
    IntoElement, SharedString, Styled,
    component::select::{SearchableVec, Select, SelectState},
};

pub use gpui_kit::component::IndexPath;
pub use gpui_kit::component::select::SelectEvent;

use crate::tokens::ControlSize;

/// The options of a pick list: plain labels.
pub type Choices = SearchableVec<SharedString>;
pub type PickState = SelectState<Choices>;

pub fn choices<I, S>(items: I) -> Choices
where
    I: IntoIterator<Item = S>,
    S: Into<SharedString>,
{
    SearchableVec::new(items.into_iter().map(Into::into).collect::<Vec<_>>())
}

/// The drop-down itself. Its width is the caller's; its height is the control size.
pub fn pick(
    state: &gpui_kit::Entity<PickState>,
    placeholder: impl Into<SharedString>,
    size: ControlSize,
) -> impl IntoElement {
    Select::new(state).placeholder(placeholder).h(size.height())
}
