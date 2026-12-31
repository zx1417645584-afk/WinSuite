//! Core data types, enums, and constants for 3D Spatial Bento Desktop Zones.

use deskpilot_glass::SpatialFoldConfig;
use windows_sys::Win32::UI::WindowsAndMessaging::WM_APP;

use crate::config::{HostConfig, ZoneConfig};
use crate::icons::SpritePbgra;

pub(crate) const IDC_ARROW: *const u16 = 32512 as *const u16;
pub(crate) const IDC_HAND: *const u16 = 32649 as *const u16;
pub(crate) const IDC_SIZEALL: *const u16 = 32646 as *const u16;
pub(crate) const IDC_SIZENWSE: *const u16 = 32642 as *const u16;
pub(crate) const IDC_SIZENESW: *const u16 = 32643 as *const u16;
pub(crate) const IDC_SIZEWE: *const u16 = 32644 as *const u16;
pub(crate) const IDC_SIZENS: *const u16 = 32645 as *const u16;

pub(crate) const WM_HOST_SYNC_OVERLAYS: u32 = WM_APP + 0x203;
/// Host-wide message to toggle Bento edit mode across all spatial zone cards.
#[allow(dead_code)]
pub const WM_HOST_TOGGLE_BENTO_EDIT: u32 = 0x8000 + 61;

pub(crate) const WM_MOUSEACTIVATE: u32 = 0x0021;
pub(crate) const MA_NOACTIVATE: isize = 3;
pub(crate) const WM_MOUSELEAVE: u32 = 0x02A3;
pub(crate) const WM_WINDOWPOSCHANGING: u32 = 0x0046;
pub(crate) const WM_SYSCOMMAND: u32 = 0x0112;
pub(crate) const SC_MINIMIZE: usize = 0xF020;
pub(crate) const WM_KEYDOWN_MSG: u32 = 0x0100;
pub(crate) const VK_DELETE_KEY: usize = 0x2E;

pub(crate) const TIMER_SPATIAL_ZONE_FOLD_ANIM_ID: usize = 0x8201;
pub(crate) const TIMER_SPATIAL_ZONE_DRAG_SETTLE_ID: usize = 0x8202;
pub(crate) const TIMER_SPATIAL_ZONE_SCROLL_HIDE_ID: usize = 0x8203;
pub(crate) const SPATIAL_ZONE_FOLD_ANIM_MS: u32 = 16;
pub(crate) const SPATIAL_ZONE_DRAG_SETTLE_MS: u32 = 80;
pub(crate) const SPATIAL_ZONE_SCROLL_HIDE_MS: u32 = 900;

pub(crate) const MK_CONTROL_MASK: usize = 0x0008;
pub(crate) const MK_SHIFT_MASK: usize = 0x0004;

pub(crate) const CTX_ITEM_OPEN: u32 = 3101;
pub(crate) const CTX_ITEM_REVEAL: u32 = 3102;
pub(crate) const CTX_ITEM_REFRESH: u32 = 3103;
pub(crate) const CTX_ZONE_REFRESH: u32 = 3104;
pub(crate) const CTX_ZONE_SETTINGS: u32 = 3105;
pub(crate) const CTX_TOGGLE_BENTO_EDIT: u32 = 3106;
pub(crate) const CTX_TILE_UNPIN: u32 = 3107;
pub(crate) const CTX_ITEM_TEAR_OFF: u32 = 3108;
pub(crate) const CTX_MORPH_4X1: u32 = 3109;
pub(crate) const CTX_MORPH_2X2: u32 = 3110;
pub(crate) const CTX_MORPH_1X4: u32 = 3111;
pub(crate) const CTX_MORPH_4X2_LIST: u32 = 3112;
pub(crate) const CTX_MORPH_4X3_GRID: u32 = 3113;
pub(crate) const CTX_MORPH_AUTO_RESET: u32 = 3114;
pub(crate) const CTX_OPEN_VISUAL_TUNER: u32 = 3115;

