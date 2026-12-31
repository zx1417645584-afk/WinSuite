//! Pure-Rust Flagship Liquid Glass Radial Quick-Action Menu (`Alt+W`).
//!
//! 100% hardware DirectComposition + Direct2D1 + DirectWrite (`WS_EX_NOREDIRECTIONBITMAP`):
//! - Real live-screen optical refraction via `deskpilot-glass` (refracts actual app windows OR desktop beneath cursor, with adaptive dark/light ink contrast)
//! - Zero GDI `DrawTextW` hacks: crisp hardware anti-aliased DirectWrite sector glyphs, labels & hub
//! - Exact 1:1 polar hit-test geometry matching `RadialMenuMath.cs` (sector 0 at 12 o'clock, clockwise)
//! - 0.00% idle CPU/GPU when hidden; dismisses cleanly on click, right-click, `Esc`, or focus loss.

use std::cell::RefCell;
use std::f64::consts::PI;
use std::ffi::c_void;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Once, OnceLock};
use std::time::Instant;

use deskpilot_glass::{
    GlassSkin, OverlayBitmapLayer, OverlayEllipse, OverlayPrimitive, OverlayRichText,
    OverlayRoundedRect, OverlayTextAlign,
};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, ValidateRect,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_ESCAPE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, HTCLIENT, HTTRANSPARENT,
    HWND_TOPMOST, KillTimer, LoadCursorW, RegisterClassExW, SW_HIDE, SW_SHOW, SWP_NOACTIVATE,
    SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow, WM_ACTIVATE, WM_ERASEBKGND,
    WM_KEYDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCHITTEST, WM_PAINT, WM_RBUTTONUP, WM_TIMER,
    WNDCLASSEXW, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::config::{
    DesktopGridMetrics, RadialMenuActionConfig, RadialMenuConfig, resolve_current_wallpaper_path,
};
use crate::desktop::to_wide_z;
use crate::glass::{
    LivePopupBackdrop, NativeGlassLib, PopupEntranceAnim, begin_smooth_interaction,
    capture_popup_backdrop, end_smooth_interaction, render_popup_glass_plate_with_live,
};
use crate::ipc;

const IDC_HAND: *const u16 = 32649 as *const u16;
const WA_INACTIVE: usize = 0;
const WM_MOUSELEAVE: u32 = 0x02A3;
const TIMER_RADIAL_ENTRANCE: usize = 0x6301;
const RADIAL_ENTRANCE_TICK_MS: u32 = 8;
const RADIAL_LIVE_REFRACT_PAD: i32 = 22;
const MIN_CUSTOM_SECTORS: usize = 3;
const MAX_CUSTOM_SECTORS: usize = 10;

fn monotonic_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

fn radial_entrance_anim() -> PopupEntranceAnim {
    PopupEntranceAnim::new(0.88, 0.0, 125)
}

#[derive(Debug, Clone, Copy)]
pub struct RadialActionSpec {
    pub id: &'static str,
    pub glyph: &'static str,
    pub label: &'static str,
    pub hint: &'static str,
    pub accent_rgb: (u8, u8, u8),
}

pub const DEFAULT_ACTIONS: &[RadialActionSpec] = &[
    RadialActionSpec {
        id: "translate",
        glyph: "译",
        label: "截屏翻译",
        hint: "框选屏幕内容立即翻译",
        accent_rgb: (0x5B, 0x7B, 0xEA),
    },
    RadialActionSpec {
        id: "arrange",
        glyph: "排",
        label: "一键排布",
        hint: "按分区自动整理桌面图标",
        accent_rgb: (0x0E, 0xA5, 0xE9),
    },
    RadialActionSpec {
        id: "hide_icons",
        glyph: "隐",
        label: "显隐图标",
        hint: "一键切换纯净壁纸模式",
        accent_rgb: (0x8B, 0x5C, 0xF6),
    },
    RadialActionSpec {
        id: "wallpaper",
        glyph: "壁",
        label: "壁纸中心",
        hint: "管理 4K 动态壁纸与工坊",
        accent_rgb: (0x10, 0xB9, 0x81),
    },
    RadialActionSpec {
        id: "cleanup",
        glyph: "清",
        label: "清理体检",
        hint: "扫描桌面垃圾与大目录",
        accent_rgb: (0xF5, 0x9E, 0x0B),
    },
    RadialActionSpec {
        id: "console",
        glyph: "台",
        label: "打开控制台",
        hint: "进入 DeskPilot 桌面工作台",
        accent_rgb: (0x63, 0x66, 0xF1),
    },
];

const CUSTOM_ACCENT_PALETTE: &[(u8, u8, u8)] = &[
    (0x5B, 0x7B, 0xEA),
    (0x0E, 0xA5, 0xE9),
    (0x8B, 0x5C, 0xF6),
    (0x10, 0xB9, 0x81),
    (0xF5, 0x9E, 0x0B),
    (0xEC, 0x48, 0x99),
    (0x06, 0xB6, 0xD4),
    (0x63, 0x66, 0xF1),
    (0xEF, 0x44, 0x44),
    (0x14, 0xB8, 0xA6),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedRadialAction {
    pub id: String,
    pub glyph: String,
    pub label: String,
    pub hint: String,
    pub target: String,
    pub accent_rgb: (u8, u8, u8),
}

fn builtin_action_meta(
    id: &str,
) -> Option<(&'static str, &'static str, &'static str, &'static str, (u8, u8, u8))> {
    match id.trim().to_ascii_lowercase().as_str() {
        "translate" | "screenshot_translate" | "ocr_translate" | "ocr" => {
            Some(("translate", "译", "截屏翻译", "框选屏幕内容立即翻译", (0x5B, 0x7B, 0xEA)))
        }
        "arrange" | "organize" | "auto_arrange" | "sort" => {
            Some(("arrange", "排", "一键排布", "按分区自动整理桌面图标", (0x0E, 0xA5, 0xE9)))
        }
        "hide_icons" | "toggle_icons" | "toggle_desktop_icons" | "icons" => {
            Some(("hide_icons", "隐", "显隐图标", "一键切换纯净壁纸模式", (0x8B, 0x5C, 0xF6)))
        }
        "wallpaper" | "wallpapers" | "wallpaper_center" => {
            Some(("wallpaper", "壁", "壁纸中心", "管理 4K 动态壁纸与工坊", (0x10, 0xB9, 0x81)))
        }
        "cleanup" | "clean" | "cleaner" => {
            Some(("cleanup", "清", "清理体检", "扫描桌面垃圾与大目录", (0xF5, 0x9E, 0x0B)))
        }
        "console" | "open_console" | "dashboard" | "main" => {
            Some(("console", "台", "打开控制台", "进入 DeskPilot 桌面工作台", (0x63, 0x66, 0xF1)))
        }
        "clipboard" | "clipboard_history" => {
            Some(("clipboard", "剪", "剪贴板", "打开历史剪贴板浮窗", (0x06, 0xB6, 0xD4)))
        }
        "quick_search" | "search" | "spotlight" => {
            Some(("quick_search", "搜", "极速搜索", "打开全局极速文件搜索", (0x3B, 0x82, 0xF6)))
        }
        "launchpad" | "apps" | "app_launcher" => {
            Some(("launchpad", "启", "启动台", "打开液态玻璃应用启动台", (0xEC, 0x48, 0x99)))
        }
        "control_center" | "controls" | "quick_settings" => {
            Some(("control_center", "控", "控制中心", "调节音量、亮度与媒体控制", (0x14, 0xB8, 0xA6)))
        }
        _ => None,
    }
}

fn default_resolved_actions() -> Vec<ResolvedRadialAction> {
    DEFAULT_ACTIONS
        .iter()
        .map(|spec| ResolvedRadialAction {
            id: spec.id.to_string(),
            glyph: spec.glyph.to_string(),
            label: spec.label.to_string(),
            hint: spec.hint.to_string(),
            target: String::new(),
            accent_rgb: spec.accent_rgb,
        })
        .collect()
}

fn derive_target_label(target: &str) -> String {
    let trimmed = target.trim().trim_matches('"');
    if let Some(rest) = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
    {
        let host = rest.split('/').next().unwrap_or(rest).trim();
        if !host.is_empty() {
            return host.to_string();
        }
    }
    let path = Path::new(trimmed);
    if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
        if !stem.trim().is_empty() {
            return stem.trim().to_string();
        }
    }
    if let Some(fname) = path.file_name().and_then(|s| s.to_str()) {
        if !fname.trim().is_empty() {
            return fname.trim().to_string();
        }
    }
    if !trimmed.is_empty() {
        trimmed.chars().take(12).collect()
    } else {
        "自定义启动".to_string()
    }
}

fn first_glyph_char(label: &str) -> String {
    label
        .chars()
        .find(|c| !c.is_whitespace())
        .map(|c| c.to_string())
        .unwrap_or_else(|| "↗".to_string())
}

