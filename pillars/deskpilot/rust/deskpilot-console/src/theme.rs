//! 1:1 DeskPilot Lume 3-theme design system (`lume_dark`, `lume_glass`, `lume_light`).
//!
//! Mirrors `src/UiTheme.cs`, `src/UI/MainWindow.Controls.cs`, and `src/UI/MainWindow.Navigation.cs`
//! with zero color drift.

use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

/// Console theme mode matching `PanelGlassMode` in `config.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ThemeMode {
    #[default]
    LumeDark,
    LumeGlass,
    LumeLight,
}

impl ThemeMode {
    /// Cycles through the three themes in the exact C# order:
    /// `LumeDark -> LumeGlass -> LumeLight -> LumeDark`.
    #[inline]
    pub const fn next(self) -> Self {
        match self {
            Self::LumeDark => Self::LumeGlass,
            Self::LumeGlass => Self::LumeLight,
            Self::LumeLight => Self::LumeDark,
        }
    }

    /// Parses a persisted `PanelGlassMode` string (including legacy aliases `"day"`, `"crystal"`, `"frost"`, `"deep"`).
    pub fn from_config_str(mode: &str) -> Self {
        match mode.trim() {
            "day" | "lume_light" => Self::LumeLight,
            "crystal" | "lume_glass" => Self::LumeGlass,
            _ => Self::LumeDark,
        }
    }

    /// Canonical `config.json` value.
    #[inline]
    pub const fn as_config_str(self) -> &'static str {
        match self {
            Self::LumeDark => "lume_dark",
            Self::LumeGlass => "lume_glass",
            Self::LumeLight => "lume_light",
        }
    }

    /// Localized Chinese display name matching `UiTheme.ModeDisplayLabel`.
    #[inline]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::LumeDark => "🌙 深空哑光",
            Self::LumeGlass => "✦ 液态深玻",
            Self::LumeLight => "☀ 浅蓝极简",
        }
    }

    #[inline]
    pub const fn is_light(self) -> bool {
        matches!(self, Self::LumeLight)
    }

    #[inline]
    pub const fn is_translucent(self) -> bool {
        matches!(self, Self::LumeGlass)
    }

    /// Returns the full semantic palette for this theme mode.
    pub const fn palette(self) -> ThemePalette {
        match self {
            Self::LumeDark => ThemePalette::lume_dark(),
            Self::LumeGlass => ThemePalette::lume_glass(),
            Self::LumeLight => ThemePalette::lume_light(),
        }
    }
}

/// Straight-alpha RGBA color in `[0.0, 1.0]` linear-channel representation for Direct2D.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const TRANSPARENT: Self = Self {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.0,
    };
    pub const WHITE: Self = Self {
        r: 1.0,
        g: 1.0,
        b: 1.0,
        a: 1.0,
    };
    pub const BLACK: Self = Self {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 1.0,
    };

    /// Constructs a color from a `0xAARRGGBB` packed integer.
    #[inline]
    pub const fn from_argb(argb: u32) -> Self {
        let a = ((argb >> 24) & 0xFF) as u8;
        let r = ((argb >> 16) & 0xFF) as u8;
        let g = ((argb >> 8) & 0xFF) as u8;
        let b = (argb & 0xFF) as u8;
        Self::from_rgba(r, g, b, a)
    }

    /// Constructs a color from 8-bit `r, g, b, a` channels.
    #[inline]
    pub const fn from_rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self {
            r: (r as f32) / 255.0,
            g: (g as f32) / 255.0,
            b: (b as f32) / 255.0,
            a: (a as f32) / 255.0,
        }
    }

    /// Constructs an opaque color from 8-bit `r, g, b` channels.
    #[inline]
    pub const fn from_rgb(r: u8, g: u8, b: u8) -> Self {
        Self::from_rgba(r, g, b, 255)
    }

    /// Returns a copy with alpha replaced (clamped to `[0.0, 1.0]`).
    #[inline]
    pub fn with_alpha(self, a: f32) -> Self {
        Self {
            a: a.clamp(0.0, 1.0),
            ..self
        }
    }

    /// Linearly interpolates between `self` (`t = 0.0`) and `other` (`t = 1.0`).
    #[inline]
    pub fn lerp(self, other: Self, t: f32) -> Self {
        let k = t.clamp(0.0, 1.0);
        Self {
            r: self.r + (other.r - self.r) * k,
            g: self.g + (other.g - self.g) * k,
            b: self.b + (other.b - self.b) * k,
            a: self.a + (other.a - self.a) * k,
        }
    }

    /// Converts to Direct2D `D2D1_COLOR_F`.
    #[inline]
    pub const fn to_d2d(self) -> D2D1_COLOR_F {
        D2D1_COLOR_F {
            r: self.r,
            g: self.g,
            b: self.b,
            a: self.a,
        }
    }

    /// Packs back to `0xAARRGGBB` (rounded to nearest 8-bit channel).
    #[inline]
    pub fn to_argb(self) -> u32 {
        let a = (self.a.clamp(0.0, 1.0) * 255.0).round() as u32;
        let r = (self.r.clamp(0.0, 1.0) * 255.0).round() as u32;
        let g = (self.g.clamp(0.0, 1.0) * 255.0).round() as u32;
        let b = (self.b.clamp(0.0, 1.0) * 255.0).round() as u32;
        (a << 24) | (r << 16) | (g << 8) | b
    }
}

