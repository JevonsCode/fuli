//! Design tokens: the only place colours, sizes and type steps are written down.
//! Pages never use a raw colour or a raw control height; they ask for these.

use gpui_kit::{BoxShadow, FontWeight, Pixels, Rgba, hsla, point, px, rgb, rgba};

/// One full set of colours. Only the light set exists today; a dark set would be a
/// second `Palette` value read through [`active`], with no change to any page.
pub struct Palette {
    pub canvas: u32,
    pub surface: u32,
    pub ink: u32,
    pub ink_hover: u32,
    pub secondary: u32,
    pub muted: u32,
    pub gold: u32,
    pub success: u32,
    pub success_bg: u32,
    pub warning: u32,
    pub warning_bg: u32,
    pub danger: u32,
    pub danger_bg: u32,
    pub danger_border: u32,
}

/// Glass: a cool, see-through window with panels of translucent white layered on it,
/// each layer a little brighter than the one under it. Near-black ink for the main
/// action, muted gold for what grows, crimson only for hard rules and erasing. Fills
/// that sit on glass (hover, insets, hairlines) are thin washes of ink, so they read the
/// same whatever shows through.
pub const LIGHT: Palette = Palette {
    canvas: 0xf1f2f5,
    surface: 0xffffff,
    ink: 0x17171a,
    ink_hover: 0x2c2c31,
    secondary: 0x4b4b52,
    muted: 0x66666d,
    gold: 0xa8824a,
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

/// Whether the system blurs what is behind the window. Where it does, the window itself
/// is glass; elsewhere it is the plain canvas and only the panels are layered.
pub fn glass_window() -> bool {
    cfg!(any(target_os = "windows", target_os = "macos"))
}

pub mod colors {
    use super::*;

    /// `hex` at `alpha` of 255.
    fn wash(hex: u32, alpha: u32) -> Rgba {
        rgba((hex << 8) | alpha)
    }

    /// What fills the window behind everything: a see-through wash where the system
    /// blurs what is behind the window, the plain canvas elsewhere.
    pub fn window() -> Rgba {
        match glass_window() {
            true => wash(active().canvas, 0xc7),
            false => rgb(active().canvas),
        }
    }
    /// The sheet the current page lies on: the first layer of glass over the window.
    pub fn sheet() -> Rgba {
        wash(active().surface, 0x8c)
    }
    /// Cards and rows: the second layer, brighter than the sheet under them.
    pub fn card() -> Rgba {
        wash(active().surface, 0xc2)
    }
    /// Solid white: text on ink, the switch knob, menus that must hide what is under them.
    pub fn surface() -> Rgba {
        rgb(active().surface)
    }
    /// A quiet inset (quoted words, a neutral badge).
    pub fn subtle() -> Rgba {
        wash(active().ink, 0x0b)
    }
    pub fn hover() -> Rgba {
        wash(active().ink, 0x12)
    }
    pub fn pressed() -> Rgba {
        wash(active().ink, 0x1c)
    }
    pub fn ink() -> Rgba {
        rgb(active().ink)
    }
    pub fn ink_hover() -> Rgba {
        rgb(active().ink_hover)
    }
    /// Text that is not the point of its row but still has to read on bare glass
    /// (navigation that is not the current page).
    pub fn secondary() -> Rgba {
        rgb(active().secondary)
    }
    pub fn muted() -> Rgba {
        rgb(active().muted)
    }
    pub fn gold() -> Rgba {
        rgb(active().gold)
    }
    pub fn gold_soft() -> Rgba {
        wash(active().gold, 0x24)
    }
    /// The hairline between things on one surface.
    pub fn border() -> Rgba {
        wash(active().ink, 0x14)
    }
    /// The edge of a control (a field, an outlined button).
    pub fn control_border() -> Rgba {
        wash(active().ink, 0x2b)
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
        wash(active().ink, 0x24)
    }
    /// What floats over the page: toasts, drawers, dialogs. GPUI blurs only what is
    /// behind the window, not what is under a panel inside it, and see-through there
    /// would put text over text. So these panels are solid; their glass is the bright
    /// rim, the large corners and the shadow.
    pub fn glass() -> Rgba {
        rgb(0xfbfbfd)
    }
    /// The bright rim of a glass panel, as if light caught its edge.
    pub fn glass_border() -> Rgba {
        rgba(0xffffffd9)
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
        px(10.0)
    }
    pub fn radius_card() -> Pixels {
        px(16.0)
    }
    /// The page sheet and the drawer: the large panels of the window.
    pub fn radius_sheet() -> Pixels {
        px(18.0)
    }
    pub fn radius_dialog() -> Pixels {
        px(24.0)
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
    /// The gap between the window edge and the panels floating in it.
    pub fn frame_gap() -> Pixels {
        px(8.0)
    }
    /// Width of the left navigation.
    pub fn sidebar_width() -> Pixels {
        px(204.0)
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

    fn shadow(alpha: f32, y: f32, blur: f32) -> BoxShadow {
        BoxShadow {
            inset: false,
            color: hsla(0.0, 0.0, 0.09, alpha),
            offset: point(px(0.0), px(y)),
            blur_radius: px(blur),
            spread_radius: px(0.0),
        }
    }

    /// A panel floating over the page: a wide soft shadow with a tight one at its edge.
    pub fn float() -> Vec<BoxShadow> {
        vec![shadow(0.16, 16.0, 48.0), shadow(0.06, 2.0, 6.0)]
    }

    /// What is picked or hovered rises a little.
    pub fn lift() -> Vec<BoxShadow> {
        vec![shadow(0.07, 3.0, 10.0), shadow(0.05, 0.0, 1.0)]
    }

    /// The faint edge of a card on glass. A shadow also darkens what is see-through
    /// above it, so this one stays barely there.
    pub fn card() -> Vec<BoxShadow> {
        vec![shadow(0.04, 1.0, 3.0)]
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
        assert!(lightness(LIGHT.muted) > lightness(LIGHT.secondary));
        // What floats over the page is solid, so text under it never shows through.
        assert_eq!(colors::glass().a, 1.0);
        // The layers on the window are see-through, each brighter than the one under it.
        assert!(colors::window().a <= 1.0);
        assert!(colors::sheet().a < colors::card().a);
        assert!(colors::card().a < 1.0);
        // A wash of ink stays a wash: it tints the glass, it never covers it.
        for wash in [
            colors::subtle(),
            colors::hover(),
            colors::pressed(),
            colors::border(),
        ] {
            assert!(wash.a < 0.15);
        }
        assert_eq!(colors::gold_soft().a, 0x24 as f32 / 255.0);
    }
}