/// Resolves `config.radial_menu.actions` into `3..=10` runtime sectors.
/// - Empty config or fewer than 3 valid entries -> falls back 100% to `DEFAULT_ACTIONS` (6 sectors).
/// - More than 10 valid entries -> truncates to the first 10.
/// - Missing `label`/`glyph` are filled from built-in metadata (or derived from `target`).
pub fn resolve_radial_actions(configured: &[RadialMenuActionConfig]) -> Vec<ResolvedRadialAction> {
    if configured.is_empty() {
        return default_resolved_actions();
    }
    let mut resolved = Vec::with_capacity(configured.len().min(MAX_CUSTOM_SECTORS));
    for item in configured {
        let raw_id = item.id.trim();
        let raw_label = item.label.trim();
        let raw_glyph = item.glyph.trim();
        let raw_target = item.target.trim();
        let lower_id = raw_id.to_ascii_lowercase();
        let meta = builtin_action_meta(&lower_id);

        if !raw_target.is_empty() {
            let palette_accent = CUSTOM_ACCENT_PALETTE[resolved.len() % CUSTOM_ACCENT_PALETTE.len()];
            let (id, def_glyph, def_label, def_hint, accent) = if let Some((cid, g, l, h, a)) = meta {
                (cid.to_string(), Some(g), Some(l), h.to_string(), a)
            } else {
                let id_str = if raw_id.is_empty() { "launch" } else { raw_id };
                let hint = format!("打开 {}", derive_target_label(raw_target));
                (id_str.to_string(), None, None, hint, palette_accent)
            };
            let label = if !raw_label.is_empty() {
                raw_label.to_string()
            } else if let Some(dl) = def_label {
                dl.to_string()
            } else {
                derive_target_label(raw_target)
            };
            let glyph = if !raw_glyph.is_empty() {
                raw_glyph.to_string()
            } else if let Some(dg) = def_glyph {
                dg.to_string()
            } else {
                first_glyph_char(&label)
            };
            resolved.push(ResolvedRadialAction {
                id,
                glyph,
                label,
                hint: def_hint,
                target: raw_target.to_string(),
                accent_rgb: accent,
            });
        } else if let Some((cid, def_glyph, def_label, def_hint, accent)) = meta {
            let label = if !raw_label.is_empty() {
                raw_label.to_string()
            } else {
                def_label.to_string()
            };
            let glyph = if !raw_glyph.is_empty() {
                raw_glyph.to_string()
            } else {
                def_glyph.to_string()
            };
            resolved.push(ResolvedRadialAction {
                id: cid.to_string(),
                glyph,
                label,
                hint: def_hint.to_string(),
                target: String::new(),
                accent_rgb: accent,
            });
        }
        if resolved.len() >= MAX_CUSTOM_SECTORS {
            break;
        }
    }

    if resolved.len() < MIN_CUSTOM_SECTORS {
        default_resolved_actions()
    } else {
        resolved
    }
}

/// Exact 1:1 port of `RadialMenuMath.IsInRing`.
pub fn is_in_ring(x: f64, y: f64, cx: f64, cy: f64, inner_r: f64, outer_r: f64) -> bool {
    if !x.is_finite() || !y.is_finite() {
        return false;
    }
    let dx = x - cx;
    let dy = y - cy;
    let d2 = dx * dx + dy * dy;
    d2 >= inner_r * inner_r && d2 <= outer_r * outer_r
}

/// Exact 1:1 port of `RadialMenuMath.HitSector` (sector 0 straight up at -90 deg, clockwise).
pub fn hit_sector(
    x: f64,
    y: f64,
    cx: f64,
    cy: f64,
    inner_r: f64,
    outer_r: f64,
    sector_count: usize,
) -> Option<usize> {
    if sector_count == 0 || !is_in_ring(x, y, cx, cy, inner_r, outer_r) {
        return None;
    }
    let dx = x - cx;
    let dy = y - cy;
    let mut deg = dy.atan2(dx) * (180.0 / PI) + 90.0;
    let step = 360.0 / (sector_count as f64);
    deg += step * 0.5;
    while deg < 0.0 {
        deg += 360.0;
    }
    while deg >= 360.0 {
        deg -= 360.0;
    }
    let idx = (deg / step) as usize;
    Some(idx.min(sector_count - 1))
}

/// Exact 1:1 port of `RadialMenuMath.GetSectorCenter`.
pub fn get_sector_center(
    sector_index: usize,
    sector_count: usize,
    cx: f64,
    cy: f64,
    mid_r: f64,
) -> (f64, f64) {
    if sector_count == 0 || sector_index >= sector_count {
        return (cx, cy);
    }
    let deg = -90.0 + (360.0 / (sector_count as f64)) * (sector_index as f64);
    let rad = deg * (PI / 180.0);
    (cx + rad.cos() * mid_r, cy + rad.sin() * mid_r)
}

/// Computes the center hub button radius leaving a crisp transparent air-gap between
/// the center hub button and the outer sector ring.
#[inline]
pub fn compute_hub_radius(inner_r: f64, dpi_scale: f64) -> f64 {
    let gap = (7.0 * dpi_scale.max(1.0)).min(inner_r * 0.24);
    (inner_r - gap).max(inner_r * 0.72)
}

/// Computes the exact centered circular optical lens `(inset, card_diam)` inside a `size x size`
/// radial window so Snell's Law curved bezel & chromatic dispersion align 1:1 with `outer_r`.
#[inline]
pub fn compute_circular_lens_layout(size: i32, outer_r: f64) -> (i32, i32) {
    let mut card_diam = (outer_r * 2.0).ceil() as i32;
    card_diam = card_diam.clamp(64.min(size), size);
    if (size - card_diam) % 2 != 0 {
        if card_diam + 1 <= size {
            card_diam += 1;
        } else {
            card_diam = (card_diam - 1).max(16);
        }
    }
    let inset = (size - card_diam) / 2;
    (inset, card_diam)
}

/// Pixel-exact `WM_NCHITTEST` hit test for the circular radial menu window:
/// - Outside `outer_r` (the 4 square corners & shadow halo): `HTTRANSPARENT (-1)`
/// - Inside the transparent ring gap (`hub_r < dist < inner_r`): `HTTRANSPARENT (-1)`
/// - Inside the sector ring (`inner_r <= dist <= outer_r`) OR center hub button (`dist <= hub_r`): `HTCLIENT (1)`
pub fn hit_test_radial_nchittest(
    x: f64,
    y: f64,
    cx: f64,
    cy: f64,
    hub_r: f64,
    inner_r: f64,
    outer_r: f64,
) -> isize {
    if !x.is_finite() || !y.is_finite() {
        return HTTRANSPARENT as isize;
    }
    let dx = x - cx;
    let dy = y - cy;
    let d2 = dx * dx + dy * dy;
    if d2 > outer_r * outer_r {
        return HTTRANSPARENT as isize;
    }
    if d2 >= inner_r * inner_r || d2 <= hub_r * hub_r {
        HTCLIENT as isize
    } else {
        HTTRANSPARENT as isize
    }
}

/// Skin-specific color and ink contrast palette supporting all 4 flagship skins
/// (`Liquid`, `Obsidian`, `Aurora`, `Crystal`) plus `matte` fallback.
#[derive(Debug, Clone, Copy)]
pub struct RadialSkinTheme {
    pub skin: GlassSkin,
    pub is_matte: bool,
    pub use_dark_ink: bool,
    pub hub_use_dark_ink: bool,
    pub hub_fill_rgb: (u8, u8, u8),
    pub hub_fill_alpha: f64,
    pub rim_rgb: (u8, u8, u8),
    pub rim_alpha: f64,
    pub idle_hub_rim_rgba: (u8, u8, u8, f64),
    pub sector_idle_rgba: (u8, u8, u8, u8),
    pub hub_glyph_argb: u32,
    pub hub_title_argb: u32,
    pub hub_sub_argb: u32,
}

