//! Design tokens: the only place colours, sizes and type steps are written down.
//! Pages never use a raw colour or a raw control height; they ask for these.

use gpui_kit::{BoxShadow, FontWeight, Pixels, Rgba, hsla, point, px, rgb, rgba};

/// One full set of colours. Only the light set exists today; a dark set would be a
/// second `Palette` value read through [`active`], with no change to any page.
pub struct Palette {
    pub canvas: u32,
    pub surface: u32,
    pub subtle: u32,
    pub hover: u32,
    pub pressed: u32,
    pub ink: u32,
    pub ink_hover: u32,
    pub muted: u32,
    pub gold: u32,
    pub border: u32,
    pub control_border: u32,
    pub success: u32,
    pub success_bg: u32,
    pub warning: u32,
    pub warning_bg: u32,
    pub danger: u32,
    pub danger_bg: u32,
    pub danger_border: u32,
}

/// Warm neutral canvas, white hairline cards, near-black ink for the main action, muted
/// gold for what grows, crimson only for hard rules and erasing.
pub const LIGHT: Palette = Palette {
    canvas: 0xf2f2ef,
    surface: 0xffffff,
    subtle: 0xf7f7f4,
    hover: 0xededec,
    pressed: 0xe4e1d8,
    ink: 0x17171a,
    ink_hover: 0x2c2c31,
    muted: 0x66666d,
    gold: 0xa8824a,
    border: 0xe6e6e1,
    control_border: 0xc4c4bd,
    success: 0x087b63,
    success_bg: 0xe6f4ef,
    warning: 0x92400e,
    warning_bg: 0xfef3c7,
    danger: 0xb42318,
    danger_bg: 0xfef2f2,
    danger_border: 0xfecdca,
};

/// The palette in use. The window exposes no switch; this is where one would read it.
pub fn active() -> &'static Palette {
    &LIGHT
}

pub mod colors {
    use super::*;

    pub fn canvas() -> Rgba {
        rgb(active().canvas)
    }
    pub fn surface() -> Rgba {
        rgb(active().surface)
    }
    pub fn subtle() -> Rgba {
        rgb(active().subtle)
    }
    pub fn hover() -> Rgba {
        rgb(active().hover)
    }
    pub fn pressed() -> Rgba {
        rgb(active().pressed)
    }
    pub fn ink() -> Rgba {
        rgb(active().ink)
    }
    pub fn ink_hover() -> Rgba {
        rgb(active().ink_hover)
    }
    pub fn muted() -> Rgba {
        rgb(active().muted)
    }
    pub fn gold() -> Rgba {
        rgb(active().gold)
    }
    pub fn gold_soft() -> Rgba {
        rgba((active().gold << 8) | 0x24)
    }
    pub fn border() -> Rgba {
        rgb(active().border)
    }
    pub fn control_border() -> Rgba {
        rgb(active().control_border)
    }
    pub fn success() -> Rgba {
        rgb(active().success)
    }
    pub fn success_bg() -> Rgba {
        rgb(active().success_bg)
    }
    pub fn warning() -> Rgba {
        rgb(active().warning)
    }
    pub fn warning_bg() -> Rgba {
        rgb(active().warning_bg)
    }
    pub fn danger() -> Rgba {
        rgb(active().danger)
    }
    pub fn danger_bg() -> Rgba {
        rgb(active().danger_bg)
    }
    pub fn danger_border() -> Rgba {
        rgb(active().danger_border)
    }
    /// The dim layer behind a dialog or drawer.
    pub fn backdrop() -> Rgba {
        rgba((active().ink << 8) | 0x38)
    }
    /// Frosted glass for everything that floats over the page: toasts, drawer headers,
    /// dialogs. GPUI has no backdrop blur, so the glass is a near-opaque warm white with
    /// a soft edge and shadow; it reads as glass without costing a blur pass.
    pub fn glass() -> Rgba {
        rgba(0xfbfbf8eb)
    }
    pub fn glass_border() -> Rgba {
        rgba(0xffffffcc)
    }
    /// Fully transparent, for layers that only carry hover state.
    pub fn clear() -> Rgba {
        rgba(0x00000000)
    }
}

/// Corner radii and the 4px spacing steps pages use.
pub mod layout {
    use super::*;

    pub fn radius_control() -> Pixels {
        px(8.0)
    }
    pub fn radius_card() -> Pixels {
        px(14.0)
    }
    pub fn radius_dialog() -> Pixels {
        px(20.0)
    }
    pub fn radius_pill() -> Pixels {
        px(999.0)
    }
    /// Space around page content.
    pub fn page_pad() -> Pixels {
        px(24.0)
    }
    /// Space between cards and groups.
    pub fn gap_group() -> Pixels {
        px(16.0)
    }
    /// Width of the left navigation.
    pub fn sidebar_width() -> Pixels {
        px(196.0)
    }
    /// Width of the right-hand drawer.
    pub fn drawer_width() -> Pixels {
        px(480.0)
    }
}