pub(crate) const CTX_CARD_ICON_AUTO: u32 = 3120;
pub(crate) const CTX_CARD_ICON_26: u32 = 3121;
pub(crate) const CTX_CARD_ICON_34: u32 = 3122;
pub(crate) const CTX_CARD_ICON_40: u32 = 3123;
pub(crate) const CTX_CARD_ICON_46: u32 = 3124;

pub(crate) const CTX_GLOBAL_ICON_26: u32 = 3131;
pub(crate) const CTX_GLOBAL_ICON_34: u32 = 3132;
pub(crate) const CTX_GLOBAL_ICON_40: u32 = 3133;
pub(crate) const CTX_GLOBAL_ICON_46: u32 = 3134;

pub(crate) const CTX_FOLD_ANGLE_0: u32 = 3140;
pub(crate) const CTX_FOLD_ANGLE_8: u32 = 3141;
pub(crate) const CTX_FOLD_ANGLE_10: u32 = 3142;
pub(crate) const CTX_FOLD_ANGLE_14: u32 = 3143;
pub(crate) const CTX_FOLD_ANGLE_18: u32 = 3144;

pub(crate) const CTX_ITEM_DELETE: u32 = 3150;
pub(crate) const CTX_ITEM_PROPERTIES: u32 = 3151;
pub(crate) const CTX_ITEM_NATIVE_MENU: u32 = 3152;

pub(crate) const CTX_CARD_HEADER_INHERIT: u32 = 3160;
pub(crate) const CTX_CARD_HEADER_SHOW: u32 = 3161;
pub(crate) const CTX_CARD_HEADER_HIDE: u32 = 3162;
pub(crate) const CTX_GLOBAL_SHOW_HEADERS: u32 = 3163;

pub(crate) const CTX_CORNER_ROUNDED: u32 = 3170;
pub(crate) const CTX_CORNER_SOFT: u32 = 3171;
pub(crate) const CTX_CORNER_SHARP: u32 = 3172;

pub(crate) const CTX_MOVE_TO_PAGE_BASE: u32 = 3180;

/// Which horizontal wing (or full-desktop free coordinate space) a 3D Bento card anchors to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ZoneWing {
    Left,
    Right,
    Free,
    #[allow(dead_code)]
    Center,
}

impl ZoneWing {
    pub fn parse_wing(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            "free" => Some(Self::Free),
            _ => None,
        }
    }

    pub fn as_config_str(self) -> &'static str {
        match self {
            Self::Right => "right",
            Self::Free => "free",
            Self::Left | Self::Center => "left",
        }
    }
}

/// Semantic kind of a Bento card on the dual-wing 4-column desktop grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BentoCardKind {
    AutoGroup,
    ManualGroup,
    SingleTile,
}

/// Visual presentation mode of a Bento card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BentoViewMode {
    Auto,
    Icons,
    Grid,
    List,
}

impl BentoViewMode {
    pub fn parse_from_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "icons" => Self::Icons,
            "grid" => Self::Grid,
            "list" => Self::List,
            _ => Self::Auto,
        }
    }

    pub fn as_config_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Icons => "icons",
            Self::Grid => "grid",
            Self::List => "list",
        }
    }
}

/// Cell-space specification of one card on a 4-column Bento wing grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BentoBoxSpec {
    pub wing: ZoneWing,
    pub col: i32,
    pub row: i32,
    pub cols: i32,
    pub rows: i32,
    pub view_mode: BentoViewMode,
}

/// DPI-aware metrics for the Full-Desktop Free Bento Magnetic Grid (with symmetric 4-col wings).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BentoGridMetrics {
    pub work_left: i32,
    pub work_top: i32,
    pub work_w: i32,
    pub work_h: i32,
    pub dpi_x: f32,
    pub dpi_y: f32,
    pub outer_margin_x: i32,
    pub top_margin_y: i32,
    pub bottom_margin_y: i32,
    pub total_cols: i32,
    pub grid_origin_x: f32,
    pub left_origin_x: i32,
    pub right_origin_x: i32,
    pub wing_w: i32,
    pub usable_top: i32,
    pub usable_bottom: i32,
    pub usable_h: i32,
    pub cell_w: i32,
    pub cell_h: i32,
    pub gap_x: i32,
    pub gap_y: i32,
    pub max_rows: i32,
    pub dock_reserved_bottom_px: i32,
}