impl RadialSkinTheme {
    pub fn resolve(material: &str, ring_luma: f64, has_optics: bool) -> Self {
        let is_matte = material.eq_ignore_ascii_case("matte");
        let skin = GlassSkin::from_name(material);
        match skin {
            GlassSkin::Crystal => {
                let dark_ink = !is_matte;
                Self {
                    skin,
                    is_matte,
                    use_dark_ink: dark_ink,
                    hub_use_dark_ink: dark_ink,
                    hub_fill_rgb: (242, 247, 255),
                    hub_fill_alpha: if has_optics { 208.0 } else { 234.0 },
                    rim_rgb: if dark_ink { (100, 116, 139) } else { (255, 255, 255) },
                    rim_alpha: if dark_ink { 135.0 } else { 235.0 },
                    idle_hub_rim_rgba: (148, 163, 184, 165.0),
                    sector_idle_rgba: if dark_ink { (15, 23, 42, 14) } else { (255, 255, 255, 44) },
                    hub_glyph_argb: 0xFF02_84C7,
                    hub_title_argb: 0xFF0F_172A,
                    hub_sub_argb: 0xFF33_4155,
                }
            }
            GlassSkin::Obsidian => Self {
                skin,
                is_matte,
                use_dark_ink: false,
                hub_use_dark_ink: false,
                hub_fill_rgb: (12, 16, 26),
                hub_fill_alpha: if has_optics { 216.0 } else { 240.0 },
                rim_rgb: (205, 224, 255),
                rim_alpha: 175.0,
                idle_hub_rim_rgba: (148, 178, 225, 130.0),
                sector_idle_rgba: (255, 255, 255, 16),
                hub_glyph_argb: 0xFF7D_D3FC,
                hub_title_argb: 0xFFFF_FFFF,
                hub_sub_argb: 0xFFC8_D4E4,
            },
            GlassSkin::Aurora => {
                let dark_ink = !is_matte && has_optics && ring_luma > 186.0;
                Self {
                    skin,
                    is_matte,
                    use_dark_ink: dark_ink,
                    hub_use_dark_ink: dark_ink,
                    hub_fill_rgb: if dark_ink { (235, 244, 255) } else { (18, 22, 42) },
                    hub_fill_alpha: if has_optics { 196.0 } else { 232.0 },
                    rim_rgb: if dark_ink { (100, 116, 139) } else { (186, 230, 253) },
                    rim_alpha: if dark_ink { 135.0 } else { 215.0 },
                    idle_hub_rim_rgba: (167, 139, 250, 155.0),
                    sector_idle_rgba: if dark_ink {
                        (15, 23, 42, 16)
                    } else {
                        (216, 240, 255, 22)
                    },
                    hub_glyph_argb: if dark_ink { 0xFF4F_46E5 } else { 0xFF67_E8F9 },
                    hub_title_argb: if dark_ink { 0xFF0F_172A } else { 0xFFFF_FFFF },
                    hub_sub_argb: if dark_ink { 0xFF33_4155 } else { 0xFFD4_E0F2 },
                }
            }
            _ => {
                // Liquid (default) & adaptive light/dark backdrop ink
                let dark_ink = !is_matte && has_optics && ring_luma > 158.0;
                Self {
                    skin,
                    is_matte,
                    use_dark_ink: dark_ink,
                    hub_use_dark_ink: dark_ink,
                    hub_fill_rgb: if dark_ink { (240, 246, 254) } else { (18, 24, 38) },
                    hub_fill_alpha: if has_optics { 196.0 } else { 232.0 },
                    rim_rgb: if dark_ink { (100, 116, 139) } else { (240, 248, 255) },
                    rim_alpha: if dark_ink { 135.0 } else { 205.0 },
                    idle_hub_rim_rgba: if dark_ink {
                        (100, 116, 139, 150.0)
                    } else {
                        (226, 238, 255, 130.0)
                    },
                    sector_idle_rgba: if dark_ink {
                        (15, 23, 42, 16)
                    } else {
                        (255, 255, 255, 18)
                    },
                    hub_glyph_argb: if dark_ink { 0xFF02_84C7 } else { 0xFF7D_D3FC },
                    hub_title_argb: if dark_ink { 0xFF0F_172A } else { 0xFFFF_FFFF },
                    hub_sub_argb: if dark_ink { 0xFF33_4155 } else { 0xFFC8_D4E4 },
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
struct RadialCallbacks {
    on_translate: fn(),
    on_toggle_icons: fn(),
}

struct RadialState {
    hwnd: HWND,
    dcomp_host: *mut c_void,
    glass: Option<Arc<NativeGlassLib>>,
    visible: bool,
    base_diameter_px: i32,
    dpi_scale: f64,
    size: i32,
    outer_r: f64,
    inner_r: f64,
    hub_r: f64,
    hovered: Option<usize>,
    hovering_center: bool,
    tracking_mouse_leave: bool,
    left: i32,
    top: i32,
    material: String,
    actions: Vec<ResolvedRadialAction>,
    callbacks: Option<RadialCallbacks>,
    live_backdrop: Option<LivePopupBackdrop>,
    cached_glass_disc: Vec<u8>,
    cached_base_ring: Vec<u8>,
    composited_ring: Vec<u8>,
    sector_masks: Vec<Vec<(usize, u8)>>,
    hub_rim_mask: Vec<(usize, u8)>,
    theme: RadialSkinTheme,
    entrance_anim: PopupEntranceAnim,
    entrance_timer_active: bool,
    smooth_boost_active: bool,
}

impl Default for RadialState {
    fn default() -> Self {
        Self {
            hwnd: null_mut(),
            dcomp_host: null_mut(),
            glass: None,
            visible: false,
            base_diameter_px: 304,
            dpi_scale: 1.0,
            size: 352,
            outer_r: 148.0,
            inner_r: 72.0,
            hub_r: 65.0,
            hovered: None,
            hovering_center: false,
            tracking_mouse_leave: false,
            left: 0,
            top: 0,
            material: "liquid".to_string(),
            actions: default_resolved_actions(),
            callbacks: None,
            live_backdrop: None,
            cached_glass_disc: Vec::new(),
            cached_base_ring: Vec::new(),
            composited_ring: Vec::new(),
            sector_masks: Vec::new(),
            hub_rim_mask: Vec::new(),
            theme: RadialSkinTheme::resolve("liquid", 40.0, false),
            entrance_anim: radial_entrance_anim(),
            entrance_timer_active: false,
            smooth_boost_active: false,
        }
    }
}

impl RadialState {
    fn set_smooth_boost(&mut self, active: bool) {
        if self.smooth_boost_active == active {
            return;
        }
        self.smooth_boost_active = active;
        if active {
            begin_smooth_interaction();
        } else {
            end_smooth_interaction();
        }
    }

    fn start_entrance_anim(&mut self) {
        if self.hwnd.is_null() || self.dcomp_host.is_null() {
            return;
        }
        let c = self.size.max(1) as f32 * 0.5;
        self.entrance_anim = radial_entrance_anim();
        self.entrance_anim.begin(monotonic_ms());
        self.entrance_anim.apply_start_raw(self.dcomp_host, c, c);
        self.set_smooth_boost(true);
        unsafe {
            SetTimer(self.hwnd, TIMER_RADIAL_ENTRANCE, RADIAL_ENTRANCE_TICK_MS, None);
        }
        self.entrance_timer_active = true;
    }

    fn step_entrance_anim(&mut self) {
        if !self.entrance_anim.is_active() {
            self.stop_entrance_anim();
            return;
        }
        let c = self.size.max(1) as f32 * 0.5;
        if !self
            .entrance_anim
            .step_host_raw(self.dcomp_host, monotonic_ms(), c, c)
        {
            self.stop_entrance_anim();
        }
    }

    fn stop_entrance_anim(&mut self) {
        if self.entrance_timer_active {
            self.entrance_timer_active = false;
            if !self.hwnd.is_null() {
                unsafe {
                    KillTimer(self.hwnd, TIMER_RADIAL_ENTRANCE);
                }
            }
        }
        self.entrance_anim.cancel_raw(self.dcomp_host);
        self.set_smooth_boost(false);
    }

    fn clear_buffers_and_backdrop(&mut self) {
        self.live_backdrop = None;
        self.cached_glass_disc.clear();
        self.cached_glass_disc.shrink_to_fit();
        self.cached_base_ring.clear();
        self.cached_base_ring.shrink_to_fit();
        self.composited_ring.clear();
        self.composited_ring.shrink_to_fit();
        self.sector_masks.clear();
        self.sector_masks.shrink_to_fit();
        self.hub_rim_mask.clear();
        self.hub_rim_mask.shrink_to_fit();
    }
}

thread_local! {
    static RADIAL_STATE: RefCell<RadialState> = RefCell::new(RadialState::default());
}

static RADIAL_CLASS_ONCE: Once = Once::new();

fn ensure_radial_class() {
    RADIAL_CLASS_ONCE.call_once(|| unsafe {
        let hinst = GetModuleHandleW(null());
        let cls = to_wide_z("DeskPilot.RustRadialMenu");
        let wc = WNDCLASSEXW {
            cbSize: core::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(radial_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            hCursor: LoadCursorW(null_mut(), IDC_HAND),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: cls.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&wc);
    });
}

#[inline]
fn blend_over_pbgra(dst: &mut [u8], r: u8, g: u8, b: u8, a: u8) {
    if a == 0 {
        return;
    }
    let af = a as f32 / 255.0;
    let inv = 1.0 - af;
    let sb = (b as f32) * af;
    let sg = (g as f32) * af;
    let sr = (r as f32) * af;
    let out_a = (af * 255.0 + (dst[3] as f32) * inv).clamp(0.0, 255.0);
    let out_b = (sb + (dst[0] as f32) * inv).clamp(0.0, out_a);
    let out_g = (sg + (dst[1] as f32) * inv).clamp(0.0, out_a);
    let out_r = (sr + (dst[2] as f32) * inv).clamp(0.0, out_a);
    dst[0] = out_b as u8;
    dst[1] = out_g as u8;
    dst[2] = out_r as u8;
    dst[3] = out_a as u8;
}

struct PrecomputedRadialRing {
    base_pbgra: Vec<u8>,
    sector_masks: Vec<Vec<(usize, u8)>>,
    hub_rim_mask: Vec<(usize, u8)>,
    theme: RadialSkinTheme,
}

fn effective_ring_luma(optical_disc: Option<&[u8]>, w: usize, live_luma: Option<u8>) -> f64 {
    let opt_luma = optical_disc
        .filter(|p| p.len() >= w * w * 4)
        .map(|p| estimate_ring_luma(p, w));
    match (opt_luma, live_luma) {
        (Some(o), Some(l)) => o * 0.4 + (l as f64) * 0.6,
        (Some(o), None) => o,
        (None, Some(l)) => l as f64,
        (None, None) => 40.0,
    }
}

/// Precomputes the static anti-aliased Liquid Glass ring plate + transparent gap + hub disc
/// AND builds per-sector / hub-rim pixel offset masks once per `(win_left, win_top, size, skin, n)`.
/// Subsequent hover changes blend ONLY masked pixels with ZERO `sqrt`/`atan2`/refraction work!
fn build_precomputed_radial_ring(
    size: i32,
    outer_r: f64,
    inner_r: f64,
    hub_r: f64,
    material: &str,
    sector_count: usize,
    optical_disc: Option<&[u8]>,
    live_luma: Option<u8>,
) -> PrecomputedRadialRing {
    let w = size.max(64) as usize;
    let h = w;
    let mut buf = vec![0u8; w * h * 4];
    let cx = w as f64 * 0.5;
    let cy = h as f64 * 0.5;
    let n = sector_count.max(1);
    let step = 360.0 / (n as f64);
    let opt_pixels = optical_disc.filter(|p| p.len() >= w * h * 4);
    let has_opt = opt_pixels.is_some();
    let ring_luma = effective_ring_luma(optical_disc, w, live_luma);
    let theme = RadialSkinTheme::resolve(material, ring_luma, has_opt);
    let mut sector_masks: Vec<Vec<(usize, u8)>> = vec![Vec::new(); n];
    let mut hub_rim_mask: Vec<(usize, u8)> = Vec::new();
    let halo_span = (20.0 * (size as f64 / 352.0).max(0.8)).min(28.0);
    let sector_gap = (1.9 * (6.0 / n as f64).min(1.0)).max(1.0);

    for y in 0..h {
        let dy = (y as f64 + 0.5) - cy;
        let v_t = y as f64 / h as f64;
        for x in 0..w {
            let dx = (x as f64 + 0.5) - cx;
            let dist = (dx * dx + dy * dy).sqrt();
            let o = (y * w + x) * 4;

            // Soft floating shadow halo outside outer_r (visual only; WM_NCHITTEST clicks through!)
            if dist > outer_r && dist < outer_r + halo_span {
                let t = 1.0 - (dist - outer_r) / halo_span;
                let sa = (t * t * if theme.skin == GlassSkin::Crystal { 68.0 } else { 96.0 }) as u8;
                blend_over_pbgra(&mut buf[o..o + 4], 4, 8, 16, sa);
                continue;
            }
            if dist >= outer_r + halo_span {
                continue;
            }

            // Outer sector annulus (`inner_r ..= outer_r`)
            let in_annulus_cov = (outer_r + 0.75 - dist).clamp(0.0, 1.0)
                * (dist - (inner_r - 0.75)).clamp(0.0, 1.0);
            if in_annulus_cov > 0.0 {
                if let Some(opt_buf) = opt_pixels.filter(|_| !theme.is_matte) {
                    let src = &opt_buf[o..o + 4];
                    let a = ((src[3] as f64) * in_annulus_cov).round().clamp(0.0, 255.0) as u8;
                    buf[o] = ((src[0] as f64) * in_annulus_cov).round().clamp(0.0, a as f64) as u8;
                    buf[o + 1] = ((src[1] as f64) * in_annulus_cov).round().clamp(0.0, a as f64) as u8;
                    buf[o + 2] = ((src[2] as f64) * in_annulus_cov).round().clamp(0.0, a as f64) as u8;
                    buf[o + 3] = a;
                    if theme.skin == GlassSkin::Aurora {
                        let u_t = x as f64 / w as f64;
                        let ar = (56.0 + u_t * 110.0) as u8;
                        let ag = (180.0 - v_t * 60.0) as u8;
                        let ab = (232.0 - u_t * 24.0) as u8;
                        blend_over_pbgra(&mut buf[o..o + 4], ar, ag, ab, (34.0 * in_annulus_cov) as u8);
                    } else if theme.skin == GlassSkin::Crystal {
                        blend_over_pbgra(&mut buf[o..o + 4], 244, 249, 255, (72.0 * in_annulus_cov) as u8);
                    }
                } else {
                    let (base_r, base_g, base_b, base_a) = match (theme.is_matte, theme.skin) {
                        (true, _) => (20u8, 24u8, 34u8, (238.0 * in_annulus_cov) as u8),
                        (false, GlassSkin::Crystal) => {
                            let sheen = ((1.0 - v_t) * 16.0).clamp(0.0, 16.0) as u8;
                            (
                                228u8.saturating_add(sheen),
                                236u8.saturating_add(sheen),
                                248u8.saturating_add(sheen / 2),
                                (218.0 * in_annulus_cov) as u8,
                            )
                        }
                        (false, GlassSkin::Obsidian) => {
                            let sheen = ((1.0 - v_t) * 14.0).clamp(0.0, 14.0) as u8;
                            (
                                12u8.saturating_add(sheen / 2),
                                16u8.saturating_add(sheen / 2),
                                26u8.saturating_add(sheen),
                                (226.0 * in_annulus_cov) as u8,
                            )
                        }
                        (false, GlassSkin::Aurora) => {
                            let u_t = x as f64 / w as f64;
                            (
                                (24.0 + u_t * 58.0) as u8,
                                (46.0 + (1.0 - v_t) * 42.0) as u8,
                                (74.0 + (1.0 - u_t) * 44.0) as u8,
                                (214.0 * in_annulus_cov) as u8,
                            )
                        }
                        _ => {
                            let sheen = ((1.0 - v_t) * 22.0).clamp(0.0, 22.0) as u8;
                            (
                                16u8.saturating_add(sheen / 2),
                                22u8.saturating_add(sheen),
                                36u8.saturating_add(sheen),
                                (206.0 * in_annulus_cov) as u8,
                            )
                        }
                    };
                    blend_over_pbgra(&mut buf[o..o + 4], base_r, base_g, base_b, base_a);
                }

                // Sector base fill + precomputed hover pixel table
                if dist >= inner_r + 1.5 && dist <= outer_r - 2.5 {
                    let mut deg = dy.atan2(dx) * (180.0 / PI) + 90.0 + step * 0.5;
                    while deg < 0.0 {
                        deg += 360.0;
                    }
                    while deg >= 360.0 {
                        deg -= 360.0;
                    }
                    let sector_idx = ((deg / step) as usize).min(n - 1);
                    let frac_in_sector = deg - (sector_idx as f64) * step;
                    if frac_in_sector >= sector_gap && frac_in_sector <= (step - sector_gap) {
                        let (sr, sg, sb, sa) = theme.sector_idle_rgba;
                        blend_over_pbgra(&mut buf[o..o + 4], sr, sg, sb, sa);
                        let radial_t = ((dist - inner_r) / (outer_r - inner_r).max(1.0)).clamp(0.0, 1.0);
                        let hov_alpha = ((205.0 - radial_t * 36.0) * in_annulus_cov).clamp(0.0, 255.0) as u8;
                        if hov_alpha > 0 {
                            sector_masks[sector_idx].push((o, hov_alpha));
                        }
                    }
                }

                // Specular outer & inner crystal rims on the annulus
                let (rr, rg, rb) = theme.rim_rgb;
                if (dist - (outer_r - 1.2)).abs() <= 1.2 {
                    let rim_cov = (1.0 - (dist - (outer_r - 1.2)).abs() / 1.2).clamp(0.0, 1.0);
                    let top_boost = if dy < 0.0 { 1.0 } else { 0.45 };
                    let ra = (theme.rim_alpha * rim_cov * top_boost) as u8;
                    blend_over_pbgra(&mut buf[o..o + 4], rr, rg, rb, ra);
                }
                if (dist - (inner_r + 0.9)).abs() <= 1.0 {
                    let rim_cov = (1.0 - (dist - (inner_r + 0.9)).abs() / 1.0).clamp(0.0, 1.0);
                    let ra = (theme.rim_alpha * 0.65 * rim_cov) as u8;
                    blend_over_pbgra(&mut buf[o..o + 4], rr, rg, rb, ra);
                }
            }

            // Center hub button disc (`dist <= hub_r`), cleanly separated from annulus by transparent gap!
            if dist <= hub_r + 0.75 {
                let hub_cov = (hub_r + 0.75 - dist).clamp(0.0, 1.0);
                if let Some(opt_buf) = opt_pixels.filter(|_| !theme.is_matte) {
                    let src = &opt_buf[o..o + 4];
                    let a = ((src[3] as f64) * hub_cov).round().clamp(0.0, 255.0) as u8;
                    buf[o] = ((src[0] as f64) * hub_cov).round().clamp(0.0, a as f64) as u8;
                    buf[o + 1] = ((src[1] as f64) * hub_cov).round().clamp(0.0, a as f64) as u8;
                    buf[o + 2] = ((src[2] as f64) * hub_cov).round().clamp(0.0, a as f64) as u8;
                    buf[o + 3] = a;
                }
                let (hr, hg, hb) = theme.hub_fill_rgb;
                let ha = (theme.hub_fill_alpha * hub_cov) as u8;
                blend_over_pbgra(&mut buf[o..o + 4], hr, hg, hb, ha);
                if (dist - (hub_r - 1.0)).abs() <= 1.1 {
                    let rc = (1.0 - (dist - (hub_r - 1.0)).abs() / 1.1).clamp(0.0, 1.0);
                    let (ir, ig, ib, ia) = theme.idle_hub_rim_rgba;
                    blend_over_pbgra(&mut buf[o..o + 4], ir, ig, ib, (ia * rc) as u8);
                    let mask_a = (228.0 * rc).clamp(0.0, 255.0) as u8;
                    if mask_a > 0 {
                        hub_rim_mask.push((o, mask_a));
                    }
                }
            }
        }
    }

    PrecomputedRadialRing {
        base_pbgra: buf,
        sector_masks,
        hub_rim_mask,
        theme,
    }
}

/// Fast O(sector_pixels) hover compositor — ZERO `sqrt`, ZERO `atan2`, ZERO glass refraction!
fn composite_radial_hover_fast(
    base_pbgra: &[u8],
    sector_masks: &[Vec<(usize, u8)>],
    hub_rim_mask: &[(usize, u8)],
    hovered: Option<usize>,
    hover_accent: Option<(u8, u8, u8)>,
    out: &mut Vec<u8>,
) {
    if out.len() != base_pbgra.len() {
        out.resize(base_pbgra.len(), 0);
    }
    out.copy_from_slice(base_pbgra);
    if let (Some(h_idx), Some((ar, ag, ab))) = (hovered, hover_accent) {
        if let Some(mask) = sector_masks.get(h_idx) {
            for &(o, a) in mask {
                if o + 4 <= out.len() {
                    blend_over_pbgra(&mut out[o..o + 4], ar, ag, ab, a);
                }
            }
        }
        for &(o, a) in hub_rim_mask {
            if o + 4 <= out.len() {
                blend_over_pbgra(&mut out[o..o + 4], ar, ag, ab, a);
            }
        }
    }
}

/// Rasterizes the anti-aliased Liquid Glass circular radial ring (compositing real refracted
/// optical glass when `optical_disc` is provided) into premultiplied BGRA pixels.
#[allow(dead_code)]
pub fn rasterize_radial_ring_pbgra(
    size: i32,
    outer_r: f64,
    inner_r: f64,
    hovered: Option<usize>,
    material: &str,
) -> Vec<u8> {
    let hub_r = compute_hub_radius(inner_r, 1.0);
    let pre = build_precomputed_radial_ring(
        size,
        outer_r,
        inner_r,
        hub_r,
        material,
        DEFAULT_ACTIONS.len(),
        None,
        None,
    );
    let accent = hovered.and_then(|i| DEFAULT_ACTIONS.get(i).map(|a| a.accent_rgb));
    let mut out = Vec::new();
    composite_radial_hover_fast(
        &pre.base_pbgra,
        &pre.sector_masks,
        &pre.hub_rim_mask,
        hovered,
        accent,
        &mut out,
    );
    out
}

fn estimate_ring_luma(pbgra: &[u8], w: usize) -> f64 {
    if pbgra.len() < w * w * 4 {
        return 40.0;
    }
    let mut sum = 0.0;
    let mut cnt = 0usize;
    let cx = w as f64 * 0.5;
    for y in (0..w).step_by(8) {
        for x in (0..w).step_by(8) {
            let dx = x as f64 - cx;
            let dy = y as f64 - cx;
            let r = (dx * dx + dy * dy).sqrt();
            if r > w as f64 * 0.24 && r < w as f64 * 0.42 {
                let o = (y * w + x) * 4;
                let a = pbgra[o + 3] as f64;
                if a > 120.0 {
                    let scale = 255.0 / a;
                    let b = (pbgra[o] as f64 * scale).min(255.0);
                    let g = (pbgra[o + 1] as f64 * scale).min(255.0);
                    let red = (pbgra[o + 2] as f64 * scale).min(255.0);
                    sum += 0.299 * red + 0.587 * g + 0.114 * b;
                    cnt += 1;
                }
            }
        }
    }
    if cnt > 0 { sum / cnt as f64 } else { 40.0 }
}

fn present_radial_window() {
    RADIAL_STATE.with(|cell| {
        let Ok(mut st) = cell.try_borrow_mut() else {
            return;
        };
        if st.hwnd.is_null() || !st.visible || st.dcomp_host.is_null() {
            return;
        }
        let size = st.size;
        let expected_bytes = (size as usize) * (size as usize) * 4;
        let n = st.actions.len().max(1);
        if st.cached_base_ring.len() != expected_bytes || st.sector_masks.len() != n {
            let opt_slice = if st.cached_glass_disc.len() == expected_bytes {
                Some(st.cached_glass_disc.as_slice())
            } else {
                None
            };
            let live_luma = st.live_backdrop.as_ref().map(|b| b.luma);
            let pre = build_precomputed_radial_ring(
                size,
                st.outer_r,
                st.inner_r,
                st.hub_r,
                &st.material,
                n,
                opt_slice,
                live_luma,
            );
            st.cached_base_ring = pre.base_pbgra;
            st.sector_masks = pre.sector_masks;
            st.hub_rim_mask = pre.hub_rim_mask;
            st.theme = pre.theme;
        }

        // Fast hover composite from cached base ring + precomputed masks (ZERO sqrt/atan2!)
        let hovered = st.hovered.filter(|&i| i < st.actions.len());
        let hover_accent = hovered.and_then(|i| st.actions.get(i).map(|a| a.accent_rgb));
        let mut comp = std::mem::take(&mut st.composited_ring);
        composite_radial_hover_fast(
            &st.cached_base_ring,
            &st.sector_masks,
            &st.hub_rim_mask,
            hovered,
            hover_accent,
            &mut comp,
        );
        st.composited_ring = comp;

        let Some(glass) = st.glass.as_ref() else {
            return;
        };
        let d = st.dpi_scale.max(1.0) as f32;
        let cx = size as f32 * 0.5;
        let cy = size as f32 * 0.5;
        let mid_r = ((st.inner_r + st.outer_r) * 0.5) as f32;
        let theme = st.theme;
        let dense = if n >= 9 {
            0.80
        } else if n >= 7 {
            0.90
        } else {
            1.0
        };
        let badge_r = 14.5 * d * dense;
        let glyph_fs = 14.5 * d * dense;
        let label_fs = 11.5 * d * dense;
        let label_half_w = (44.0 * d * dense).max(28.0 * d);
        let badge_dy = -9.0 * d * dense;

        let mut prims: Vec<OverlayPrimitive<'_>> = Vec::with_capacity(n * 4 + 12);
        prims.push(OverlayPrimitive::Bitmap(OverlayBitmapLayer {
            pbgra: &st.composited_ring,
            src_w: size as u32,
            src_h: size as u32,
            src_rect: None,
            dst_left: 0.0,
            dst_top: 0.0,
            dst_right: size as f32,
            dst_bottom: size as f32,
            opacity: 1.0,
        }));

        // Sector icon badges + DirectWrite labels (DPI-scaled, 3..=10 dynamic sectors, 4-skin & light-theme adaptive)
        for (i, act) in st.actions.iter().enumerate() {
            let (sx64, sy64) = get_sector_center(i, n, cx as f64, cy as f64, mid_r as f64);
            let sx = sx64 as f32;
            let sy = sy64 as f32;
            let is_hov = hovered == Some(i);
            let (ar, ag, ab) = act.accent_rgb;
            let accent_argb = 0xFF00_0000 | ((ar as u32) << 16) | ((ag as u32) << 8) | (ab as u32);

            // Soft circular glyph badge
            prims.push(OverlayPrimitive::Ellipse(OverlayEllipse {
                cx: sx,
                cy: sy + badge_dy,
                rx: badge_r,
                ry: badge_r,
                fill_argb: if is_hov {
                    0x42FF_FFFF
                } else if theme.use_dark_ink {
                    0x2800_0000 | ((ar as u32) << 16) | ((ag as u32) << 8) | (ab as u32)
                } else {
                    0x3800_0000 | ((ar as u32) << 16) | ((ag as u32) << 8) | (ab as u32)
                },
                border_argb: if is_hov {
                    0xCCFF_FFFF
                } else if theme.use_dark_ink {
                    0x8094_A3B8
                } else {
                    0x60FF_FFFF
                },
                border_width: 1.0 * d,
            }));
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: act.glyph.clone(),
                left: sx - badge_r - 1.5 * d,
                top: sy + badge_dy - badge_r - 0.5 * d,
                right: sx + badge_r + 1.5 * d,
                bottom: sy + badge_dy + badge_r + 0.5 * d,
                font_size: glyph_fs,
                bold: true,
                color_argb: if is_hov {
                    0xFFFF_FFFF
                } else if theme.use_dark_ink {
                    0xFF0F_172A
                } else {
                    0xFFF8_FAFC
                },
                align: OverlayTextAlign::Center,
                valign_top: false,
                wrap: false,
                ellipsis: false,
            }));
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: act.label.clone(),
                left: sx - label_half_w,
                top: sy + 8.0 * d * dense,
                right: sx + label_half_w,
                bottom: sy + 26.0 * d * dense,
                font_size: label_fs,
                bold: is_hov,
                color_argb: if is_hov {
                    0xFFFF_FFFF
                } else if theme.use_dark_ink {
                    0xFF1E_293B
                } else {
                    0xFFF1_F5F9
                },
                align: OverlayTextAlign::Center,
                valign_top: false,
                wrap: false,
                ellipsis: true,
            }));

            // Accent indicator pill on hovered hub edge
            if is_hov {
                prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                    left: cx - 18.0 * d,
                    top: cy - 34.0 * d,
                    right: cx + 18.0 * d,
                    bottom: cy - 30.0 * d,
                    radius: 2.0 * d,
                    fill_argb: accent_argb,
                    border_argb: 0,
                    border_width: 0.0,
                }));
            }
        }

        // Subtle center button hover highlight
        if st.hovering_center && hovered.is_none() {
            let hr = st.hub_r as f32;
            prims.push(OverlayPrimitive::Ellipse(OverlayEllipse {
                cx,
                cy,
                rx: (hr - 2.0 * d).max(8.0),
                ry: (hr - 2.0 * d).max(8.0),
                fill_argb: if theme.hub_use_dark_ink {
                    0x1E0F_172A
                } else {
                    0x1EFF_FFFF
                },
                border_argb: if theme.hub_use_dark_ink {
                    0x6602_84C7
                } else {
                    0x707D_D3FC
                },
                border_width: 1.0 * d,
            }));
        }

        // Center hub DirectWrite title & subtitle (100% readable on all 4 skins + light themes!)
        let (hub_glyph, hub_title, hub_sub): (&str, &str, &str) =
            if let Some(act) = hovered.and_then(|idx| st.actions.get(idx)) {
                (act.glyph.as_str(), act.label.as_str(), act.hint.as_str())
            } else if st.hovering_center {
                ("✕", "关闭轮盘", "点击退出 · Esc 取消")
            } else {
                ("✦", "DeskPilot", "移动选择 · Esc 取消")
            };
        let hub_w = (st.hub_r as f32 * 1.82).max(96.0 * d);
        prims.push(OverlayPrimitive::Text(OverlayRichText {
            text: hub_glyph.to_string(),
            left: cx - 30.0 * d,
            top: cy - 30.0 * d,
            right: cx + 30.0 * d,
            bottom: cy - 8.0 * d,
            font_size: 16.5 * d,
            bold: true,
            color_argb: theme.hub_glyph_argb,
            align: OverlayTextAlign::Center,
            valign_top: false,
            wrap: false,
            ellipsis: false,
        }));
        prims.push(OverlayPrimitive::Text(OverlayRichText {
            text: hub_title.to_string(),
            left: cx - hub_w * 0.5,
            top: cy - 6.0 * d,
            right: cx + hub_w * 0.5,
            bottom: cy + 13.0 * d,
            font_size: 12.8 * d,
            bold: true,
            color_argb: theme.hub_title_argb,
            align: OverlayTextAlign::Center,
            valign_top: false,
            wrap: false,
            ellipsis: true,
        }));
        prims.push(OverlayPrimitive::Text(OverlayRichText {
            text: hub_sub.to_string(),
            left: cx - hub_w * 0.5,
            top: cy + 13.0 * d,
            right: cx + hub_w * 0.5,
            bottom: cy + 30.0 * d,
            font_size: 10.0 * d,
            bold: false,
            color_argb: theme.hub_sub_argb,
            align: OverlayTextAlign::Center,
            valign_top: false,
            wrap: false,
            ellipsis: true,
        }));

        let _ = glass.dcomp_present_primitives(st.dcomp_host, size, size, 0.0, &prims);
    });
}