/// The type ladder: page title 18/600 > row 14/500 > group label 12 muted. Body text is
/// 13/400 and never bolder than 600.
pub mod typography {
    use super::*;

    pub fn page_title_size() -> Pixels {
        px(18.0)
    }
    pub fn row_size() -> Pixels {
        px(14.0)
    }
    pub fn body_size() -> Pixels {
        px(13.0)
    }
    pub fn group_size() -> Pixels {
        px(12.0)
    }

    pub const WEIGHT_REGULAR: FontWeight = FontWeight::NORMAL;
    pub const WEIGHT_MEDIUM: FontWeight = FontWeight::MEDIUM;
    pub const WEIGHT_STRONG: FontWeight = FontWeight::SEMIBOLD;
}

/// Shadows for floating surfaces, from a light lift to a dialog.
pub mod elevation {
    use super::*;

    pub fn float() -> Vec<BoxShadow> {
        vec![BoxShadow {
            inset: false,
            color: hsla(0.0, 0.0, 0.09, 0.13),
            offset: point(px(0.0), px(8.0)),
            blur_radius: px(24.0),
            spread_radius: px(0.0),
        }]
    }

    pub fn lift() -> Vec<BoxShadow> {
        vec![BoxShadow {
            inset: false,
            color: hsla(0.0, 0.0, 0.09, 0.06),
            offset: point(px(0.0), px(2.0)),
            blur_radius: px(8.0),
            spread_radius: px(0.0),
        }]
    }
}

/// Three control heights (`sm 30 / md 36 / lg 44`). Controls side by side in one row
/// use the same size, so they share one height and one centre line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlSize {
    Sm,
    Md,
    Lg,
}

impl ControlSize {
    pub fn height(self) -> Pixels {
        match self {
            Self::Sm => px(30.0),
            Self::Md => px(36.0),
            Self::Lg => px(44.0),
        }
    }

    pub fn padding_x(self) -> Pixels {
        match self {
            Self::Sm => px(10.0),
            Self::Md => px(14.0),
            Self::Lg => px(20.0),
        }
    }

    pub fn font_size(self) -> Pixels {
        match self {
            Self::Sm => typography::group_size(),
            Self::Md => typography::body_size(),
            Self::Lg => typography::row_size(),
        }
    }

    pub fn icon_size(self) -> f32 {
        match self {
            Self::Sm => 14.0,
            Self::Md => 16.0,
            Self::Lg => 18.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_sizes_follow_the_30_36_44_scale() {
        assert_eq!(ControlSize::Sm.height(), px(30.0));
        assert_eq!(ControlSize::Md.height(), px(36.0));
        assert_eq!(ControlSize::Lg.height(), px(44.0));
        for size in [ControlSize::Sm, ControlSize::Md, ControlSize::Lg] {
            assert!(size.font_size() < size.height());
            assert!(px(size.icon_size()) < size.height());
        }
    }

    #[test]
    fn the_type_ladder_steps_down_from_title_to_group_label() {
        assert_eq!(typography::page_title_size(), px(18.0));
        assert_eq!(typography::row_size(), px(14.0));
        assert_eq!(typography::group_size(), px(12.0));
        assert!(typography::page_title_size() > typography::row_size());
        assert!(typography::row_size() > typography::body_size());
        assert!(typography::body_size() > typography::group_size());
        const { assert!(typography::WEIGHT_STRONG.0 <= 600.0) };
    }

    #[test]
    fn the_light_palette_keeps_its_brand_colours_and_readable_ink() {
        assert_eq!(LIGHT.canvas, 0xf2f2ef);
        assert_eq!(LIGHT.ink, 0x17171a);
        assert_eq!(LIGHT.gold, 0xa8824a);
        assert_eq!(LIGHT.danger, 0xb42318);
        // Ink on the canvas has to stay far apart in lightness.
        let lightness = |hex: u32| {
            let (r, g, b) = ((hex >> 16) & 0xff, (hex >> 8) & 0xff, hex & 0xff);
            (r + g + b) as f32 / (3.0 * 255.0)
        };
        assert!(lightness(LIGHT.canvas) - lightness(LIGHT.ink) > 0.8);
        assert!(lightness(LIGHT.surface) - lightness(LIGHT.muted) > 0.5);
        // Glass stays mostly opaque so text over a busy page stays readable.
        assert!((colors::glass().a) > 0.85);
        assert_eq!(colors::gold_soft().a, 0x24 as f32 / 255.0);
    }
}