/// Computed compact logical geometry for one 3D-tilted interactive Bento card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompactZoneLayout {
    pub logical_x: i32,
    pub logical_y: i32,
    pub logical_w: i32,
    pub logical_h: i32,
    pub header_h: i32,
    pub compact_cols: i32,
    pub cell_w: i32,
    pub cell_h: i32,
    pub wing: ZoneWing,
    pub card_kind: BentoCardKind,
    pub bento_col: i32,
    pub bento_row: i32,
    pub bento_cols: i32,
    pub bento_rows: i32,
    pub view_mode: BentoViewMode,
}

/// Single real desktop item rendered inside a 3D Bento card.
#[derive(Clone)]
pub struct SpatialZoneItem {
    pub full_path: String,
    pub label: String,
    pub is_dir: bool,
    pub sys_id: Option<String>,
    pub sprite: Option<SpritePbgra>,
}

/// Eight-way resize edge / corner direction for free-canvas spatial cards in edit mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResizeEdge {
    N,
    S,
    E,
    W,
    NE,
    NW,
    SE,
    SW,
}

/// Result of hit-testing a card-space point (after inverse homography `unproject_point_2d`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpatialHitTarget {
    Header,
    Item(usize),
    BodyEmpty,
    #[allow(dead_code)]
    ResizeHandle,
    ResizeEdge(ResizeEdge),
}

impl SpatialHitTarget {
    #[inline]
    pub fn resize_edge(self) -> Option<ResizeEdge> {
        match self {
            Self::ResizeEdge(e) => Some(e),
            Self::ResizeHandle => Some(ResizeEdge::SE),
            _ => None,
        }
    }
}

/// Live visual halo rendered on a spatial Bento card while a dragged icon hovers over it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DropTargetHalo {
    #[default]
    None,
    MergeSingle,
    AbsorbBox,
}

/// Target resolved under the drop cursor in Bento Edit Mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BentoDropTarget {
    EmptyCell {
        wing: ZoneWing,
        col: i32,
        row: i32,
    },
    SingleTile {
        tile_id: String,
        path: String,
        wing: ZoneWing,
        col: i32,
        row: i32,
    },
    MultiBox {
        zone_id: String,
    },
}

/// Source descriptor of a dragged item for Bento tear-off, merge, absorb, or tile move.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BentoDragItemSource {
    pub item_path: String,
    pub item_label: String,
    pub source_card_kind: BentoCardKind,
    pub source_id: String,
    pub source_remaining_items: usize,
}

/// Lightweight per-zone item statistics used by the Golden Smart Auto-Arranger.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ZoneContentStats {
    pub item_count: usize,
    pub non_app_count: usize,
}

impl ZoneContentStats {
    pub fn non_app_ratio(self) -> f32 {
        if self.item_count == 0 {
            0.0
        } else {
            self.non_app_count as f32 / self.item_count as f32
        }
    }
}

/// Provenance of a resolved Bento card (either a `ZoneConfig` or a `PinnedSingleTileConfig`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BentoCardSource {
    Zone(usize),
    SingleTile(usize),
}

/// Shared dynamic inner icon-grid layout metrics used identically by renderer, scroller, and hit-tester.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CardIconGridMetrics {
    pub cols: i32,
    pub cell_w: f32,
    pub row_h: f32,
    pub icon_draw: f32,
    pub label_font_px: f32,
    pub label_reserve: f32,
    pub wrap_label: bool,
}

/// Global Bento + 3D spatial visual parameters synchronized from `HostConfig` or `LiveSpatial`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpatialVisualState {
    pub bento_icon_size: i32,
    pub bento_label_font_size: f64,
    pub bento_card_corner_radius: i32,
    pub bento_card_opacity: f64,
    pub bento_magnetic_gap_px: i32,
    pub bento_show_magnetic_seams: bool,
    pub bento_show_card_headers: bool,
    pub fold_cfg: SpatialFoldConfig,
    pub flat_center_ratio: f64,
    pub hover_flatten_ratio: f64,
}