fn hide_radial() {
    let hwnd = RADIAL_STATE.with(|cell| {
        if let Ok(mut st) = cell.try_borrow_mut() {
            st.visible = false;
            st.hovered = None;
            st.hovering_center = false;
            st.tracking_mouse_leave = false;
            st.stop_entrance_anim();
            st.clear_buffers_and_backdrop();
            if let Some(g) = st.glass.as_ref() {
                g.dcomp_release_surface(st.dcomp_host);
            }
            st.hwnd
        } else {
            null_mut()
        }
    });
    if !hwnd.is_null() {
        unsafe {
            KillTimer(hwnd, TIMER_RADIAL_ENTRANCE);
            ShowWindow(hwnd, SW_HIDE);
        }
    }
}

fn dispatch_action(idx: usize) {
    let (cb, act_opt, glass) = RADIAL_STATE.with(|c| {
        c.try_borrow()
            .ok()
            .map(|st| (st.callbacks, st.actions.get(idx).cloned(), st.glass.clone()))
            .unwrap_or((None, None, None))
    });
    hide_radial();
    let Some(act) = act_opt else {
        return;
    };
    if !act.target.trim().is_empty() {
        let _ = crate::launcher::launch_detached(&act.target, None, None);
        return;
    }
    match act.id.as_str() {
        "translate" => {
            if let Some(c) = cb {
                (c.on_translate)();
            }
        }
        "arrange" => {
            let cfg = crate::config::load_host_config(None);
            if !cfg.zones.is_empty() {
                if let Some(smtc) = crate::smtc::NativeCoreSmtc::try_load() {
                    let lv = crate::config::find_desktop_listview();
                    let live_icons = smtc.read_desktop_icons(lv);
                    let metrics = crate::config::probe_desktop_metrics_with_icons(&live_icons);
                    let _ = crate::zones::arrange_icons_into_zones(&cfg, &metrics, &smtc, false);
                    return;
                }
            }
            ipc::open_console_tab_on_demand(0);
        }
        "hide_icons" => {
            if let Some(c) = cb {
                (c.on_toggle_icons)();
            }
        }
        "wallpaper" => {
            ipc::open_console_tab_on_demand(7);
        }
        "cleanup" => {
            ipc::open_console_tab_on_demand(1);
        }
        "console" => {
            ipc::open_console_tab_on_demand(0);
        }
        "clipboard" => {
            let m = crate::config::probe_desktop_metrics();
            crate::clipboard::ClipboardManager::toggle_overlay(&m);
        }
        "quick_search" => {
            let m = crate::config::probe_desktop_metrics();
            crate::quick_search::QuickSearchManager::toggle_overlay(&m);
        }
        "launchpad" => {
            let cfg = crate::config::load_host_config(None);
            let m = crate::config::probe_desktop_metrics();
            let skin = if !cfg.zone_frame_style.trim().is_empty() {
                cfg.zone_frame_style.as_str()
            } else {
                "liquid"
            };
            crate::launchpad::LaunchpadManager::toggle(skin, &m, glass.as_ref());
        }
        "control_center" => {
            let cfg = crate::config::load_host_config(None);
            let m = crate::config::probe_desktop_metrics();
            let skin = if !cfg.zone_frame_style.trim().is_empty() {
                cfg.zone_frame_style.as_str()
            } else {
                "liquid"
            };
            let anchor_r = m.work_left + m.work_w - 16;
            let anchor_t = m.work_top + m.work_h - 12;
            let smtc = crate::smtc::NativeCoreSmtc::try_load().map(Arc::new);
            let on_toggle_icons = cb.map(|c| {
                let f = c.on_toggle_icons;
                Arc::new(move || f()) as Arc<dyn Fn() + Send + Sync>
            });
            let on_translate = cb.map(|c| {
                let f = c.on_translate;
                Arc::new(move || f()) as Arc<dyn Fn() + Send + Sync>
            });
            let on_open_radial = Some(Arc::new(|| {
                let m2 = crate::config::probe_desktop_metrics();
                RadialMenuManager::toggle_at_cursor(&m2);
            }) as Arc<dyn Fn() + Send + Sync>);
            crate::control_center::ControlCenterManager::toggle_above(
                anchor_r,
                anchor_t,
                skin,
                &m,
                glass.as_ref(),
                smtc.as_ref(),
                on_toggle_icons,
                on_open_radial,
                on_translate,
            );
        }
        _ => {}
    }
}