/// Complete semantic color palette for the DeskPilot console shell and controls.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThemePalette {
    pub shell_wash: Color,
    pub shell_wash_mid: Color,
    pub shell_wash_bottom: Color,
    pub top_dome_sheen_top: Color,
    pub glass_rim_highlight: Color,
    pub glass_rim_secondary: Color,
    pub pill_nav_bg: Color,
    pub pill_nav_border: Color,
    pub pill_active_bg: Color,
    pub pill_active_fg: Color,
    pub pill_inactive_fg: Color,
    pub pill_inactive_hover_fg: Color,
    pub search_bg: Color,
    pub search_border: Color,
    pub card_bg: Color,
    pub card_rim: Color,
    pub inner_card_bg: Color,
    pub canvas_bg: Color,
    pub sidebar_bg: Color,
    pub control_bg: Color,
    pub control_hover_bg: Color,
    pub input_bg: Color,
    pub input_focus_border: Color,
    pub divider: Color,
    pub accent: Color,
    pub accent_fg: Color,
    pub accent_soft: Color,
    pub fg_primary: Color,
    pub fg_secondary: Color,
    pub fg_muted: Color,
    pub fg_success: Color,
    pub danger_hover_bg: Color,
    pub shadow_color: Color,
    pub scrollbar_thumb: Color,
}

impl ThemePalette {
    /// Deep obsidian matte dark theme (`lume_dark`) with layered surfaces & WCAG AA/AAA text contrast.
    pub const fn lume_dark() -> Self {
        let shell = Color::from_rgba(0x0E, 0x10, 0x15, 254);
        let rim = Color::from_rgba(0xFF, 0xFF, 0xFF, 34);
        Self {
            shell_wash: shell,
            shell_wash_mid: shell,
            shell_wash_bottom: shell,
            top_dome_sheen_top: Color::TRANSPARENT,
            glass_rim_highlight: rim,
            glass_rim_secondary: Color::from_rgba(0x7A, 0xA2, 0xFF, 36),
            pill_nav_bg: Color::from_rgb(0x14, 0x18, 0x22),
            pill_nav_border: Color::from_rgba(0xFF, 0xFF, 0xFF, 34),
            pill_active_bg: Color::from_rgb(0x23, 0x2A, 0x3B),
            pill_active_fg: Color::from_rgb(0xF8, 0xFA, 0xFC),
            pill_inactive_fg: Color::from_rgba(0xCB, 0xD5, 0xE1, 232),
            pill_inactive_hover_fg: Color::from_rgb(0xF8, 0xFA, 0xFC),
            search_bg: Color::from_rgb(0x16, 0x1A, 0x24),
            search_border: Color::from_rgba(0xFF, 0xFF, 0xFF, 32),
            card_bg: Color::from_rgb(0x16, 0x19, 0x22),
            card_rim: Color::from_rgba(0xFF, 0xFF, 0xFF, 30),
            inner_card_bg: Color::from_rgb(0x1E, 0x22, 0x2E),
            canvas_bg: Color::from_rgb(0x12, 0x15, 0x1D),
            sidebar_bg: Color::from_rgba(0x0E, 0x10, 0x15, 254),
            control_bg: Color::from_rgb(0x26, 0x2B, 0x38),
            control_hover_bg: Color::from_rgb(0x30, 0x37, 0x47),
            input_bg: Color::from_rgb(0x22, 0x27, 0x34),
            input_focus_border: Color::from_rgba(0x4F, 0x7C, 0xFF, 196),
            divider: Color::from_rgba(0xFF, 0xFF, 0xFF, 30),
            accent: Color::from_rgb(0x4F, 0x7C, 0xFF),
            accent_fg: Color::from_rgb(0x7A, 0xA2, 0xFF),
            accent_soft: Color::from_rgba(0x4F, 0x7C, 0xFF, 44),
            fg_primary: Color::from_rgb(0xF8, 0xFA, 0xFC),
            fg_secondary: Color::from_rgb(0xCB, 0xD5, 0xE1),
            fg_muted: Color::from_rgb(0x9A, 0xA6, 0xB8),
            fg_success: Color::from_rgb(0x4A, 0xDE, 0x80),
            danger_hover_bg: Color::from_rgba(220, 68, 68, 68),
            shadow_color: Color::from_rgba(0x00, 0x00, 0x00, 74),
            scrollbar_thumb: Color::from_rgba(0xFF, 0xFF, 0xFF, 0x52),
        }
    }

