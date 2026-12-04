//! The tokens and components every FULI page is built from. Pages use these and
//! nothing else for colour, size, type and motion.

pub mod brand;
pub mod controls;
pub mod i18n;
pub mod icons;
pub mod inline_edit;
pub mod loading_mark;
pub mod motion;
pub mod overlays;
pub mod page;
pub mod primitives;
pub mod theme;
pub mod title_bar;
pub mod tokens;

pub use brand::{FuliAssets, icon, loading_row, logo_mark, wordmark};
pub use i18n::Locale;
pub use inline_edit::InlineEdit;
pub use loading_mark::{LoadingSize, loading_mark};
pub use motion::{stagger, view_transition};
pub use overlays::{DialogParts, Dismiss, DrawerParts, dialog, drawer, toast};
pub use page::{page, page_header, sidebar_layout};
pub use primitives::badges::{Tone, badge, stat_tile};
pub use primitives::buttons::{ButtonKind, button, icon_button};
pub use primitives::inputs::{
    InputEvent, InputState, TextareaState, checkbox, control_row, form_field, switch, tab,
    text_area, text_input,
};
pub use primitives::nav::nav_item;
pub use primitives::surfaces::{
    card, divider, empty_line, field, group_label, labelled_row, quote, row_card, row_meta,
    row_title, scroll_area, text_block,
};
pub use theme::apply_fuli_theme;
pub use title_bar::{TitleBar, window_options};
pub use tokens::{ControlSize, colors, layout, typography};