fn query_monitor_work_and_dpi(pt: POINT, fallback: &DesktopGridMetrics) -> (RECT, f64) {
    let mut work = RECT {
        left: fallback.work_left,
        top: fallback.work_top,
        right: fallback.work_left + fallback.work_w,
        bottom: fallback.work_top + fallback.work_h,
    };
    let mut dpi = fallback.dpi_scale_x.max(fallback.dpi_scale_y).max(1.0) as f64;
    unsafe {
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        if !hmon.is_null() {
            let mut mi: MONITORINFO = core::mem::zeroed();
            mi.cbSize = core::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(hmon, &mut mi) != 0 {
                work = mi.rcWork;
            }
            let mut dx = 96u32;
            let mut dy = 96u32;
            if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) == 0 && dx >= 72 {
                dpi = (dx.max(dy) as f64 / 96.0).clamp(1.0, 3.0);
            }
        }
    }
    (work, dpi)
}

unsafe extern "system" fn radial_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            unsafe { ValidateRect(hwnd, null()) };
            0
        }
        WM_NCHITTEST => {
            let sx = (lparam & 0xFFFF) as i16 as i32;
            let sy = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            RADIAL_STATE.with(|cell| {
                let Ok(st) = cell.try_borrow() else {
                    return HTTRANSPARENT as LRESULT;
                };
                let lx = (sx - st.left) as f64;
                let ly = (sy - st.top) as f64;
                let c = st.size as f64 * 0.5;
                hit_test_radial_nchittest(lx, ly, c, c, st.hub_r, st.inner_r, st.outer_r)
            })
        }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as f64;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as f64;
            let (changed, need_track) = RADIAL_STATE.with(|cell| {
                let Ok(mut st) = cell.try_borrow_mut() else {
                    return (false, false);
                };
                let track = !st.tracking_mouse_leave;
                if track {
                    st.tracking_mouse_leave = true;
                }
                let c = st.size as f64 * 0.5;
                let n = st.actions.len().max(1);
                let next = hit_sector(x, y, c, c, st.inner_r, st.outer_r, n);
                let dx = x - c;
                let dy = y - c;
                let next_center = next.is_none() && (dx * dx + dy * dy) <= st.hub_r * st.hub_r;
                if next != st.hovered || next_center != st.hovering_center {
                    st.hovered = next;
                    st.hovering_center = next_center;
                    (true, track)
                } else {
                    (false, track)
                }
            });
            if need_track {
                unsafe {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: core::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                }
            }
            if changed {
                present_radial_window();
            }
            0
        }
        WM_MOUSELEAVE => {
            let changed = RADIAL_STATE.with(|cell| {
                let Ok(mut st) = cell.try_borrow_mut() else {
                    return false;
                };
                st.tracking_mouse_leave = false;
                let dirty = st.hovered.is_some() || st.hovering_center;
                st.hovered = None;
                st.hovering_center = false;
                dirty
            });
            if changed {
                present_radial_window();
            }
            0
        }
        WM_LBUTTONUP => {
            let x = (lparam & 0xFFFF) as i16 as f64;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as f64;
            let picked = RADIAL_STATE.with(|cell| {
                let st = cell.try_borrow().ok()?;
                let c = st.size as f64 * 0.5;
                let n = st.actions.len().max(1);
                hit_sector(x, y, c, c, st.inner_r, st.outer_r, n)
            });
            if let Some(idx) = picked {
                dispatch_action(idx);
            } else {
                hide_radial();
            }
            0
        }
        WM_TIMER => {
            if wparam == TIMER_RADIAL_ENTRANCE {
                RADIAL_STATE.with(|cell| {
                    if let Ok(mut st) = cell.try_borrow_mut() {
                        st.step_entrance_anim();
                    }
                });
            }
            0
        }
        WM_RBUTTONUP => {
            hide_radial();
            0
        }
        WM_KEYDOWN => {
            if (wparam as u16) == VK_ESCAPE {
                hide_radial();
            }
            0
        }
        WM_ACTIVATE => {
            if (wparam & 0xFFFF) == WA_INACTIVE {
                hide_radial();
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

pub struct RadialMenuManager;

impl RadialMenuManager {
    pub fn configure(cfg: &RadialMenuConfig, on_translate: fn(), on_toggle_icons: fn()) {
        let base_diam = cfg.diameter_px.clamp(240, 380);
        let resolved_actions = resolve_radial_actions(&cfg.actions);
        RADIAL_STATE.with(|cell| {
            if let Ok(mut st) = cell.try_borrow_mut() {
                if st.base_diameter_px != base_diam
                    || !st.material.eq_ignore_ascii_case(&cfg.material_style)
                    || st.actions.len() != resolved_actions.len()
                {
                    st.cached_base_ring.clear();
                    st.sector_masks.clear();
                }
                st.base_diameter_px = base_diam;
                let dpi = st.dpi_scale.max(1.0);
                let scaled_diam = (base_diam as f64 * dpi).round() as i32;
                let size = scaled_diam + (48.0 * dpi).round() as i32;
                st.size = size;
                st.outer_r = scaled_diam as f64 * 0.485;
                st.inner_r = scaled_diam as f64 * 0.235;
                st.hub_r = compute_hub_radius(st.inner_r, dpi);
                st.material = cfg.material_style.clone();
                st.actions = resolved_actions;
                st.callbacks = Some(RadialCallbacks {
                    on_translate,
                    on_toggle_icons,
                });
                if st.glass.is_none() {
                    st.glass = NativeGlassLib::try_load().map(Arc::new);
                }
            }
        });
    }

    pub fn toggle_at_cursor(metrics: &DesktopGridMetrics) {
        let already_visible = RADIAL_STATE.with(|c| c.try_borrow().ok().is_some_and(|st| st.visible));
        if already_visible {
            hide_radial();
            return;
        }
        ensure_radial_class();

        let mut pt = POINT {
            x: metrics.work_left + metrics.work_w / 2,
            y: metrics.work_top + metrics.work_h / 2,
        };
        unsafe {
            let _ = GetCursorPos(&mut pt);
        }
        let (work, dpi) = query_monitor_work_and_dpi(pt, metrics);

        let show_params = RADIAL_STATE.with(|cell| {
            let Ok(mut st) = cell.try_borrow_mut() else {
                return None;
            };
            if st.glass.is_none() {
                st.glass = NativeGlassLib::try_load().map(Arc::new);
            }

            st.dpi_scale = dpi;
            let scaled_diam = (st.base_diameter_px as f64 * dpi).round() as i32;
            let size = scaled_diam + (48.0 * dpi).round() as i32;
            st.size = size;
            st.outer_r = scaled_diam as f64 * 0.485;
            st.inner_r = scaled_diam as f64 * 0.235;
            st.hub_r = compute_hub_radius(st.inner_r, dpi);

            let pad = (4.0 * dpi).round() as i32;
            let min_x = work.left + pad;
            let max_x = (work.right - size - pad).max(min_x);
            let min_y = work.top + pad;
            let max_y = (work.bottom - size - pad).max(min_y);
            st.left = (pt.x - size / 2).clamp(min_x, max_x);
            st.top = (pt.y - size / 2).clamp(min_y, max_y);
            st.hovered = None;
            st.hovering_center = false;
            st.tracking_mouse_leave = false;

            if st.hwnd.is_null() {
                let hinst = unsafe { GetModuleHandleW(null()) };
                let cls = to_wide_z("DeskPilot.RustRadialMenu");
                let hwnd = unsafe {
                    CreateWindowExW(
                        WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                        cls.as_ptr(),
                        to_wide_z("DeskPilot Radial Menu").as_ptr(),
                        WS_POPUP,
                        st.left,
                        st.top,
                        size,
                        size,
                        null_mut(),
                        null_mut(),
                        hinst,
                        null(),
                    )
                };
                if hwnd.is_null() {
                    return None;
                }
                st.hwnd = hwnd;
                if let Some(g) = st.glass.as_ref() {
                    st.dcomp_host = g.create_dcomp_host(hwnd);
                }
            }

            // Capture actual live screen pixels BEFORE ShowWindow() via capture_popup_backdrop so
            // opening over any app window refracts that app's real UI and drives dark/light ink contrast.
            st.stop_entrance_anim();
            let left = st.left;
            let top = st.top;
            let (lens_inset, lens_diam) = compute_circular_lens_layout(size, st.outer_r);
            let live_bg = capture_popup_backdrop(
                left - RADIAL_LIVE_REFRACT_PAD,
                top - RADIAL_LIVE_REFRACT_PAD,
                (size + RADIAL_LIVE_REFRACT_PAD * 2) as u32,
                (size + RADIAL_LIVE_REFRACT_PAD * 2) as u32,
            );
            let live_luma = live_bg.as_ref().map(|b| b.luma);
            st.live_backdrop = live_bg;

            // Graceful fallback: if live capture failed (e.g. secure desktop), warm static wallpaper.
            if st.live_backdrop.is_none() {
                if let Some(g) = st.glass.as_ref() {
                    if !g.has_wallpaper_frame() {
                        if let Some(wp) = resolve_current_wallpaper_path() {
                            let _ = g.load_static_wallpaper(&wp, metrics.screen_w, metrics.screen_h);
                        }
                    }
                }
            }

            let skin = GlassSkin::from_name(&st.material);
            let needed = (size as usize) * (size as usize) * 4;
            let disc_opt = render_popup_glass_plate_with_live(
                skin,
                left,
                top,
                size as u32,
                size as u32,
                (lens_diam as f32) * 0.5,
                lens_inset as u32,
                st.live_backdrop.as_ref(),
            )
            .or_else(|| {
                let g = st.glass.as_ref()?;
                let mut buf = vec![0u8; needed];
                g.render_live_screen_glass_plate(
                    left,
                    top,
                    size,
                    size,
                    lens_inset,
                    lens_inset,
                    lens_diam,
                    lens_diam,
                    (lens_diam as f32) * 0.5,
                    5,
                    skin as i32,
                    true,
                    &mut buf,
                )
                .then_some(buf)
            });
            let opt_ref = disc_opt.as_deref().filter(|b| b.len() >= needed);
            let n = st.actions.len().max(1);
            let pre = build_precomputed_radial_ring(
                size,
                st.outer_r,
                st.inner_r,
                st.hub_r,
                &st.material,
                n,
                opt_ref,
                live_luma,
            );
            st.cached_glass_disc = match disc_opt {
                Some(buf) if buf.len() >= needed => buf,
                _ => Vec::new(),
            };
            st.cached_base_ring = pre.base_pbgra;
            st.sector_masks = pre.sector_masks;
            st.hub_rim_mask = pre.hub_rim_mask;
            st.theme = pre.theme;

            st.visible = true;
            Some((st.hwnd, st.left, st.top, size))
        });
        if let Some((hwnd, left, top, size)) = show_params {
            // Position while hidden, commit first DComp frame, prime 125ms center-scale entrance,
            // THEN reveal — zero black flash and pure hardware DComp transform animation.
            unsafe {
                SetWindowPos(hwnd, HWND_TOPMOST, left, top, size, size, SWP_NOACTIVATE);
            }
            present_radial_window();
            RADIAL_STATE.with(|cell| {
                if let Ok(mut st) = cell.try_borrow_mut() {
                    st.start_entrance_anim();
                }
            });
            unsafe {
                ShowWindow(hwnd, SW_SHOW);
                SetForegroundWindow(hwnd);
            }
        }
    }

    pub fn destroy() {
        let (hwnd, dcomp_host, glass) = RADIAL_STATE.with(|cell| {
            if let Ok(mut st) = cell.try_borrow_mut() {
                st.visible = false;
                st.tracking_mouse_leave = false;
                st.stop_entrance_anim();
                st.clear_buffers_and_backdrop();
                let h = st.hwnd;
                let d = st.dcomp_host;
                st.hwnd = null_mut();
                st.dcomp_host = null_mut();
                (h, d, st.glass.clone())
            } else {
                (null_mut(), null_mut(), None)
            }
        });
        if !hwnd.is_null() {
            unsafe {
                KillTimer(hwnd, TIMER_RADIAL_ENTRANCE);
            }
        }
        if !dcomp_host.is_null() {
            if let Some(g) = glass.as_ref() {
                g.destroy_dcomp_host(dcomp_host);
            }
        }
        if !hwnd.is_null() {
            unsafe {
                DestroyWindow(hwnd);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polar_hit_test_matches_12_oclock_clockwise() {
        let cx = 176.0;
        let cy = 176.0;
        assert_eq!(hit_sector(cx, cy - 110.0, cx, cy, 70.0, 148.0, 6), Some(0)); // 12 o'clock
        assert_eq!(hit_sector(cx + 100.0, cy - 50.0, cx, cy, 70.0, 148.0, 6), Some(1)); // 2 o'clock
        assert_eq!(hit_sector(cx, cy + 110.0, cx, cy, 70.0, 148.0, 6), Some(3)); // 6 o'clock
        assert_eq!(hit_sector(cx, cy, cx, cy, 70.0, 148.0, 6), None); // center hub
        assert_eq!(hit_sector(cx + 180.0, cy, cx, cy, 70.0, 148.0, 6), None); // outside
    }

    #[test]
    fn radial_nchittest_clicks_through_corners_and_center_gap() {
        let c = 176.0;
        let outer_r = 148.0;
        let inner_r = 72.0;
        let hub_r = compute_hub_radius(inner_r, 1.0);
        // 4 square corners outside outer_r -> HTTRANSPARENT (-1)
        assert_eq!(hit_test_radial_nchittest(0.0, 0.0, c, c, hub_r, inner_r, outer_r), HTTRANSPARENT as isize);
        assert_eq!(hit_test_radial_nchittest(351.0, 351.0, c, c, hub_r, inner_r, outer_r), HTTRANSPARENT as isize);
        // Transparent gap between hub_r and inner_r -> HTTRANSPARENT (-1)
        let gap_r = (hub_r + inner_r) * 0.5;
        assert_eq!(hit_test_radial_nchittest(c + gap_r, c, c, c, hub_r, inner_r, outer_r), HTTRANSPARENT as isize);
        // Inside sector ring -> HTCLIENT (1)
        assert_eq!(hit_test_radial_nchittest(c + 110.0, c, c, c, hub_r, inner_r, outer_r), HTCLIENT as isize);
        // Inside center hub button -> HTCLIENT (1)
        assert_eq!(hit_test_radial_nchittest(c, c, c, c, hub_r, inner_r, outer_r), HTCLIENT as isize);
    }

    #[test]
    fn radial_ring_pbgra_preserves_premultiplied_alpha() {
        let buf = rasterize_radial_ring_pbgra(256, 108.0, 52.0, Some(0), "liquid");
        assert_eq!(buf.len(), 256 * 256 * 4);
        for px in buf.chunks_exact(4) {
            assert!(px[0] <= px[3] && px[1] <= px[3] && px[2] <= px[3]);
        }
        assert_eq!(buf[3], 0);
        let center_o = (128 * 256 + 128) * 4;
        assert!(buf[center_o + 3] > 180);
    }

    #[test]
    fn radial_supports_all_four_skins_and_readable_light_center_text() {
        for skin in ["liquid", "obsidian", "aurora", "crystal"] {
            let pre = build_precomputed_radial_ring(
                256,
                108.0,
                52.0,
                44.0,
                skin,
                DEFAULT_ACTIONS.len(),
                None,
                None,
            );
            assert_eq!(pre.base_pbgra.len(), 256 * 256 * 4);
            assert_eq!(pre.sector_masks.len(), DEFAULT_ACTIONS.len());
            assert!(pre.sector_masks.iter().all(|m| !m.is_empty()));
            assert!(!pre.hub_rim_mask.is_empty());
        }
        // Crystal and bright Liquid must switch center hub text to high-contrast dark slate ink
        // and use non-white sector/rim definition so they never wash out on pure-white apps.
        let crystal = RadialSkinTheme::resolve("crystal", 200.0, true);
        assert!(crystal.hub_use_dark_ink);
        assert_eq!(crystal.hub_title_argb, 0xFF0F_172A);
        assert!(crystal.sector_idle_rgba.0 < 64);
        assert!(crystal.rim_rgb.0 < 180);
        let bright_liquid = RadialSkinTheme::resolve("liquid", 245.0, true);
        assert!(bright_liquid.hub_use_dark_ink);
        assert_eq!(bright_liquid.hub_title_argb, 0xFF0F_172A);
        assert!(bright_liquid.sector_idle_rgba.0 < 64);
        assert!(bright_liquid.rim_rgb.0 < 180);
        let obsidian = RadialSkinTheme::resolve("obsidian", 220.0, true);
        assert!(!obsidian.hub_use_dark_ink);
        assert_eq!(obsidian.hub_title_argb, 0xFFFF_FFFF);
    }

    #[test]
    fn circular_lens_layout_centers_snell_bezel_on_outer_radius() {
        for (size, outer_r) in [(352, 148.0), (440, 184.3), (353, 148.0)] {
            let (inset, diam) = compute_circular_lens_layout(size, outer_r);
            assert_eq!(inset * 2 + diam, size);
            assert!(diam as f64 >= outer_r * 2.0 - 1.0);
            assert!(inset >= 0);
        }
    }

    #[test]
    fn resolve_radial_actions_empty_and_under_min_fall_back_to_default_six() {
        let from_empty = resolve_radial_actions(&[]);
        assert_eq!(from_empty.len(), 6);
        assert_eq!(from_empty[0].id, "translate");
        assert_eq!(from_empty[5].id, "console");

        // Fewer than 3 valid items -> fallback to 6 defaults
        let too_few = vec![
            RadialMenuActionConfig {
                id: "screenshot_translate".into(),
                label: String::new(),
                glyph: String::new(),
                target: String::new(),
            },
            RadialMenuActionConfig {
                id: "unknown_no_target".into(),
                label: "无效".into(),
                glyph: "?".into(),
                target: String::new(),
            },
            RadialMenuActionConfig {
                id: "clipboard".into(),
                label: String::new(),
                glyph: String::new(),
                target: String::new(),
            },
        ];
        let fallback = resolve_radial_actions(&too_few);
        assert_eq!(fallback.len(), 6);
        assert_eq!(fallback[0].id, "translate");

        // More than 10 valid items -> truncated to first 10
        let twelve: Vec<RadialMenuActionConfig> = (0..12)
            .map(|i| RadialMenuActionConfig {
                id: "launch".into(),
                label: format!("工具{i}"),
                glyph: String::new(),
                target: format!(r"C:\Tools\app{i}.exe"),
            })
            .collect();
        let clamped = resolve_radial_actions(&twelve);
        assert_eq!(clamped.len(), 10);
        assert_eq!(clamped[0].label, "工具0");
        assert_eq!(clamped[9].label, "工具9");
    }

    #[test]
    fn resolve_radial_actions_4_and_8_sectors_and_polar_hit_tests() {
        // 4-sector custom config with built-in aliases + empty label/glyph autofill
        let four_cfg = vec![
            RadialMenuActionConfig {
                id: "screenshot_translate".into(),
                label: String::new(),
                glyph: String::new(),
                target: String::new(),
            },
            RadialMenuActionConfig {
                id: "organize".into(),
                label: String::new(),
                glyph: String::new(),
                target: String::new(),
            },
            RadialMenuActionConfig {
                id: "toggle_icons".into(),
                label: String::new(),
                glyph: String::new(),
                target: String::new(),
            },
            RadialMenuActionConfig {
                id: "open_console".into(),
                label: String::new(),
                glyph: String::new(),
                target: String::new(),
            },
        ];
        let four = resolve_radial_actions(&four_cfg);
        assert_eq!(four.len(), 4);
        assert_eq!(four[0].id, "translate");
        assert_eq!(four[0].glyph, "译");
        assert_eq!(four[0].label, "截屏翻译");
        assert_eq!(four[1].id, "arrange");
        assert_eq!(four[2].id, "hide_icons");
        assert_eq!(four[3].id, "console");

        let (cx, cy) = (176.0, 176.0);
        // 4 sectors: 0=12 o'clock, 1=3 o'clock, 2=6 o'clock, 3=9 o'clock
        assert_eq!(hit_sector(cx, cy - 110.0, cx, cy, 70.0, 148.0, 4), Some(0));
        assert_eq!(hit_sector(cx + 110.0, cy, cx, cy, 70.0, 148.0, 4), Some(1));
        assert_eq!(hit_sector(cx, cy + 110.0, cx, cy, 70.0, 148.0, 4), Some(2));
        assert_eq!(hit_sector(cx - 110.0, cy, cx, cy, 70.0, 148.0, 4), Some(3));
        let pre4 = build_precomputed_radial_ring(256, 108.0, 52.0, 44.0, "liquid", 4, None, None);
        assert_eq!(pre4.sector_masks.len(), 4);
        assert!(pre4.sector_masks.iter().all(|m| !m.is_empty()));

        // 8-sector config combining new built-ins + custom target exe & URL
        let eight_cfg = vec![
            RadialMenuActionConfig { id: "clipboard".into(), label: String::new(), glyph: String::new(), target: String::new() },
            RadialMenuActionConfig { id: "quick_search".into(), label: String::new(), glyph: String::new(), target: String::new() },
            RadialMenuActionConfig { id: "launchpad".into(), label: String::new(), glyph: String::new(), target: String::new() },
            RadialMenuActionConfig { id: "control_center".into(), label: String::new(), glyph: String::new(), target: String::new() },
            RadialMenuActionConfig { id: "wallpapers".into(), label: String::new(), glyph: String::new(), target: String::new() },
            RadialMenuActionConfig { id: "cleanup".into(), label: String::new(), glyph: String::new(), target: String::new() },
            RadialMenuActionConfig { id: "launch".into(), label: String::new(), glyph: String::new(), target: r"C:\Windows\notepad.exe".into() },
            RadialMenuActionConfig { id: "open".into(), label: "官网".into(), glyph: String::new(), target: "https://example.com/docs".into() },
        ];
        let eight = resolve_radial_actions(&eight_cfg);
        assert_eq!(eight.len(), 8);
        assert_eq!(eight[0].id, "clipboard");
        assert_eq!(eight[0].glyph, "剪");
        assert_eq!(eight[1].id, "quick_search");
        assert_eq!(eight[2].id, "launchpad");
        assert_eq!(eight[3].id, "control_center");
        assert_eq!(eight[6].label, "notepad");
        assert_eq!(eight[6].glyph, "n");
        assert_eq!(eight[6].target, r"C:\Windows\notepad.exe");
        assert_eq!(eight[7].label, "官网");
        assert_eq!(eight[7].glyph, "官");
        assert_eq!(eight[7].target, "https://example.com/docs");

        for i in 0..8 {
            let (sx, sy) = get_sector_center(i, 8, cx, cy, 110.0);
            assert_eq!(hit_sector(sx, sy, cx, cy, 70.0, 148.0, 8), Some(i));
        }
        let pre8 = build_precomputed_radial_ring(256, 108.0, 52.0, 44.0, "liquid", 8, None, None);
        assert_eq!(pre8.sector_masks.len(), 8);
        assert!(pre8.sector_masks.iter().all(|m| !m.is_empty()));
    }

    #[test]
    fn radial_live_luma_and_entrance_anim_curve_behave_as_specified() {
        let opt_dark = vec![30u8; 256 * 256 * 4];
        let mut opt_bright = vec![0u8; 256 * 256 * 4];
        for px in opt_bright.chunks_exact_mut(4) {
            px.copy_from_slice(&[235, 235, 235, 255]);
        }
        let pre_bright = build_precomputed_radial_ring(
            256,
            108.0,
            52.0,
            44.0,
            "liquid",
            6,
            Some(&opt_bright),
            Some(240),
        );
        assert!(pre_bright.theme.use_dark_ink);
        let pre_dark = build_precomputed_radial_ring(
            256,
            108.0,
            52.0,
            44.0,
            "liquid",
            6,
            Some(&opt_dark),
            Some(24),
        );
        assert!(!pre_dark.theme.use_dark_ink);

        let mut anim = radial_entrance_anim();
        anim.begin(500);
        let (s0, y0, o0, r0) = anim.sample(500);
        assert!(r0);
        assert!((s0 - 0.88).abs() < 1e-6);
        assert!(y0.abs() < 1e-6);
        assert!(o0.abs() < 1e-6);
        assert_eq!(anim.sample(625), (1.0, 0.0, 1.0, false));
    }
}