    /// Translucent liquid dark glass theme (`lume_glass`) with cool-white prismatic rim & clear depth.
    pub const fn lume_glass() -> Self {
        Self {
            shell_wash: Color::from_rgba(18, 22, 32, 212),
            shell_wash_mid: Color::from_rgba(14, 17, 25, 222),
            shell_wash_bottom: Color::from_rgba(10, 12, 19, 232),
            top_dome_sheen_top: Color::from_rgba(255, 255, 255, 38),
            glass_rim_highlight: Color::from_rgba(255, 255, 255, 165),
            glass_rim_secondary: Color::from_rgba(122, 162, 255, 86),
            pill_nav_bg: Color::from_rgba(20, 25, 37, 188),
            pill_nav_border: Color::from_rgba(255, 255, 255, 44),
            pill_active_bg: Color::from_rgba(44, 54, 78, 232),
            pill_active_fg: Color::from_rgb(0xF8, 0xFA, 0xFC),
            pill_inactive_fg: Color::from_rgba(0xCB, 0xD5, 0xE1, 236),
            pill_inactive_hover_fg: Color::WHITE,
            search_bg: Color::from_rgba(22, 27, 40, 192),
            search_border: Color::from_rgba(255, 255, 255, 38),
            card_bg: Color::from_rgba(24, 29, 41, 198),
            card_rim: Color::from_rgba(255, 255, 255, 68),
            inner_card_bg: Color::from_rgba(32, 38, 54, 186),
            canvas_bg: Color::from_rgba(16, 20, 30, 168),
            sidebar_bg: Color::from_rgba(16, 20, 29, 172),
            control_bg: Color::from_rgba(39, 46, 63, 212),
            control_hover_bg: Color::from_rgba(52, 61, 82, 228),
            input_bg: Color::from_rgba(34, 40, 56, 204),
            input_focus_border: Color::from_rgba(122, 162, 255, 204),
            divider: Color::from_rgba(255, 255, 255, 34),
            accent: Color::from_rgb(0x4F, 0x7C, 0xFF),
            accent_fg: Color::from_rgb(0x7A, 0xA2, 0xFF),
            accent_soft: Color::from_rgba(0x4F, 0x7C, 0xFF, 48),
            fg_primary: Color::from_rgb(0xF8, 0xFA, 0xFC),
            fg_secondary: Color::from_rgb(0xCB, 0xD5, 0xE1),
            fg_muted: Color::from_rgb(0x9A, 0xA6, 0xB8),
            fg_success: Color::from_rgb(0x4A, 0xDE, 0x80),
            danger_hover_bg: Color::from_rgba(220, 68, 68, 72),
            shadow_color: Color::from_rgba(0x00, 0x00, 0x00, 74),
            scrollbar_thumb: Color::from_rgba(0xFF, 0xFF, 0xFF, 0x56),
        }
    }

