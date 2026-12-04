//! Brand assets the window ships with: the logo mark, the English wordmark, the icon
//! set, and the loading row (animated mark + a label naming what is being waited for).
//! Single source: the workspace `brand/` folder, embedded so the binary runs from anywhere.
//!
//! Fonts: the window uses the platform's own interface font through GPUI and bundles
//! none. Nothing here may name a commercial font.

use std::borrow::Cow;
use std::sync::{Arc, OnceLock};

use gpui_kit::{
    AnyElement, AssetSource, ElementId, Hsla, Image, ImageFormat, IntoElement, ParentElement,
    Result, SharedString, Styled, div, img, px, svg,
};

use crate::loading_mark::{LoadingSize, loading_mark};
use crate::tokens::{colors, typography};

const MARK_COLOR_PNG: &[u8] = include_bytes!("../../../brand/png/mark/fuli-mark-color-512.png");
const WORDMARK_EN_SVG: &[u8] = include_bytes!("../../../brand/svg/wordmark/fuli-wordmark-en.svg");
const WORDMARK_EN_PATH: &str = "brand/fuli-wordmark-en.svg";

/// Serves the embedded wordmark plus the bundled Lucide icon set.
#[derive(Clone, Copy, Debug, Default)]
pub struct FuliAssets;

impl AssetSource for FuliAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match path {
            WORDMARK_EN_PATH => Ok(Some(Cow::Borrowed(WORDMARK_EN_SVG))),
            _ => gpui_kit::assets::AllAssets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut items = gpui_kit::assets::AllAssets.list(path).unwrap_or_default();
        if WORDMARK_EN_PATH.starts_with(path) {
            items.push(WORDMARK_EN_PATH.into());
        }
        Ok(items)
    }
}

fn mark_image() -> Arc<Image> {
    static CACHE: OnceLock<Arc<Image>> = OnceLock::new();
    Arc::clone(
        CACHE
            .get_or_init(|| Arc::new(Image::from_bytes(ImageFormat::Png, MARK_COLOR_PNG.to_vec()))),
    )
}

/// An outline icon from the bundled set (`"layout-dashboard"`, `"settings"`…).
pub fn icon(name: &str, size_px: f32, color: impl Into<Hsla>) -> AnyElement {
    svg()
        .path(format!("icons/{name}.svg"))
        .size(px(size_px))
        .flex_shrink_0()
        .text_color(color.into())
        .into_any_element()
}

/// The full-colour logo mark.
pub fn logo_mark(size_px: f32) -> AnyElement {
    img(mark_image())
        .size(px(size_px))
        .flex_shrink_0()
        .into_any_element()
}

/// The `FULI` wordmark (782 × 236) in ink.
pub fn wordmark(height_px: f32) -> AnyElement {
    svg()
        .path(WORDMARK_EN_PATH)
        .w(px(height_px * (782.0 / 236.0)))
        .h(px(height_px))
        .flex_shrink_0()
        .text_color(colors::ink())
        .into_any_element()
}

/// The loading row: animated mark plus a label that names the real action and object
/// ("正在读取看板"). No box of its own, so it sits in a page or a card without a frame.
pub fn loading_row(
    id: impl Into<ElementId>,
    size: LoadingSize,
    label: impl Into<SharedString>,
) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(10.0))
        .child(loading_mark(id, size))
        .child(
            div()
                .text_size(typography::body_size())
                .font_weight(typography::WEIGHT_MEDIUM)
                .text_color(colors::muted())
                .child(label.into()),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wordmark_and_the_icons_the_window_uses_are_served() {
        assert!(FuliAssets.load(WORDMARK_EN_PATH).unwrap().is_some());
        for name in crate::icons::ALL {
            assert!(
                FuliAssets
                    .load(&format!("icons/{name}.svg"))
                    .unwrap()
                    .is_some(),
                "icon {name} is missing from the bundled set"
            );
        }
        assert!(
            FuliAssets
                .list("brand/")
                .unwrap()
                .iter()
                .any(|p| p == WORDMARK_EN_PATH)
        );
    }
}