impl Default for SpatialVisualState {
    fn default() -> Self {
        Self {
            bento_icon_size: 34,
            bento_label_font_size: 10.0,
            bento_card_corner_radius: 18,
            bento_card_opacity: 0.96,
            bento_magnetic_gap_px: 10,
            bento_show_magnetic_seams: true,
            bento_show_card_headers: true,
            fold_cfg: SpatialFoldConfig::default(),
            flat_center_ratio: 0.30,
            hover_flatten_ratio: 0.32,
        }
    }
}

impl SpatialVisualState {
    pub fn from_host_config(cfg: &HostConfig) -> Self {
        let mut fold_cfg = cfg.spatial_fold_config();
        fold_cfg.max_angle_deg = if fold_cfg.max_angle_deg.is_finite() {
            fold_cfg.max_angle_deg.clamp(0.0, 22.0)
        } else {
            10.0
        };
        Self {
            bento_icon_size: if cfg.bento_icon_size <= 0 {
                34
            } else {
                cfg.bento_icon_size.clamp(22, 52)
            },
            bento_label_font_size: if cfg.bento_label_font_size.is_finite() {
                if cfg.bento_label_font_size <= 0.1 {
                    10.0
                } else {
                    cfg.bento_label_font_size.clamp(8.0, 14.0)
                }
            } else {
                10.0
            },
            bento_card_corner_radius: if cfg.bento_card_corner_radius < 0 {
                18
            } else {
                cfg.bento_card_corner_radius.clamp(0, 28)
            },
            bento_card_opacity: if cfg.bento_card_opacity.is_finite() {
                if cfg.bento_card_opacity <= 0.01 {
                    0.96
                } else {
                    cfg.bento_card_opacity.clamp(0.50, 1.0)
                }
            } else {
                0.96
            },
            bento_magnetic_gap_px: if cfg.bento_magnetic_gap_px <= 0 {
                10
            } else {
                cfg.bento_magnetic_gap_px.clamp(4, 24)
            },
            bento_show_magnetic_seams: cfg.bento_show_magnetic_seams,
            bento_show_card_headers: cfg.bento_show_card_headers,
            fold_cfg,
            flat_center_ratio: if cfg.spatial_fold_flat_center_ratio.is_finite() {
                cfg.spatial_fold_flat_center_ratio.clamp(0.10, 0.50)
            } else {
                0.30
            },
            hover_flatten_ratio: if cfg.spatial_fold_hover_flatten_ratio.is_finite() {
                cfg.spatial_fold_hover_flatten_ratio.clamp(0.0, 0.60)
            } else {
                0.32
            },
        }
    }
}

/// Resolves effective Bento card icon size (`22..=52`) strictly from the global icon size
/// so all desktop cards maintain uniform icon sizing (legacy per-card overrides are ignored).
#[inline]
pub fn resolve_effective_icon_size(global_icon_size: i32, _icon_size_override: i32) -> i32 {
    let base = if global_icon_size > 0 {
        global_icon_size
    } else {
        34
    };
    base.clamp(22, 52)
}

/// Resolves whether a Bento zone card should show its header bar (`"show"` / `"hide"` / `"inherit"`).
#[inline]
pub fn resolve_effective_show_header(global_show_headers: bool, header_mode: &str) -> bool {
    match header_mode.trim().to_ascii_lowercase().as_str() {
        "show" => true,
        "hide" => false,
        _ => global_show_headers,
    }
}

/// Fully resolved Bento card ready to synchronize into a DirectComposition overlay window.
#[derive(Clone)]
pub(crate) struct BentoResolvedCard {
    pub key: String,
    #[allow(dead_code)]
    pub source: BentoCardSource,
    pub zone: ZoneConfig,
    pub icon_size_override: i32,
    pub layout: CompactZoneLayout,
    pub items: Vec<SpatialZoneItem>,
    pub page_index: u8,
}