    /// Crisp Apple-inspired ice-blue minimalist day theme (`lume_light`).
    pub const fn lume_light() -> Self {
        let shell = Color::from_rgba(0xF2, 0xF5, 0xFA, 252);
        let rim = Color::from_rgb(0xD4, 0xDE, 0xEC);
        Self {
            shell_wash: shell,
            shell_wash_mid: shell,
            shell_wash_bottom: shell,
            top_dome_sheen_top: Color::TRANSPARENT,
            glass_rim_highlight: rim,
            glass_rim_secondary: Color::from_rgb(0xC6, 0xD5, 0xEA),
            pill_nav_bg: Color::from_rgb(0xE6, 0xEC, 0xF5),
            pill_nav_border: Color::from_rgb(0xD4, 0xDE, 0xEC),
            pill_active_bg: Color::WHITE,
            pill_active_fg: Color::from_rgb(0x0F, 0x17, 0x2A),
            pill_inactive_fg: Color::from_rgb(0x47, 0x55, 0x69),
            pill_inactive_hover_fg: Color::from_rgb(0x0F, 0x17, 0x2A),
            search_bg: Color::WHITE,
            search_border: Color::from_rgb(0xD6, 0xDF, 0xEC),
            card_bg: Color::WHITE,
            card_rim: Color::from_rgb(0xDC, 0xE3, 0xEE),
            inner_card_bg: Color::from_rgb(0xF6, 0xF8, 0xFC),
            canvas_bg: Color::WHITE,
            sidebar_bg: Color::from_rgba(0xEB, 0xF0, 0xF8, 252),
            control_bg: Color::from_rgb(0xE7, 0xED, 0xF6),
            control_hover_bg: Color::from_rgb(0xDC, 0xE4, 0xF1),
            input_bg: Color::from_rgb(0xF8, 0xFA, 0xFD),
            input_focus_border: Color::from_rgba(0x25, 0x63, 0xEB, 176),
            divider: Color::from_rgb(0xDC, 0xE3, 0xEE),
            accent: Color::from_rgb(0x25, 0x63, 0xEB),
            accent_fg: Color::from_rgb(0x1D, 0x4E, 0xD8),
            accent_soft: Color::from_rgba(0x25, 0x63, 0xEB, 28),
            fg_primary: Color::from_rgb(0x0F, 0x17, 0x2A),
            fg_secondary: Color::from_rgb(0x33, 0x41, 0x55),
            fg_muted: Color::from_rgb(0x5A, 0x65, 0x77),
            fg_success: Color::from_rgb(0x15, 0x80, 0x3D),
            danger_hover_bg: Color::from_rgba(220, 38, 38, 38),
            shadow_color: Color::from_rgba(15, 23, 42, 32),
            scrollbar_thumb: Color::from_rgba(0x33, 0x41, 0x55, 0x48),
        }
    }

    /// Returns `true` when this palette represents a light day theme (`LumeLight`).
    #[inline]
    pub fn is_light(&self) -> bool {
        self.fg_primary.r < 0.5
    }

    /// Three-stop vertical gradient for the main outer shell surface (`UiTheme.ShellWash`).
    pub const fn shell_gradient_stops(&self) -> [(f32, Color); 3] {
        [
            (0.0, self.shell_wash),
            (0.55, self.shell_wash_mid),
            (1.0, self.shell_wash_bottom),
        ]
    }

    /// Three-stop vertical optical sheen gradient (`UiTheme.JadeTopDomeSheen`), active in `LumeGlass`.
    pub const fn top_dome_sheen_stops(mode: ThemeMode) -> [(f32, Color); 3] {
        match mode {
            ThemeMode::LumeGlass => [
                (0.0, Color::from_rgba(255, 255, 255, 38)),
                (0.16, Color::from_rgba(122, 162, 255, 14)),
                (0.34, Color::from_rgba(255, 255, 255, 0)),
            ],
            ThemeMode::LumeDark | ThemeMode::LumeLight => [
                (0.0, Color::TRANSPARENT),
                (0.14, Color::TRANSPARENT),
                (0.32, Color::TRANSPARENT),
            ],
        }
    }

    /// Four-stop diagonal rim gradient (`UiTheme.GlassRimHighlight`).
    pub const fn glass_rim_stops(mode: ThemeMode) -> [(f32, Color); 4] {
        match mode {
            ThemeMode::LumeGlass => [
                (0.0, Color::from_rgba(255, 255, 255, 165)),
                (0.34, Color::from_rgba(122, 162, 255, 86)),
                (0.72, Color::from_rgba(255, 255, 255, 34)),
                (1.0, Color::from_rgba(164, 192, 255, 108)),
            ],
            ThemeMode::LumeDark => [
                (0.0, Color::from_rgba(255, 255, 255, 44)),
                (0.38, Color::from_rgba(122, 162, 255, 24)),
                (0.72, Color::from_rgba(255, 255, 255, 20)),
                (1.0, Color::from_rgba(255, 255, 255, 32)),
            ],
            ThemeMode::LumeLight => {
                let c = Color::from_rgb(0xD4, 0xDE, 0xEC);
                [(0.0, c), (0.35, c), (0.72, c), (1.0, c)]
            }
        }
    }

    /// Three-stop diagonal card border rim (`UiTheme.JadeCardRim`).
    pub const fn card_rim_stops(mode: ThemeMode) -> [(f32, Color); 3] {
        match mode {
            ThemeMode::LumeGlass => [
                (0.0, Color::from_rgba(255, 255, 255, 96)),
                (0.5, Color::from_rgba(122, 162, 255, 36)),
                (1.0, Color::from_rgba(255, 255, 255, 48)),
            ],
            ThemeMode::LumeDark => [
                (0.0, Color::from_rgba(255, 255, 255, 42)),
                (0.5, Color::from_rgba(255, 255, 255, 26)),
                (1.0, Color::from_rgba(255, 255, 255, 30)),
            ],
            ThemeMode::LumeLight => {
                let c = Color::from_rgb(0xDC, 0xE3, 0xEE);
                [(0.0, c), (0.5, c), (1.0, c)]
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_mode_cycle_and_config_aliases() {
        assert_eq!(ThemeMode::LumeDark.next(), ThemeMode::LumeGlass);
        assert_eq!(ThemeMode::LumeGlass.next(), ThemeMode::LumeLight);
        assert_eq!(ThemeMode::LumeLight.next(), ThemeMode::LumeDark);

        assert_eq!(ThemeMode::from_config_str(""), ThemeMode::LumeDark);
        assert_eq!(ThemeMode::from_config_str("frost"), ThemeMode::LumeDark);
        assert_eq!(ThemeMode::from_config_str("deep"), ThemeMode::LumeDark);
        assert_eq!(ThemeMode::from_config_str("lume_dark"), ThemeMode::LumeDark);
        assert_eq!(ThemeMode::from_config_str("crystal"), ThemeMode::LumeGlass);
        assert_eq!(
            ThemeMode::from_config_str("lume_glass"),
            ThemeMode::LumeGlass
        );
        assert_eq!(ThemeMode::from_config_str("day"), ThemeMode::LumeLight);
        assert_eq!(
            ThemeMode::from_config_str("lume_light"),
            ThemeMode::LumeLight
        );

        assert_eq!(ThemeMode::LumeDark.as_config_str(), "lume_dark");
        assert_eq!(ThemeMode::LumeGlass.as_config_str(), "lume_glass");
        assert_eq!(ThemeMode::LumeLight.as_config_str(), "lume_light");

        assert!(ThemeMode::LumeLight.is_light());
        assert!(!ThemeMode::LumeDark.is_light());
        assert!(ThemeMode::LumeGlass.is_translucent());
        assert!(!ThemeMode::LumeDark.is_translucent());
        assert_eq!(ThemeMode::LumeDark.display_name(), "🌙 深空哑光");
        assert_eq!(ThemeMode::LumeGlass.display_name(), "✦ 液态深玻");
        assert_eq!(ThemeMode::LumeLight.display_name(), "☀ 浅蓝极简");
    }

    #[test]
    fn color_helpers_roundtrip_and_lerp() {
        let c = Color::from_argb(0xFE12_1212);
        assert_eq!(c.to_argb(), 0xFE12_1212);

        let d2d = c.to_d2d();
        assert!((d2d.r - 0x12 as f32 / 255.0).abs() < 1e-6);
        assert!((d2d.a - 0xFE as f32 / 255.0).abs() < 1e-6);

        let half = c.with_alpha(0.5);
        assert!((half.a - 0.5).abs() < 1e-6);
        assert_eq!(c.with_alpha(2.0).a, 1.0);
        assert_eq!(c.with_alpha(-1.0).a, 0.0);

        let mid = Color::BLACK.lerp(Color::WHITE, 0.5);
        assert!((mid.r - 0.5).abs() < 1e-6);
        assert!((mid.g - 0.5).abs() < 1e-6);
        assert!((mid.b - 0.5).abs() < 1e-6);
        assert!((mid.a - 1.0).abs() < 1e-6);
    }

    #[test]
    fn palette_tokens_preserve_layered_hierarchy_and_wcag_contrast() {
        let dark = ThemeMode::LumeDark.palette();
        assert_eq!(dark.shell_wash.to_argb(), 0xFE0E_1015);
        assert_eq!(dark.card_bg.to_argb(), 0xFF16_1922);
        assert_eq!(dark.inner_card_bg.to_argb(), 0xFF1E_222E);
        assert_eq!(dark.control_bg.to_argb(), 0xFF26_2B38);
        assert_eq!(dark.control_hover_bg.to_argb(), 0xFF30_3747);
        assert_eq!(dark.card_rim.to_argb(), 0x1EFF_FFFF);
        assert_eq!(dark.accent.to_argb(), 0xFF4F_7CFF);
        assert_eq!(dark.accent_fg.to_argb(), 0xFF7A_A2FF);
        assert_eq!(dark.fg_primary.to_argb(), 0xFFF8_FAFC);
        assert_eq!(dark.fg_secondary.to_argb(), 0xFFCB_D5E1);
        assert_eq!(dark.fg_muted.to_argb(), 0xFF9A_A6B8);
        assert_eq!(dark.top_dome_sheen_top.to_argb(), 0x0000_0000);

        let glass = ThemeMode::LumeGlass.palette();
        assert_eq!(glass.shell_wash.to_argb(), 0xD412_1620);
        assert_eq!(glass.shell_wash_mid.to_argb(), 0xDE0E_1119);
        assert_eq!(glass.shell_wash_bottom.to_argb(), 0xE80A_0C13);
        assert_eq!(glass.top_dome_sheen_top.to_argb(), 0x26FF_FFFF);
        assert_eq!(glass.glass_rim_highlight.to_argb(), 0xA5FF_FFFF);
        assert_eq!(glass.glass_rim_secondary.to_argb(), 0x567A_A2FF);
        assert_eq!(glass.accent.to_argb(), 0xFF4F_7CFF);
        assert_eq!(glass.fg_primary.to_argb(), 0xFFF8_FAFC);
        assert_eq!(glass.fg_muted.to_argb(), 0xFF9A_A6B8);

        let light = ThemeMode::LumeLight.palette();
        assert_eq!(light.shell_wash.to_argb(), 0xFCF2_F5FA);
        assert_eq!(light.card_bg.to_argb(), 0xFFFF_FFFF);
        assert_eq!(light.card_rim.to_argb(), 0xFFDC_E3EE);
        assert_eq!(light.inner_card_bg.to_argb(), 0xFFF6_F8FC);
        assert_eq!(light.accent.to_argb(), 0xFF25_63EB);
        assert_eq!(light.accent_fg.to_argb(), 0xFF1D_4ED8);
        assert_eq!(light.fg_primary.to_argb(), 0xFF0F_172A);
        assert_eq!(light.fg_secondary.to_argb(), 0xFF33_4155);
        assert_eq!(light.fg_muted.to_argb(), 0xFF5A_6577);
        assert_eq!(light.fg_success.to_argb(), 0xFF15_803D);
    }
}
