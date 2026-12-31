//! Pure-Rust QuickJS Declarative Custom Widget Host & Renderer (`CustomWidgetWindow.cs` + `DeclarativeWidgetRenderer.cs` 1:1 parity):
//! - Scans `data/custom-widgets/<id>/` (`manifest.json`, `logic.js`, `meta.json`)
//! - Zero QuickJS overhead when no custom widget is enabled (`deskpilot_core::QjsSandbox` instantiated on demand)
//! - Supports all 16 declarative Liquid Glass primitives (`vstack`, `hstack`, `grid`, `card`, `spacer`,
//!   `divider`, `text`, `metric`, `badge`, `progress`, `ring`, `sparkline`, `button`, `list`, `input`, `textarea`)
//! - True `deskpilot-glass` optical refraction + Rolled Bevel / 3D Fresnel + DirectComposition rendering
//! - Interactive click/input/textarea -> `onAction(action, payload, ctx)` -> persistent `meta.json` storage

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use deskpilot_core::QjsSandbox;
use deskpilot_glass::{
    OverlayBitmapLayer, OverlayLine, OverlayPrimitive, OverlayPrismaticRim, OverlayRichText,
    OverlayRoundedRect, OverlayTextAlign, PrismaticRimParams, SpatialFoldConfig, SpatialPose,
    SpringTransition, build_dcomp_wing_fold_matrix, compute_wing_fold_padding, measure_text_size,
    project_point_2d, unproject_point_2d,
};
use windows_numerics::Matrix4x4;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SYSTEMTIME, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{ScreenToClient, ValidateRect};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, ReleaseCapture, SetCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT,
    TrackMouseEvent, VK_MENU,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    GWL_EXSTYLE, GetCursorPos, GetWindowLongW, GetWindowRect, HWND_NOTOPMOST,
    HWND_TOPMOST, IDC_SIZENWSE, IsIconic, IsWindow, IsWindowVisible, KillTimer, LoadCursorW,
    MF_SEPARATOR, MF_STRING, PostMessageW,
    RegisterClassExW, SW_HIDE, SW_SHOWNOACTIVATE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SWP_NOZORDER, SetCursor, SetForegroundWindow, SetTimer, SetWindowLongW,
    SetWindowPos, ShowWindow, TPM_BOTTOMALIGN, TPM_RIGHTBUTTON, TrackPopupMenu, WM_ACTIVATE,
    WM_APP, WM_CAPTURECHANGED, WM_CHAR, WM_COMMAND, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN,
    WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCHITTEST, WM_PAINT, WM_RBUTTONUP,
    WM_SETCURSOR, WM_TIMER, WM_WINDOWPOSCHANGING, WNDCLASSEXW, WS_EX_NOACTIVATE,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_POPUP,
};

use crate::clipboard::{
    is_sensitive_text, read_system_clipboard_text, write_system_clipboard_text,
};
use crate::config::{DesktopGridMetrics, HostConfig};
use crate::desktop::to_wide_z;
use crate::desktop_layout::{DesktopObstacle, DesktopSurfaceGrid, RectF, SurfaceKind};
use crate::glass::{NativeGlassLib, encode_zone_skin_code, parse_hex_argb};
use crate::ime_edit::{
    TextEditAction, TextEditState, WM_IME_COMPOSITION, WM_IME_ENDCOMPOSITION, WM_IME_SETCONTEXT,
    WM_IME_STARTCOMPOSITION, disable_ime_for_window, enable_ime_for_window, is_ctrl_down,
    is_shift_down, strip_ime_composition_window_flag,
};
use crate::ipc;
use crate::providers::{append_ring_gauge_primitives, sample_telemetry_now};

const WM_HOST_SYNC_OVERLAYS: u32 = WM_APP + 0x203;
const TIMER_CW_REFRESH_ID: usize = 0x7801;
const TIMER_CW_FOLD_ANIM_ID: usize = 0x7802;
const CW_FOLD_ANIM_MS: u32 = 16;
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_SYSCOMMAND: u32 = 0x0112;
const SC_MINIMIZE: usize = 0xF020;
const CMD_CW_STUDIO: usize = 3401;
const CMD_CW_DISABLE: usize = 3402;
const CMD_CW_TOGGLE_EDIT: usize = 3403;
const CMD_CW_RESET_SIZE: usize = 3404;
const WA_INACTIVE: usize = 0;
const HTCLIENT: LRESULT = 1;
const HTTRANSPARENT: LRESULT = -1;
const MA_NOACTIVATE: LRESULT = 3;

mod protocol;
mod renderer;

#[allow(unused_imports)]
pub use protocol::*;
#[allow(unused_imports)]
use renderer::{HitRegion, HitRegionKind, compute_multiline_caret_offset, measure_node_height, render_node};

// --- Native Window Host per Enabled Custom Widget ---

struct CustomWidgetInner {
    hwnd: HWND,
    host_hwnd: usize,
    dcomp_host: *mut c_void,
    pkg: CustomWidgetPackage,
    material_style: String,
    card_corner_radius: i32,
    metrics: DesktopGridMetrics,
    glass: Option<Arc<NativeGlassLib>>,
    sandbox: Option<QjsWidgetRuntime>,
    state: JsonVal,
    inputs: HashMap<String, TextEditState>,
    focused_input: Option<(String, String, bool)>,
    hits: Vec<HitRegion>,
    dragging: bool,
    drag_moved: bool,
    drag_start_cursor: POINT,
    drag_start_rect: RECT,
    drag_start_logical: (i32, i32),
    resizing: bool,
    resize_start_cursor: (i32, i32),
    resize_start_w: f32,
    resize_start_h: f32,
    resize_hovered: bool,
    last_drag_move_at: Option<Instant>,
    canvas_drag_notified: bool,
    visible: bool,
    fold_cfg: SpatialFoldConfig,
    fold_pad_x: i32,
    fold_pad_y: i32,
    logical_x: i32,
    logical_y: i32,
    logical_w: i32,
    logical_h: i32,
    hover_spring: SpringTransition,
    widget_hovered: bool,
    mouse_tracked: bool,
    fold_anim_active: bool,
    fold_anim_ticks: u32,
    active_fold_matrix: Option<Matrix4x4>,
    last_fold_interactive: bool,
    last_rim: PrismaticRimParams,
    backdrop_buf: Vec<u8>,
    last_sig: u64,
    last_sx: i32,
    last_sy: i32,
    last_w: i32,
    last_h: i32,
    last_skin: i32,
}

fn effective_cw_logical_size(pkg: &CustomWidgetPackage) -> (f64, f64) {
    let w = pkg
        .meta
        .override_width
        .map(|v| v as f64)
        .unwrap_or(pkg.manifest.width)
        .clamp(120.0, 720.0);
    let h = pkg
        .meta
        .override_height
        .map(|v| v as f64)
        .unwrap_or(pkg.manifest.height)
        .clamp(72.0, 600.0);
    (w, h)
}

fn snap_cw_resize_size(raw_w: f32, raw_h: f32, dpi_x: f32, dpi_y: f32) -> (f32, f32) {
    let dx = if dpi_x > 0.1 { dpi_x } else { 1.0 };
    let dy = if dpi_y > 0.1 { dpi_y } else { 1.0 };
    let safe_w = if raw_w.is_finite() { raw_w } else { 120.0 * dx };
    let safe_h = if raw_h.is_finite() { raw_h } else { 72.0 * dy };
    let lw = (safe_w / dx).round().clamp(120.0, 720.0);
    let lh = (safe_h / dy).round().clamp(72.0, 600.0);
    (lw * dx, lh * dy)
}

fn compute_cw_resize_target(w: &CustomWidgetInner, cur: POINT) -> (i32, i32) {
    let dx_px = (cur.x - w.resize_start_cursor.0) as f32;
    let dy_px = (cur.y - w.resize_start_cursor.1) as f32;
    let dpi_x = if w.metrics.dpi_scale_x > 0.1 {
        w.metrics.dpi_scale_x
    } else {
        1.0
    };
    let dpi_y = if w.metrics.dpi_scale_y > 0.1 {
        w.metrics.dpi_scale_y
    } else {
        1.0
    };
    let (snapped_w, snapped_h) = snap_cw_resize_size(
        w.resize_start_w + dx_px,
        w.resize_start_h + dy_px,
        dpi_x,
        dpi_y,
    );
    let safe = cw_surface_grid(&w.metrics).safe_work_area();
    let safe_r = (safe.x + safe.w).round() as i32;
    let safe_b = (safe.y + safe.h).round() as i32;
    let min_px_w = (120.0 * dpi_x).round() as i32;
    let min_px_h = (72.0 * dpi_y).round() as i32;
    let max_avail_w = (safe_r - w.logical_x).max(min_px_w);
    let max_avail_h = (safe_b - w.logical_y).max(min_px_h);
    let new_w = (snapped_w.round() as i32).clamp(min_px_w, max_avail_w);
    let new_h = (snapped_h.round() as i32).clamp(min_px_h, max_avail_h);
    (new_w, new_h)
}

fn compute_cw_drag_dock(
    w: &CustomWidgetInner,
    pt: POINT,
) -> (DesktopSurfaceGrid, crate::desktop_layout::MagneticDockResult) {
    let dx = pt.x - w.drag_start_cursor.x;
    let dy = pt.y - w.drag_start_cursor.y;
    let grid = cw_surface_grid(&w.metrics);
    let obs_id = w.obstacle_id();
    let obstacles = crate::desktop_layout::snapshot_obstacles(Some(&obs_id));
    let candidate = RectF::new(
        (w.drag_start_logical.0 + dx) as f32,
        (w.drag_start_logical.1 + dy) as f32,
        w.logical_w as f32,
        w.logical_h as f32,
    );
    let free_mode = unsafe { (GetAsyncKeyState(VK_MENU as i32) as u16 & 0x8000) != 0 };
    let dock = crate::desktop_layout::snap_drag_rect_unified(
        candidate,
        &obstacles,
        &grid,
        free_mode,
    );
    (grid, dock)
}

fn cw_surface_grid(metrics: &DesktopGridMetrics) -> DesktopSurfaceGrid {
    let dpi_x = if metrics.dpi_scale_x > 0.1 {
        metrics.dpi_scale_x
    } else {
        1.0
    };
    let dpi_y = if metrics.dpi_scale_y > 0.1 {
        metrics.dpi_scale_y
    } else {
        1.0
    };
    let work_area = RectF::new(
        metrics.work_left as f32,
        metrics.work_top as f32,
        metrics.work_w as f32,
        metrics.work_h as f32,
    );
    DesktopSurfaceGrid::from_work_area(
        work_area,
        dpi_x,
        dpi_y,
        crate::desktop_layout::current_magnetic_gap_px() as f32,
        crate::desktop_layout::current_dock_reserved_bottom_px(),
    )
}

fn cw_prismatic_rim_changed(a: &PrismaticRimParams, b: &PrismaticRimParams) -> bool {
    let a_on = a.intensity > 0.01;
    let b_on = b.intensity > 0.01;
    if a_on != b_on {
        return true;
    }
    if !a_on {
        return false;
    }
    (a.intensity - b.intensity).abs() > 0.015
        || (a.hover_boost - b.hover_boost).abs() > 0.02
        || (a.yaw_deg - b.yaw_deg).abs() > 0.25
        || (a.pitch_deg - b.pitch_deg).abs() > 0.25
        || (a.norm_x - b.norm_x).abs() > 0.03
        || (a.norm_y - b.norm_y).abs() > 0.03
}

fn compute_cw_fold_padding(
    logical_x: i32,
    logical_y: i32,
    logical_w: i32,
    logical_h: i32,
    metrics: &DesktopGridMetrics,
    fold_cfg: &SpatialFoldConfig,
) -> (i32, i32) {
    if !fold_cfg.enabled || fold_cfg.max_angle_deg <= 0.05 || logical_w <= 0 || logical_h <= 0 {
        return (0, 0);
    }
    let work_l = metrics.work_left as f32;
    let work_t = metrics.work_top as f32;
    let work_w = metrics.work_w as f32;
    let work_h = metrics.work_h as f32;
    let cx = logical_x as f32 + logical_w as f32 * 0.5;
    let cy = logical_y as f32 + logical_h as f32 * 0.5;
    let pose = crate::widgets::base::compute_widget_spatial_pose(
        *fold_cfg, cx, cy, work_l, work_t, work_w, work_h, 0.0,
    );
    compute_wing_fold_padding(
        logical_x as f32,
        logical_y as f32,
        logical_w as f32,
        logical_h as f32,
        work_l,
        work_t,
        work_w,
        work_h,
        pose.yaw_deg,
    )
}

impl CustomWidgetInner {
    fn obstacle_id(&self) -> String {
        format!("custom_widget:{}", self.pkg.manifest.id)
    }

    fn set_canvas_drag_active(&mut self, active: bool) {
        if self.canvas_drag_notified == active {
            return;
        }
        self.canvas_drag_notified = active;
        if active {
            crate::desktop_layout::begin_canvas_drag();
        } else {
            crate::desktop_layout::end_canvas_drag();
        }
    }

    fn dpi(&self) -> f32 {
        if self.metrics.dpi_scale_x > 0.1 {
            self.metrics.dpi_scale_x
        } else {
            1.0
        }
    }

    fn current_hover_t(&self) -> f32 {
        self.hover_spring.value_at(Instant::now()).clamp(0.0, 1.0)
    }

    fn compute_current_pose(&self, hover_t: f32) -> SpatialPose {
        let cx = self.logical_x as f32 + self.logical_w as f32 * 0.5;
        let cy = self.logical_y as f32 + self.logical_h as f32 * 0.5;
        crate::widgets::base::compute_widget_spatial_pose(
            self.fold_cfg,
            cx,
            cy,
            self.metrics.work_left as f32,
            self.metrics.work_top as f32,
            self.metrics.work_w as f32,
            self.metrics.work_h as f32,
            hover_t,
        )
    }

    #[inline]
    fn is_fold_interactive(&self) -> bool {
        crate::spatial_zones::is_spatial_fold_interactive(
            self.dragging,
            self.resizing,
            self.fold_anim_active,
        )
    }

    fn apply_spatial_fold_matrix_with_pose(&mut self, glass: &NativeGlassLib, pose: SpatialPose) {
        let mat = if self.fold_cfg.enabled {
            build_dcomp_wing_fold_matrix(
                (self.logical_x - self.fold_pad_x) as f32,
                (self.logical_y - self.fold_pad_y) as f32,
                self.metrics.work_left as f32,
                self.metrics.work_top as f32,
                self.metrics.work_w as f32,
                self.metrics.work_h as f32,
                pose.yaw_deg,
            )
        } else {
            None
        };
        let interactive = self.is_fold_interactive();
        let _ = glass.dcomp_set_spatial_fold_3d_interactive(
            self.dcomp_host,
            mat.as_ref(),
            interactive,
        );
        self.active_fold_matrix = mat;
        self.last_fold_interactive = interactive;
    }

    #[allow(dead_code)]
    fn apply_live_spatial_update(&mut self, update: &crate::ipc::LiveSpatialUpdate) {
        if let crate::ipc::LiveSpatialUpdate::CornerRadius(r) = update {
            let next_r = (*r).clamp(0, 28);
            if self.card_corner_radius != next_r {
                self.card_corner_radius = next_r;
                self.backdrop_buf.clear();
                if self.visible && !self.hwnd.is_null() && !self.dcomp_host.is_null() {
                    self.present_glass();
                }
            }
            return;
        }
        let (pose_changed, rim_changed) =
            crate::widgets::base::apply_live_spatial_update_to_fold_cfg(&mut self.fold_cfg, update);
        if !pose_changed && !rim_changed {
            return;
        }
        let mut pad_changed = false;
        if pose_changed {
            let (new_pad_x, new_pad_y) = if self.dragging {
                crate::widgets::base::compute_max_widget_fold_padding(
                    self.logical_w,
                    self.logical_h,
                    &self.metrics,
                    &self.fold_cfg,
                )
            } else {
                compute_cw_fold_padding(
                    self.logical_x,
                    self.logical_y,
                    self.logical_w,
                    self.logical_h,
                    &self.metrics,
                    &self.fold_cfg,
                )
            };
            if new_pad_x != self.fold_pad_x || new_pad_y != self.fold_pad_y {
                self.fold_pad_x = new_pad_x;
                self.fold_pad_y = new_pad_y;
                pad_changed = true;
                if !self.hwnd.is_null() {
                    unsafe {
                        SetWindowPos(
                            self.hwnd,
                            null_mut(),
                            self.logical_x - new_pad_x,
                            self.logical_y - new_pad_y,
                            self.logical_w + new_pad_x * 2,
                            self.logical_h + new_pad_y * 2,
                            SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                }
            }
        }
        if !self.visible || self.hwnd.is_null() || self.dcomp_host.is_null() {
            return;
        }
        if rim_changed {
            self.last_rim.intensity = -1.0;
            self.present_glass();
            return;
        }
        if pad_changed {
            self.present_glass();
            return;
        }
        let hover_t = if self.dragging || self.resizing {
            0.0
        } else {
            self.current_hover_t()
        };
        let pose = self.compute_current_pose(hover_t);
        let is_light = self.material_style.to_ascii_lowercase().contains("light");
        let new_rim = crate::widgets::base::eval_widget_prismatic_rim(self.fold_cfg, pose, is_light);
        if cw_prismatic_rim_changed(&self.last_rim, &new_rim) {
            self.present_glass();
        } else if let Some(glass) = self.glass.clone() {
            self.apply_spatial_fold_matrix_with_pose(&glass, pose);
        }
    }

    fn map_client_to_card(&self, client_x: f32, client_y: f32) -> (f32, f32) {
        let (ux, uy) = if let Some(mat) = self.active_fold_matrix.as_ref() {
            unproject_point_2d(mat, client_x, client_y).unwrap_or((client_x, client_y))
        } else {
            (client_x, client_y)
        };
        (ux - self.fold_pad_x as f32, uy - self.fold_pad_y as f32)
    }

    fn is_point_inside_card(&self, card_x: f32, card_y: f32) -> bool {
        card_x >= 0.0
            && card_y >= 0.0
            && card_x <= self.logical_w as f32
            && card_y <= self.logical_h as f32
    }

    fn is_point_on_resize_handle(&self, card_x: f32, card_y: f32) -> bool {
        if !crate::spatial_zones::is_edit_mode() {
            return false;
        }
        let dpi = self.dpi();
        let grip = (18.0 * dpi).max(16.0);
        let fw = self.logical_w as f32;
        let fh = self.logical_h as f32;
        card_x >= (fw - grip).max(0.0)
            && card_x <= fw
            && card_y >= (fh - grip).max(0.0)
            && card_y <= fh
    }

    fn map_card_to_client(&self, card_x: i32, card_y: i32) -> (i32, i32) {
        let sx = (card_x + self.fold_pad_x) as f32;
        let sy = (card_y + self.fold_pad_y) as f32;
        if let Some(mat) = self.active_fold_matrix.as_ref() {
            let (px, py) = project_point_2d(mat, sx, sy);
            (px.round() as i32, py.round() as i32)
        } else {
            (sx.round() as i32, sy.round() as i32)
        }
    }

    fn disarm_fold_anim_timer(&mut self) {
        self.fold_anim_active = false;
        if !self.hwnd.is_null() {
            unsafe {
                KillTimer(self.hwnd, TIMER_CW_FOLD_ANIM_ID);
            }
        }
    }

    fn set_widget_hovered(&mut self, hovered: bool) {
        if self.widget_hovered == hovered {
            return;
        }
        self.widget_hovered = hovered;
        if !self.fold_cfg.enabled && self.fold_cfg.prismatic_rim_intensity <= 0.01 {
            self.present_glass();
            return;
        }
        let now = Instant::now();
        self.hover_spring
            .set_target(if hovered { 1.0 } else { 0.0 }, now);
        self.fold_anim_ticks = 0;
        if !self.hwnd.is_null() {
            unsafe {
                SetTimer(self.hwnd, TIMER_CW_FOLD_ANIM_ID, CW_FOLD_ANIM_MS, None);
            }
            self.fold_anim_active = true;
        }
        self.present_glass();
    }

    fn step_fold_animation(&mut self) {
        let now = Instant::now();
        let hover_t = self.hover_spring.value_at(now).clamp(0.0, 1.0);
        let still_running = self.hover_spring.is_running(now);
        self.fold_anim_ticks = self.fold_anim_ticks.wrapping_add(1);
        if !still_running {
            self.disarm_fold_anim_timer();
            self.present_glass();
            return;
        }
        if self.fold_anim_ticks.is_multiple_of(3) {
            self.present_glass();
        } else {
            let pose = self.compute_current_pose(hover_t);
            if let Some(glass) = self.glass.clone() {
                self.apply_spatial_fold_matrix_with_pose(&glass, pose);
            }
        }
    }

    fn refresh_state(&mut self) {
        let Some(sb) = self.sandbox.as_mut() else {
            return;
        };
        let ctx = build_context_json(&self.pkg.manifest, &self.pkg.meta);
        if let Ok(state_json) = sb.invoke_render(&self.pkg.logic_js, &ctx) {
            if let Some(parsed) = parse_json_val(&state_json) {
                self.state = parsed;
            }
        }
    }

    fn invoke_action(&mut self, action: &str, payload: &str) {
        let Some(sb) = self.sandbox.as_mut() else {
            return;
        };
        let ctx = build_context_json(&self.pkg.manifest, &self.pkg.meta);
        if let Ok(res_json) = sb.invoke_action(&self.pkg.logic_js, action, payload, &ctx) {
            if let Some(parsed) = parse_json_val(&res_json) {
                if let Some(st_el) = parsed.get("storage") {
                    self.pkg.meta.storage_json = st_el.to_json_string();
                    let _ = save_custom_widget_meta(&self.pkg);
                }
                if let Some(state_el) = parsed.get("state") {
                    self.state = state_el.clone();
                } else {
                    self.state = parsed;
                }
            }
        }
        self.present_glass();
    }

    fn focused_input_ime_anchor(&self) -> Option<(i32, i32, i32)> {
        let (key, _, is_textarea) = self.focused_input.as_ref()?;
        let dpi = self.dpi();
        let hit = self.hits.iter().find(|h| {
            matches!(&h.kind, HitRegionKind::Input { key: k, .. } if k == key)
        });
        let (left, top, right, bottom) = hit
            .map(|h| (h.left, h.top, h.right, h.bottom))
            .unwrap_or((16.0 * dpi, 16.0 * dpi, 220.0 * dpi, 46.0 * dpi));
        let tx_l = left + 8.0 * dpi;
        let tx_t = top + 5.0 * dpi;
        let tx_r = (right - 8.0 * dpi).max(tx_l + 12.0);
        let tx_b = (bottom - 5.0 * dpi).max(tx_t + 12.0);
        let font_sz = 11.8 * dpi;
        if let Some(ed) = self.inputs.get(key) {
            let (full_display, _, _) = ed.display_text_with_composition();
            let caret_byte = ed.caret_byte_in_display().min(full_display.len());
            if *is_textarea {
                let (dx, dy, lh) = compute_multiline_caret_offset(
                    &full_display,
                    caret_byte,
                    font_sz,
                    (tx_r - tx_l).max(16.0),
                );
                let cx = (tx_l + dx).min(tx_r).round() as i32;
                let cy = (tx_t + dy).min((tx_b - lh).max(tx_t)).round() as i32;
                let (mx, my) = self.map_card_to_client(cx, cy);
                return Some((mx, my, lh.max(14.0 * dpi).round() as i32));
            } else {
                let dx = measure_text_size(
                    &full_display[..caret_byte],
                    font_sz,
                    false,
                    4096.0,
                    false,
                )
                .0;
                let cx = (tx_l + dx).min(tx_r).round() as i32;
                let cy = (top + 2.0 * dpi).round() as i32;
                let lh = (bottom - top - 2.0 * dpi).max(16.0 * dpi).round() as i32;
                let (mx, my) = self.map_card_to_client(cx, cy);
                return Some((mx, my, lh));
            }
        }
        let (mx, my) = self.map_card_to_client(tx_l.round() as i32, tx_t.round() as i32);
        Some((
            mx,
            my,
            (bottom - top).clamp(16.0 * dpi, 30.0 * dpi).round() as i32,
        ))
    }

    fn blur_and_collect_textarea_commit(&mut self) -> Option<(String, String)> {
        let prev = self.focused_input.clone()?;
        let (k, act, is_ta) = prev;
        if let Some(ed) = self.inputs.get_mut(&k) {
            ed.handle_ime_end_composition();
        }
        self.set_input_focus(None);
        if is_ta && !act.is_empty() {
            let val = self.inputs.get(&k).map(|e| e.text.clone()).unwrap_or_default();
            Some((act, val))
        } else {
            None
        }
    }

    fn set_input_focus(&mut self, focus: Option<(String, String, bool)>) {
        if self.focused_input.is_some() == focus.is_some() {
            if let Some((old_k, _, _)) = &self.focused_input {
                if focus.as_ref().map(|(k, _, _)| k) != Some(old_k) {
                    if let Some(ed) = self.inputs.get_mut(old_k) {
                        ed.handle_ime_end_composition();
                    }
                }
            }
            self.focused_input = focus;
            if self.focused_input.is_some() && !self.hwnd.is_null() {
                if let Some((cx, cy, lh)) = self.focused_input_ime_anchor() {
                    TextEditState::handle_ime_start_composition(self.hwnd, cx, cy, lh);
                }
            }
            return;
        }
        if focus.is_none() {
            if let Some((old_k, _, _)) = &self.focused_input {
                if let Some(ed) = self.inputs.get_mut(old_k) {
                    ed.handle_ime_end_composition();
                }
            }
        }
        self.focused_input = focus;
        if self.hwnd.is_null() {
            return;
        }
        unsafe {
            let ex = GetWindowLongW(self.hwnd, GWL_EXSTYLE) as u32;
            if self.focused_input.is_some() {
                enable_ime_for_window(self.hwnd);
                CW_ZORDER_UNLOCKED_HWND.with(|c| c.set(self.hwnd as usize));
                SetWindowLongW(self.hwnd, GWL_EXSTYLE, (ex & !WS_EX_NOACTIVATE) as i32);
                SetWindowPos(
                    self.hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_FRAMECHANGED,
                );
                SetForegroundWindow(self.hwnd);
                SetFocus(self.hwnd);
                if let Some((cx, cy, lh)) = self.focused_input_ime_anchor() {
                    TextEditState::handle_ime_start_composition(self.hwnd, cx, cy, lh);
                }
            } else {
                disable_ime_for_window(self.hwnd);
                SetWindowLongW(self.hwnd, GWL_EXSTYLE, (ex | WS_EX_NOACTIVATE) as i32);
                // Keep Z-order unlocked during HWND_NOTOPMOST so WM_WINDOWPOSCHANGING
                // does not overwrite HWND_NOTOPMOST before WS_EX_TOPMOST is stripped!
                CW_ZORDER_UNLOCKED_HWND.with(|c| c.set(self.hwnd as usize));
                SetWindowPos(
                    self.hwnd,
                    HWND_NOTOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
                CW_ZORDER_UNLOCKED_HWND.with(|c| {
                    if c.get() == self.hwnd as usize {
                        c.set(0);
                    }
                });
                let anchor = crate::desktop::resolve_above_desktop_anchor(self.hwnd);
                SetWindowPos(
                    self.hwnd,
                    anchor,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
    }

    #[inline]
    fn current_backdrop_sig(&self, glass: &crate::glass::NativeGlassLib) -> u64 {
        let skin_code = encode_zone_skin_code(&self.material_style);
        let bezel_only = crate::glass::use_passthrough_glass(false, skin_code);
        glass.region_backdrop_signature(
            self.logical_x,
            self.logical_y,
            self.logical_w.max(1),
            self.logical_h.max(1),
            bezel_only,
        )
    }

    fn present_glass(&mut self) {
        let Some(glass) = self.glass.clone() else {
            return;
        };
        if self.hwnd.is_null() || self.dcomp_host.is_null() {
            return;
        }
        let card_w = self.logical_w.max(1);
        let card_h = self.logical_h.max(1);
        let pad_x = self.fold_pad_x.max(0);
        let pad_y = self.fold_pad_y.max(0);
        let surf_w = card_w + pad_x * 2;
        let surf_h = card_h + pad_y * 2;
        let sx = self.logical_x;
        let sy = self.logical_y;
        let dpi = self.dpi();
        let _ = self.pkg.manifest.corner_radius;
        let radius = crate::widgets::base::resolve_widget_corner_radius_px(
            self.card_corner_radius,
            dpi,
            card_w,
            card_h,
        );
        let hover_t = if self.dragging || self.resizing {
            0.0
        } else {
            self.current_hover_t()
        };
        let pose = self.compute_current_pose(hover_t);
        let is_light = self.material_style.to_ascii_lowercase().contains("light");
        let rim = crate::widgets::base::eval_widget_prismatic_rim(self.fold_cfg, pose, is_light);
        let cpu_rim = rim;
        let needed = (card_w as usize) * (card_h as usize) * 4;
        let wp_sig = self.current_backdrop_sig(&glass);
        let skin_code = encode_zone_skin_code(&self.material_style);
        if self.backdrop_buf.len() != needed
            || self.last_w != card_w
            || self.last_h != card_h
            || self.last_sx != sx
            || self.last_sy != sy
            || self.last_sig != wp_sig
            || self.last_skin != skin_code
            || cw_prismatic_rim_changed(&self.last_rim, &cpu_rim)
        {
            if self.backdrop_buf.len() != needed {
                self.backdrop_buf.resize(needed, 0);
            }
            if glass.render_overlay_glass_plate_with_rim(
                sx,
                sy,
                card_w,
                card_h,
                radius,
                skin_code,
                false,
                &cpu_rim,
                &mut self.backdrop_buf,
            ) {
                self.last_w = card_w;
                self.last_h = card_h;
                self.last_sx = sx;
                self.last_sy = sy;
                self.last_sig = wp_sig;
                self.last_skin = skin_code;
                self.last_rim = cpu_rim;
            }
        }

        // Apply 3D fold matrix BEFORE building & presenting primitives so 2× SSAA (`self.fold_active`) activates on Frame 1.
        self.apply_spatial_fold_matrix_with_pose(&glass, pose);

        let fw = card_w as f32;
        let fh = card_h as f32;
        let edit_mode = crate::spatial_zones::is_edit_mode();
        let resize_size_label = if self.resizing {
            let dpi_x = if self.metrics.dpi_scale_x > 0.1 {
                self.metrics.dpi_scale_x
            } else {
                1.0
            };
            let dpi_y = if self.metrics.dpi_scale_y > 0.1 {
                self.metrics.dpi_scale_y
            } else {
                1.0
            };
            let lw = (card_w as f32 / dpi_x).round() as i32;
            let lh = (card_h as f32 / dpi_y).round() as i32;
            Some(format!("{}×{}", lw, lh))
        } else {
            None
        };
        self.hits.clear();
        let mut prims: Vec<OverlayPrimitive<'_>> = Vec::with_capacity(72);
        if self.backdrop_buf.len() == needed {
            prims.push(OverlayPrimitive::Bitmap(OverlayBitmapLayer {
                pbgra: &self.backdrop_buf,
                src_w: card_w as u32,
                src_h: card_h as u32,
                src_rect: None,
                dst_left: 0.0,
                dst_top: 0.0,
                dst_right: fw,
                dst_bottom: fh,
                opacity: 1.0,
            }));
        }

        let content_pad_x = 16.0 * dpi;
        let content_pad_y = 13.0 * dpi;
        let focused_key = self.focused_input.as_ref().map(|(k, _, _)| k.as_str());
        render_node(
            &self.pkg.manifest.layout,
            &self.state,
            content_pad_x,
            content_pad_y,
            (fw - content_pad_x).max(content_pad_x + 20.0),
            (fh - content_pad_y).max(content_pad_y + 20.0),
            dpi,
            &self.inputs,
            focused_key,
            &mut prims,
            &mut self.hits,
            0,
        );

        if edit_mode {
            let inset = 1.0 * dpi;
            let card_active =
                self.widget_hovered || self.resize_hovered || self.dragging || self.resizing;
            let border_col = if card_active {
                0x68FF_FFFF
            } else {
                0x38FF_FFFF
            };
            let border_w = (fw - inset * 2.0).max(2.0);
            let border_h = (fh - inset * 2.0).max(2.0);
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: inset,
                top: inset,
                right: inset + border_w,
                bottom: inset + border_h,
                radius: crate::glass::resolve_concentric_inner_radius_px(
                    radius, inset, border_w, border_h,
                ),
                fill_argb: 0,
                border_argb: border_col,
                border_width: (1.0 * dpi).max(1.0),
            }));

            // 2 delicate diagonal frosted-white micro-ticks in bottom-right corner
            let grip_active = self.resizing || self.resize_hovered;
            let tick_col = if grip_active {
                0xE0FF_FFFF
            } else {
                0x72FF_FFFF
            };
            let lw = (1.15 * dpi).max(1.0);
            prims.push(OverlayPrimitive::Line(OverlayLine {
                x1: fw - 13.5 * dpi,
                y1: fh - 5.0 * dpi,
                x2: fw - 5.0 * dpi,
                y2: fh - 13.5 * dpi,
                color_argb: tick_col,
                stroke_width: lw,
            }));
            prims.push(OverlayPrimitive::Line(OverlayLine {
                x1: fw - 9.2 * dpi,
                y1: fh - 5.0 * dpi,
                x2: fw - 5.0 * dpi,
                y2: fh - 9.2 * dpi,
                color_argb: tick_col,
                stroke_width: lw,
            }));
        }

        // Live {w}×{h} pill while actively resizing
        if let Some(lbl) = resize_size_label {
            let pill_w = (76.0 * dpi).min((fw - 16.0 * dpi).max(48.0));
            let pill_h = (22.0 * dpi).max(18.0);
            let pill_x = ((fw - pill_w) * 0.5).max(6.0);
            let pill_y = ((fh - pill_h) * 0.5).max(6.0);
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: pill_x,
                top: pill_y,
                right: pill_x + pill_w,
                bottom: pill_y + pill_h,
                radius: crate::glass::resolve_concentric_inner_radius_px(
                    radius, 0.0, pill_w, pill_h,
                ),
                fill_argb: 0xB80E_131C,
                border_argb: 0x44FF_FFFF,
                border_width: (1.0 * dpi).max(1.0),
            }));
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: lbl,
                left: pill_x,
                top: pill_y,
                right: pill_x + pill_w,
                bottom: pill_y + pill_h,
                font_size: (11.0 * dpi).max(10.0),
                bold: true,
                color_argb: 0xF5FF_FFFF,
                align: OverlayTextAlign::Center,
                valign_top: false,
                wrap: false,
                ellipsis: false,
            }));
        }

        if rim.intensity > 0.01 {
            let bg_luma =
                crate::glass::estimate_backdrop_luma_norm(&self.backdrop_buf, card_w, card_h);
            prims.push(OverlayPrimitive::PrismaticRim(OverlayPrismaticRim {
                x: 0.0,
                y: 0.0,
                w: fw,
                h: fh,
                radius,
                stroke_width: (1.55 * dpi).max(1.35),
                halo_width: (3.4 * dpi).max(2.6),
                bg_luma,
                rim,
            }));
        }

        if pad_x > 0 || pad_y > 0 {
            crate::glass::offset_overlay_primitives(&mut prims, pad_x as f32, pad_y as f32);
        }
        let dcomp_clip_radius = if pad_x > 0 || pad_y > 0 { 0.0 } else { radius };
        let _ = glass.dcomp_present_primitives(
            self.dcomp_host,
            surf_w,
            surf_h,
            dcomp_clip_radius,
            &prims,
        );
    }

    fn show_context_menu_for(hwnd: HWND) {
        if hwnd.is_null() {
            return;
        }
        unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return;
            }
            let edit_lbl = if crate::spatial_zones::is_edit_mode() {
                "退出积木编辑态 (Alt+E)"
            } else {
                "进入积木编辑态 (Alt+E)"
            };
            for (id, lbl) in [
                (CMD_CW_TOGGLE_EDIT, edit_lbl),
                (CMD_CW_RESET_SIZE, "重置默认尺寸"),
            ] {
                let w = to_wide_z(lbl);
                AppendMenuW(menu, MF_STRING, id, w.as_ptr());
            }
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
            for (id, lbl) in [
                (CMD_CW_STUDIO, "⚙ 打开小组件工坊"),
                (CMD_CW_DISABLE, "✕ 关闭此小件"),
            ] {
                let w = to_wide_z(lbl);
                AppendMenuW(menu, MF_STRING, id, w.as_ptr());
            }
            let mut pt = POINT { x: 0, y: 0 };
            GetCursorPos(&mut pt);
            SetForegroundWindow(hwnd);
            TrackPopupMenu(menu, TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, pt.x, pt.y, 0, hwnd, null());
            DestroyMenu(menu);
        }
    }
}

impl Drop for CustomWidgetInner {
    fn drop(&mut self) {
        self.dragging = false;
        self.drag_moved = false;
        self.resizing = false;
        self.set_canvas_drag_active(false);
        let h = self.hwnd as usize;
        CW_ZORDER_UNLOCKED_HWND.with(|c| {
            if c.get() == h {
                c.set(0);
            }
        });
        if !self.dcomp_host.is_null() {
            if let Some(g) = self.glass.as_ref() {
                g.destroy_dcomp_host(self.dcomp_host);
            }
            self.dcomp_host = null_mut();
        }
        if !self.hwnd.is_null() {
            unsafe {
                KillTimer(self.hwnd, TIMER_CW_REFRESH_ID);
                KillTimer(self.hwnd, TIMER_CW_FOLD_ANIM_ID);
                DestroyWindow(self.hwnd);
            }
            self.hwnd = null_mut();
        }
    }
}

thread_local! {
    static ACTIVE_CUSTOM_WIDGETS: RefCell<Vec<CustomWidgetInner>> = const { RefCell::new(Vec::new()) };
    static LAST_CW_SYNC_SIG: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static CW_ZORDER_UNLOCKED_HWND: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn with_cw<F: FnOnce(&mut CustomWidgetInner) -> R, R>(hwnd: HWND, f: F) -> Option<R> {
    ACTIVE_CUSTOM_WIDGETS.with(|cell| {
        let mut list = cell.try_borrow_mut().ok()?;
        list.iter_mut().find(|w| w.hwnd == hwnd).map(f)
    })
}

unsafe extern "system" fn custom_widget_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCHITTEST => {
            let sx = (lparam & 0xFFFF) as i16 as i32;
            let sy = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut pt = POINT { x: sx, y: sy };
            if unsafe { ScreenToClient(hwnd, &mut pt) } == 0 {
                return HTCLIENT;
            }
            with_cw(hwnd, |w| {
                if w.dragging || w.resizing {
                    return HTCLIENT;
                }
                let (card_x, card_y) = w.map_client_to_card(pt.x as f32, pt.y as f32);
                let margin = 2.0f32;
                if card_x >= -margin
                    && card_y >= -margin
                    && card_x <= w.logical_w as f32 + margin
                    && card_y <= w.logical_h as f32 + margin
                {
                    HTCLIENT
                } else {
                    HTTRANSPARENT
                }
            })
            .unwrap_or(HTCLIENT)
        }
        WM_MOUSEACTIVATE => MA_NOACTIVATE,
        WM_SYSCOMMAND => {
            if (wparam & 0xFFF0) == SC_MINIMIZE {
                return 0;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_WINDOWPOSCHANGING => {
            let unlocked = CW_ZORDER_UNLOCKED_HWND.with(|c| c.get() == hwnd as usize);
            let mut lock_desktop = !unlocked;
            if lock_desktop {
                with_cw(hwnd, |w| {
                    lock_desktop = w.focused_input.is_none();
                });
            }
            crate::desktop::handle_desktop_overlay_poschanging(hwnd, lparam, lock_desktop);
            0
        }
        WM_SETCURSOR => {
            if crate::spatial_zones::is_edit_mode() {
                let on_resize = with_cw(hwnd, |w| {
                    if w.resizing {
                        return true;
                    }
                    let mut pt = POINT { x: 0, y: 0 };
                    unsafe {
                        if GetCursorPos(&mut pt) == 0 || ScreenToClient(hwnd, &mut pt) == 0 {
                            return false;
                        }
                    }
                    let (card_x, card_y) = w.map_client_to_card(pt.x as f32, pt.y as f32);
                    w.is_point_on_resize_handle(card_x, card_y)
                })
                .unwrap_or(false);
                if on_resize {
                    unsafe {
                        SetCursor(LoadCursorW(null_mut(), IDC_SIZENWSE));
                    }
                    return 1;
                }
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_CAPTURECHANGED => {
            crate::desktop_layout::hide_magnetic_seams();
            with_cw(hwnd, |w| {
                let was_active = w.dragging || w.resizing || w.last_fold_interactive;
                w.dragging = false;
                w.drag_moved = false;
                w.resizing = false;
                w.resize_hovered = false;
                w.last_drag_move_at = None;
                w.set_canvas_drag_active(false);
                w.mouse_tracked = false;
                if was_active {
                    w.present_glass();
                }
            });
            0
        }
        WM_DESTROY => {
            crate::desktop_layout::hide_magnetic_seams();
            with_cw(hwnd, |w| {
                w.dragging = false;
                w.drag_moved = false;
                w.resizing = false;
                w.resize_hovered = false;
                w.last_drag_move_at = None;
                w.widget_hovered = false;
                w.set_canvas_drag_active(false);
                w.disarm_fold_anim_timer();
            });
            0
        }
        WM_TIMER => {
            if wparam == TIMER_CW_FOLD_ANIM_ID {
                with_cw(hwnd, |w| {
                    if !w.dragging && !w.resizing {
                        w.step_fold_animation();
                    }
                });
            } else if wparam == TIMER_CW_REFRESH_ID
                && !crate::desktop::is_host_suspended()
                && !crate::dock::is_desktop_occluded_by_foreground()
            {
                with_cw(hwnd, |w| {
                    if w.focused_input.is_none() && !w.dragging && !w.resizing {
                        w.refresh_state();
                        w.present_glass();
                    }
                });
            }
            0
        }
        WM_ACTIVATE => {
            if (wparam & 0xFFFF) == WA_INACTIVE {
                let mut flush: Option<(String, String)> = None;
                with_cw(hwnd, |w| {
                    if w.focused_input.is_some() {
                        flush = w.blur_and_collect_textarea_commit();
                        if flush.is_none() {
                            w.present_glass();
                        }
                    }
                });
                if let Some((act, val)) = flush {
                    with_cw(hwnd, |w| w.invoke_action(&act, &val));
                }
            }
            0
        }
        WM_LBUTTONDOWN => {
            let px = (lparam & 0xFFFF) as i16 as f32;
            let py = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            let edit_mode = crate::spatial_zones::is_edit_mode();
            with_cw(hwnd, |w| {
                let (card_x, card_y) = w.map_client_to_card(px, py);
                if !w.is_point_inside_card(card_x, card_y) {
                    return;
                }
                if edit_mode && w.is_point_on_resize_handle(card_x, card_y) {
                    let _ = w.blur_and_collect_textarea_commit();
                    let mut pt = POINT { x: 0, y: 0 };
                    unsafe {
                        GetCursorPos(&mut pt);
                        SetCapture(hwnd);
                    }
                    w.resizing = true;
                    w.resize_hovered = true;
                    w.last_drag_move_at = None;
                    w.resize_start_cursor = (pt.x, pt.y);
                    w.resize_start_w = w.logical_w as f32;
                    w.resize_start_h = w.logical_h as f32;
                    w.disarm_fold_anim_timer();
                    w.set_canvas_drag_active(true);
                    w.present_glass();
                    return;
                }
                let on_hit = w.hits.iter().any(|h| {
                    card_x >= h.left && card_x <= h.right && card_y >= h.top && card_y <= h.bottom
                });
                if on_hit || !edit_mode {
                    return;
                }
                let mut pt = POINT { x: 0, y: 0 };
                let mut wrc: RECT = unsafe { core::mem::zeroed() };
                unsafe {
                    GetCursorPos(&mut pt);
                    SetCapture(hwnd);
                }
                w.dragging = true;
                w.drag_moved = false;
                w.last_drag_move_at = None;
                w.drag_start_cursor = pt;
                w.drag_start_logical = (w.logical_x, w.logical_y);
                w.disarm_fold_anim_timer();
                w.set_canvas_drag_active(true);
                let (max_px, max_py) = crate::widgets::base::compute_max_widget_fold_padding(
                    w.logical_w,
                    w.logical_h,
                    &w.metrics,
                    &w.fold_cfg,
                );
                if max_px > w.fold_pad_x || max_py > w.fold_pad_y {
                    w.fold_pad_x = w.fold_pad_x.max(max_px);
                    w.fold_pad_y = w.fold_pad_y.max(max_py);
                    unsafe {
                        SetWindowPos(
                            hwnd,
                            null_mut(),
                            w.logical_x - w.fold_pad_x,
                            w.logical_y - w.fold_pad_y,
                            w.logical_w + w.fold_pad_x * 2,
                            w.logical_h + w.fold_pad_y * 2,
                            SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                    w.present_glass();
                }
                unsafe {
                    GetWindowRect(hwnd, &mut wrc);
                }
                w.drag_start_rect = wrc;
            });
            0
        }
        WM_MOUSEMOVE => {
            let px = (lparam & 0xFFFF) as i16 as f32;
            let py = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            with_cw(hwnd, |w| {
                if w.resizing {
                    let now = Instant::now();
                    if w.last_drag_move_at.is_some_and(|t| {
                        now.duration_since(t) < std::time::Duration::from_millis(16)
                    }) {
                        return;
                    }
                    w.last_drag_move_at = Some(now);
                    let mut cur = POINT { x: 0, y: 0 };
                    unsafe { GetCursorPos(&mut cur) };
                    let (new_w, new_h) = compute_cw_resize_target(w, cur);
                    if new_w != w.logical_w || new_h != w.logical_h {
                        let (pad_x, pad_y) = compute_cw_fold_padding(
                            w.logical_x,
                            w.logical_y,
                            new_w,
                            new_h,
                            &w.metrics,
                            &w.fold_cfg,
                        );
                        w.logical_w = new_w;
                        w.logical_h = new_h;
                        w.fold_pad_x = pad_x;
                        w.fold_pad_y = pad_y;
                        unsafe {
                            SetWindowPos(
                                hwnd,
                                null_mut(),
                                w.logical_x - pad_x,
                                w.logical_y - pad_y,
                                new_w + pad_x * 2,
                                new_h + pad_y * 2,
                                SWP_NOZORDER | SWP_NOACTIVATE,
                            );
                        }
                        w.present_glass();
                    }
                    return;
                }
                if !w.dragging {
                    if !w.mouse_tracked {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: core::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        if unsafe { TrackMouseEvent(&mut tme) } != 0 {
                            w.mouse_tracked = true;
                        }
                    }
                    let (card_x, card_y) = w.map_client_to_card(px, py);
                    let inside = w.is_point_inside_card(card_x, card_y);
                    let next_resize_hover = crate::spatial_zones::is_edit_mode()
                        && inside
                        && w.is_point_on_resize_handle(card_x, card_y);
                    let resize_hover_changed = next_resize_hover != w.resize_hovered;
                    w.resize_hovered = next_resize_hover;
                    let prev_hovered = w.widget_hovered;
                    w.set_widget_hovered(inside);
                    if resize_hover_changed && prev_hovered == inside {
                        w.present_glass();
                    }
                    return;
                }
                let now = Instant::now();
                if w.last_drag_move_at.is_some_and(|t| {
                    now.duration_since(t) < std::time::Duration::from_millis(16)
                }) {
                    return;
                }
                w.last_drag_move_at = Some(now);
                let mut pt = POINT { x: 0, y: 0 };
                unsafe { GetCursorPos(&mut pt) };
                let dx = pt.x - w.drag_start_cursor.x;
                let dy = pt.y - w.drag_start_cursor.y;
                if dx.abs() > 2 || dy.abs() > 2 {
                    w.drag_moved = true;
                }
                let (_grid, dock) = compute_cw_drag_dock(w, pt);
                w.logical_x = dock.x.round() as i32;
                w.logical_y = dock.y.round() as i32;
                let dpi = w.dpi();
                crate::desktop_layout::show_magnetic_seams(&dock.seams, dpi);
                unsafe {
                    SetWindowPos(
                        hwnd,
                        null_mut(),
                        w.logical_x - w.fold_pad_x,
                        w.logical_y - w.fold_pad_y,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                let pose = w.compute_current_pose(0.0);
                if let Some(glass) = w.glass.clone() {
                    w.apply_spatial_fold_matrix_with_pose(&glass, pose);
                }
            });
            0
        }
        WM_MOUSELEAVE => {
            with_cw(hwnd, |w| {
                w.mouse_tracked = false;
                let resize_hover_cleared = core::mem::replace(&mut w.resize_hovered, false);
                let prev_hovered = w.widget_hovered;
                w.set_widget_hovered(false);
                if resize_hover_cleared && !prev_hovered {
                    w.present_glass();
                }
            });
            0
        }
        WM_LBUTTONUP => {
            let px = (lparam & 0xFFFF) as i16 as f32;
            let py = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            with_cw(hwnd, |w| {
                if w.resizing {
                    w.resizing = false;
                    w.last_drag_move_at = None;
                    w.set_canvas_drag_active(false);
                    let mut cur = POINT { x: 0, y: 0 };
                    unsafe {
                        GetCursorPos(&mut cur);
                        ReleaseCapture();
                    }
                    let (final_w, final_h) = compute_cw_resize_target(w, cur);
                    w.logical_w = final_w;
                    w.logical_h = final_h;
                    let dpi_x = if w.metrics.dpi_scale_x > 0.1 {
                        w.metrics.dpi_scale_x
                    } else {
                        1.0
                    };
                    let dpi_y = if w.metrics.dpi_scale_y > 0.1 {
                        w.metrics.dpi_scale_y
                    } else {
                        1.0
                    };
                    let unscaled_w = ((w.logical_w as f32 / dpi_x).round() as u32).clamp(120, 720);
                    let unscaled_h = ((w.logical_h as f32 / dpi_y).round() as u32).clamp(72, 600);
                    w.pkg.meta.override_width = Some(unscaled_w);
                    w.pkg.meta.override_height = Some(unscaled_h);
                    let obs_id = w.obstacle_id();
                    crate::desktop_layout::record_authoritative_widget_size(
                        &obs_id,
                        unscaled_w as f32,
                        unscaled_h as f32,
                    );
                    let _ = save_custom_widget_meta(&w.pkg);
                    let (pad_x, pad_y) = compute_cw_fold_padding(
                        w.logical_x,
                        w.logical_y,
                        w.logical_w,
                        w.logical_h,
                        &w.metrics,
                        &w.fold_cfg,
                    );
                    w.fold_pad_x = pad_x;
                    w.fold_pad_y = pad_y;
                    let anchor = crate::desktop::resolve_above_desktop_anchor(hwnd);
                    unsafe {
                        SetWindowPos(
                            hwnd,
                            anchor,
                            w.logical_x - pad_x,
                            w.logical_y - pad_y,
                            w.logical_w + pad_x * 2,
                            w.logical_h + pad_y * 2,
                            SWP_NOACTIVATE,
                        );
                    }
                    let final_rect = RectF::new(
                        w.logical_x as f32,
                        w.logical_y as f32,
                        w.logical_w as f32,
                        w.logical_h as f32,
                    );
                    crate::desktop_layout::upsert_obstacle(
                        &obs_id,
                        SurfaceKind::CustomWidget,
                        final_rect,
                    );
                    w.last_sig = 0;
                    w.present_glass();
                    if w.host_hwnd != 0 {
                        unsafe { PostMessageW(w.host_hwnd as HWND, WM_HOST_SYNC_OVERLAYS, 0, 0) };
                    }
                    return;
                }
                if w.dragging {
                    let mut pt = POINT { x: 0, y: 0 };
                    unsafe {
                        GetCursorPos(&mut pt);
                        ReleaseCapture();
                    }
                    let moved = w.drag_moved
                        || (pt.x - w.drag_start_cursor.x).abs() > 2
                        || (pt.y - w.drag_start_cursor.y).abs() > 2;
                    w.dragging = false;
                    w.drag_moved = false;
                    w.last_drag_move_at = None;
                    w.set_canvas_drag_active(false);
                    crate::desktop_layout::hide_magnetic_seams();
                    if moved {
                        let dpi_x = if w.metrics.dpi_scale_x > 0.1 {
                            w.metrics.dpi_scale_x
                        } else {
                            1.0
                        };
                        let dpi_y = if w.metrics.dpi_scale_y > 0.1 {
                            w.metrics.dpi_scale_y
                        } else {
                            1.0
                        };
                        let obs_id = w.obstacle_id();
                        let (grid, dock) = compute_cw_drag_dock(w, pt);
                        let clamped = grid.clamp_rect_to_safe(RectF::new(
                            dock.x.round(),
                            dock.y.round(),
                            w.logical_w as f32,
                            w.logical_h as f32,
                        ));
                        w.logical_x = clamped.x.round() as i32;
                        w.logical_y = clamped.y.round() as i32;
                        let final_rect = RectF::new(
                            w.logical_x as f32,
                            w.logical_y as f32,
                            w.logical_w as f32,
                            w.logical_h as f32,
                        );
                        crate::desktop_layout::upsert_obstacle(
                            &obs_id,
                            SurfaceKind::CustomWidget,
                            final_rect,
                        );
                        let (pad_x, pad_y) = compute_cw_fold_padding(
                            w.logical_x,
                            w.logical_y,
                            w.logical_w,
                            w.logical_h,
                            &w.metrics,
                            &w.fold_cfg,
                        );
                        w.fold_pad_x = pad_x;
                        w.fold_pad_y = pad_y;
                        let anchor = crate::desktop::resolve_above_desktop_anchor(hwnd);
                        unsafe {
                            SetWindowPos(
                                hwnd,
                                anchor,
                                w.logical_x - pad_x,
                                w.logical_y - pad_y,
                                w.logical_w + pad_x * 2,
                                w.logical_h + pad_y * 2,
                                SWP_NOACTIVATE,
                            );
                        }
                        // Persist logical (x, y) without 3D fold padding to prevent drift.
                        let meta_x = ((w.logical_x as f64) / (dpi_x as f64)).round();
                        let meta_y = ((w.logical_y as f64) / (dpi_y as f64)).round();
                        w.pkg.meta.pos_x = meta_x;
                        w.pkg.meta.pos_y = meta_y;
                        crate::desktop_layout::record_authoritative_widget_pos(
                            &obs_id,
                            meta_x as f32,
                            meta_y as f32,
                        );
                        let _ = save_custom_widget_meta(&w.pkg);
                        w.last_sig = 0;
                        w.present_glass();
                        if w.host_hwnd != 0 {
                            unsafe {
                                PostMessageW(w.host_hwnd as HWND, WM_HOST_SYNC_OVERLAYS, 0, 0);
                            }
                        }
                        return;
                    } else {
                        let (pad_x, pad_y) = compute_cw_fold_padding(
                            w.logical_x,
                            w.logical_y,
                            w.logical_w,
                            w.logical_h,
                            &w.metrics,
                            &w.fold_cfg,
                        );
                        if pad_x != w.fold_pad_x || pad_y != w.fold_pad_y {
                            w.fold_pad_x = pad_x;
                            w.fold_pad_y = pad_y;
                            let anchor = crate::desktop::resolve_above_desktop_anchor(hwnd);
                            unsafe {
                                SetWindowPos(
                                    hwnd,
                                    anchor,
                                    w.logical_x - pad_x,
                                    w.logical_y - pad_y,
                                    w.logical_w + pad_x * 2,
                                    w.logical_h + pad_y * 2,
                                    SWP_NOACTIVATE,
                                );
                            }
                            w.present_glass();
                        } else if w.last_fold_interactive {
                            w.present_glass();
                        }
                    }
                }
                let (card_x, card_y) = w.map_client_to_card(px, py);
                if !w.is_point_inside_card(card_x, card_y) {
                    return;
                }
                if let Some(hit) = w
                    .hits
                    .iter()
                    .find(|h| {
                        card_x >= h.left && card_x <= h.right && card_y >= h.top && card_y <= h.bottom
                    })
                    .cloned()
                {
                    match hit.kind {
                        HitRegionKind::Input { key, action, is_textarea } => {
                            // If switching away from another focused textarea, commit it first!
                            let switching_from_ta = w
                                .focused_input
                                .as_ref()
                                .filter(|(old_k, old_act, old_ta)| {
                                    *old_ta && !old_act.is_empty() && old_k != &key
                                })
                                .map(|(old_k, old_act, _)| {
                                    let val = w
                                        .inputs
                                        .get(old_k)
                                        .map(|e| e.text.clone())
                                        .unwrap_or_default();
                                    (old_act.clone(), val)
                                });
                            if let Some((old_act, old_val)) = switching_from_ta {
                                w.invoke_action(&old_act, &old_val);
                            }
                            if let Some(ed) = w.inputs.get_mut(&key) {
                                ed.allow_newlines = is_textarea;
                            } else {
                                let cur = resolve_path(&w.state, &key)
                                    .map(|v| v.to_display_string())
                                    .unwrap_or_default();
                                w.inputs.insert(
                                    key.clone(),
                                    TextEditState::with_text(cur).with_allow_newlines(is_textarea),
                                );
                            }
                            w.set_input_focus(Some((key, action, is_textarea)));
                            w.present_glass();
                        }
                        HitRegionKind::Button { action, payload_tpl } => {
                            let prev_commit = w.blur_and_collect_textarea_commit();
                            let resolved_payload = if let Some(k) = payload_tpl.strip_prefix('@') {
                                let key = k.trim();
                                w.inputs
                                    .get(key)
                                    .map(|e| e.text.clone())
                                    .or_else(|| {
                                        if key.eq_ignore_ascii_case("input") {
                                            w.inputs.values().next().map(|e| e.text.clone())
                                        } else {
                                            None
                                        }
                                    })
                                    .unwrap_or_default()
                            } else {
                                resolve_template(&payload_tpl, &w.state)
                            };
                            if let Some((ta_act, ta_val)) = prev_commit {
                                if ta_act != action {
                                    w.invoke_action(&ta_act, &ta_val);
                                }
                            }
                            w.invoke_action(&action, &resolved_payload);
                        }
                    }
                } else if w.focused_input.is_some() {
                    if let Some((act, val)) = w.blur_and_collect_textarea_commit() {
                        w.invoke_action(&act, &val);
                    } else {
                        w.present_glass();
                    }
                }
            });
            0
        }
        WM_IME_SETCONTEXT => {
            let focused = with_cw(hwnd, |w| w.focused_input.is_some()).unwrap_or(false);
            let lp = if focused {
                strip_ime_composition_window_flag(lparam)
            } else {
                lparam
            };
            unsafe { DefWindowProcW(hwnd, msg, wparam, lp) }
        }
        WM_IME_STARTCOMPOSITION => {
            let anchor = with_cw(hwnd, |w| w.focused_input_ime_anchor()).flatten();
            if let Some((cx, cy, lh)) = anchor {
                TextEditState::handle_ime_start_composition(hwnd, cx, cy, lh);
                return 0;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_IME_COMPOSITION => {
            let mut suppress_def = false;
            with_cw(hwnd, |w| {
                let Some((key, _, is_ta)) = w.focused_input.clone() else {
                    return;
                };
                let (cx, cy, lh) = w.focused_input_ime_anchor().unwrap_or((24, 24, 20));
                let ed = w
                    .inputs
                    .entry(key)
                    .or_insert_with(|| TextEditState::new().with_allow_newlines(is_ta));
                ed.allow_newlines = is_ta;
                let outcome = ed.handle_ime_composition(hwnd, lparam, cx, cy, lh);
                if outcome.changed {
                    if let Some((ncx, ncy, nlh)) = w.focused_input_ime_anchor() {
                        TextEditState::handle_ime_start_composition(hwnd, ncx, ncy, nlh);
                    }
                    w.present_glass();
                }
                if outcome.handled_result {
                    suppress_def = true;
                }
            });
            if suppress_def {
                return 0;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_IME_ENDCOMPOSITION => {
            with_cw(hwnd, |w| {
                if let Some((key, _, _)) = w.focused_input.clone() {
                    if let Some(ed) = w.inputs.get_mut(&key) {
                        let had = !ed.composition.is_empty();
                        ed.handle_ime_end_composition();
                        if had {
                            w.present_glass();
                        }
                    }
                }
            });
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_KEYDOWN => {
            let vk = wparam as u32;
            let ctrl = is_ctrl_down();
            let shift = is_shift_down();
            let mut handled = false;
            with_cw(hwnd, |w| {
                let Some((key, act, is_ta)) = w.focused_input.clone() else {
                    return;
                };
                let ed = w
                    .inputs
                    .entry(key.clone())
                    .or_insert_with(|| TextEditState::new().with_allow_newlines(is_ta));
                ed.allow_newlines = is_ta;
                let res = ed.handle_keydown(
                    vk,
                    ctrl,
                    shift,
                    read_system_clipboard_text,
                    |s| {
                        let _ = write_system_clipboard_text(s);
                    },
                );
                match res {
                    TextEditAction::Cancel => {
                        if let Some((ta_act, ta_val)) = w.blur_and_collect_textarea_commit() {
                            w.invoke_action(&ta_act, &ta_val);
                        } else {
                            w.present_glass();
                        }
                        handled = true;
                    }
                    TextEditAction::Submit => {
                        if is_ta {
                            if let Some(ed) = w.inputs.get_mut(&key) {
                                ed.insert_str("\n");
                            }
                            if let Some((cx, cy, lh)) = w.focused_input_ime_anchor() {
                                TextEditState::handle_ime_start_composition(hwnd, cx, cy, lh);
                            }
                            w.present_glass();
                        } else {
                            let val = w.inputs.get(&key).map(|e| e.text.clone()).unwrap_or_default();
                            w.set_input_focus(None);
                            if !act.is_empty() {
                                w.invoke_action(&act, &val);
                            } else {
                                w.present_glass();
                            }
                        }
                        handled = true;
                    }
                    TextEditAction::TextChanged | TextEditAction::CaretOrSelectionChanged => {
                        if let Some((cx, cy, lh)) = w.focused_input_ime_anchor() {
                            TextEditState::handle_ime_start_composition(hwnd, cx, cy, lh);
                        }
                        w.present_glass();
                        handled = true;
                    }
                    TextEditAction::Copied => {
                        handled = true;
                    }
                    TextEditAction::Ignored => {}
                }
            });
            if handled {
                return 0;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_CHAR => {
            let mut handled = false;
            with_cw(hwnd, |w| {
                let Some((key, act, is_ta)) = w.focused_input.clone() else {
                    return;
                };
                let ed = w
                    .inputs
                    .entry(key.clone())
                    .or_insert_with(|| TextEditState::new().with_allow_newlines(is_ta));
                ed.allow_newlines = is_ta;
                match ed.handle_char(wparam) {
                    TextEditAction::TextChanged | TextEditAction::CaretOrSelectionChanged => {
                        if let Some((cx, cy, lh)) = w.focused_input_ime_anchor() {
                            TextEditState::handle_ime_start_composition(hwnd, cx, cy, lh);
                        }
                        w.present_glass();
                        handled = true;
                    }
                    TextEditAction::Submit => {
                        if is_ta {
                            if let Some(ed) = w.inputs.get_mut(&key) {
                                ed.insert_str("\n");
                            }
                            w.present_glass();
                        } else {
                            let val = w.inputs.get(&key).map(|e| e.text.clone()).unwrap_or_default();
                            w.set_input_focus(None);
                            if !act.is_empty() {
                                w.invoke_action(&act, &val);
                            } else {
                                w.present_glass();
                            }
                        }
                        handled = true;
                    }
                    TextEditAction::Cancel => {
                        if let Some((ta_act, ta_val)) = w.blur_and_collect_textarea_commit() {
                            w.invoke_action(&ta_act, &ta_val);
                        } else {
                            w.present_glass();
                        }
                        handled = true;
                    }
                    TextEditAction::Copied | TextEditAction::Ignored => {
                        if w.inputs
                            .get(&key)
                            .is_some_and(|e| e.high_surrogate.is_some())
                        {
                            handled = true;
                        }
                    }
                }
            });
            if handled {
                return 0;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_RBUTTONUP => {
            let px = (lparam & 0xFFFF) as i16 as f32;
            let py = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            let inside = with_cw(hwnd, |w| {
                let (card_x, card_y) = w.map_client_to_card(px, py);
                w.is_point_inside_card(card_x, card_y)
            })
            .unwrap_or(false);
            if inside {
                CustomWidgetInner::show_context_menu_for(hwnd);
            }
            0
        }
        WM_COMMAND => {
            match wparam & 0xFFFF {
                CMD_CW_TOGGLE_EDIT => {
                    let host_hwnd = with_cw(hwnd, |w| w.host_hwnd).unwrap_or(0);
                    if host_hwnd != 0 {
                        unsafe {
                            PostMessageW(
                                host_hwnd as HWND,
                                crate::spatial_zones::WM_HOST_TOGGLE_BENTO_EDIT,
                                0,
                                0,
                            );
                        }
                    } else {
                        let _ = crate::spatial_zones::toggle_edit_mode();
                        CustomWidgetManager::repaint_all_for_edit_mode();
                        crate::widgets::WidgetsManager::repaint_all_for_edit_mode();
                    }
                }
                CMD_CW_RESET_SIZE => {
                    with_cw(hwnd, |w| {
                        w.pkg.meta.override_width = None;
                        w.pkg.meta.override_height = None;
                        let _ = save_custom_widget_meta(&w.pkg);
                        let dpi_x = if w.metrics.dpi_scale_x > 0.1 {
                            w.metrics.dpi_scale_x
                        } else {
                            1.0
                        };
                        let dpi_y = if w.metrics.dpi_scale_y > 0.1 {
                            w.metrics.dpi_scale_y
                        } else {
                            1.0
                        };
                        let obs_id = w.obstacle_id();
                        let (eff_w, eff_h) = effective_cw_logical_size(&w.pkg);
                        crate::desktop_layout::record_authoritative_widget_size(
                            &obs_id,
                            eff_w as f32,
                            eff_h as f32,
                        );
                        let nw = ((eff_w as f32) * dpi_x).round().max(120.0) as i32;
                        let nh = ((eff_h as f32) * dpi_y).round().max(72.0) as i32;
                        let grid = cw_surface_grid(&w.metrics);
                        let clamped = grid.clamp_rect_to_safe(RectF::new(
                            w.logical_x as f32,
                            w.logical_y as f32,
                            nw as f32,
                            nh as f32,
                        ));
                        w.logical_x = clamped.x.round() as i32;
                        w.logical_y = clamped.y.round() as i32;
                        let (pad_x, pad_y) = compute_cw_fold_padding(
                            w.logical_x,
                            w.logical_y,
                            nw,
                            nh,
                            &w.metrics,
                            &w.fold_cfg,
                        );
                        w.logical_w = nw;
                        w.logical_h = nh;
                        w.fold_pad_x = pad_x;
                        w.fold_pad_y = pad_y;
                        let final_rect =
                            RectF::new(w.logical_x as f32, w.logical_y as f32, nw as f32, nh as f32);
                        crate::desktop_layout::upsert_obstacle(
                            &obs_id,
                            SurfaceKind::CustomWidget,
                            final_rect,
                        );
                        w.last_sig = 0;
                        let anchor = crate::desktop::resolve_above_desktop_anchor(hwnd);
                        unsafe {
                            SetWindowPos(
                                hwnd,
                                anchor,
                                w.logical_x - pad_x,
                                w.logical_y - pad_y,
                                nw + pad_x * 2,
                                nh + pad_y * 2,
                                SWP_NOACTIVATE,
                            );
                        }
                        w.present_glass();
                        if w.host_hwnd != 0 {
                            unsafe {
                                PostMessageW(w.host_hwnd as HWND, WM_HOST_SYNC_OVERLAYS, 0, 0);
                            }
                        }
                    });
                }
                CMD_CW_STUDIO => {
                    let _ = ipc::open_console_tab_on_demand(10);
                }
                CMD_CW_DISABLE => {
                    let mut host_hwnd = 0usize;
                    with_cw(hwnd, |w| {
                        w.pkg.meta.enabled = false;
                        let _ = save_custom_widget_meta(&w.pkg);
                        host_hwnd = w.host_hwnd;
                    });
                    if host_hwnd != 0 {
                        unsafe { PostMessageW(host_hwnd as HWND, WM_HOST_SYNC_OVERLAYS, 0, 0) };
                    }
                }
                _ => {}
            }
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            unsafe { ValidateRect(hwnd, null()) };
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

pub struct CustomWidgetManager;

impl CustomWidgetManager {
    pub fn sync(
        cfg: &HostConfig,
        metrics: &DesktopGridMetrics,
        glass: Option<&Arc<NativeGlassLib>>,
        host_hwnd: usize,
        visible: bool,
    ) {
        crate::desktop_layout::set_seam_glass(glass.cloned());
        let mut packages: Vec<CustomWidgetPackage> = load_custom_widget_packages(None)
            .into_iter()
            .filter(|p| p.meta.enabled)
            .collect();
        if packages.is_empty() {
            Self::destroy();
            return;
        }
        for pkg in packages.iter_mut() {
            let obs_id = format!("custom_widget:{}", pkg.manifest.id);
            if let Some((auth_x, auth_y)) =
                crate::desktop_layout::get_authoritative_widget_pos(&obs_id)
            {
                pkg.meta.pos_x = auth_x as f64;
                pkg.meta.pos_y = auth_y as f64;
            }
            if let Some((auth_w, auth_h)) =
                crate::desktop_layout::get_authoritative_widget_size(&obs_id)
            {
                pkg.meta.override_width = Some((auth_w.round() as u32).clamp(120, 720));
                pkg.meta.override_height = Some((auth_h.round() as u32).clamp(72, 600));
            }
        }
        let fold_cfg = cfg.spatial_fold_config();
        let grid = cw_surface_grid(metrics);
        let sync_sig = crate::config::hash_debug_sig(&(
            &packages,
            &cfg.widgets.material_style,
            cfg.bento_card_corner_radius,
            (
                fold_cfg.enabled,
                fold_cfg.mode,
                fold_cfg.max_angle_deg.to_bits(),
                fold_cfg.hover_flatten,
                fold_cfg.prismatic_rim_intensity.to_bits(),
            ),
            (
                crate::desktop_layout::current_magnetic_gap_px().to_bits(),
                crate::desktop_layout::current_dock_reserved_bottom_px().to_bits(),
            ),
            metrics,
            visible,
            glass.map(|g| g.wallpaper_signature()),
        ));
        let already_synced = LAST_CW_SYNC_SIG.with(|s| s.get() == sync_sig)
            && ACTIVE_CUSTOM_WIDGETS.with(|cell| {
                cell.try_borrow()
                    .ok()
                    .is_some_and(|g| g.len() == packages.len())
            });
        if already_synced {
            return;
        }

        // Zero-flicker in-place update when the same set of custom widgets is already alive
        let updated_in_place = ACTIVE_CUSTOM_WIDGETS.with(|cell| {
            let Ok(mut guard) = cell.try_borrow_mut() else {
                return false;
            };
            if guard.len() != packages.len() {
                return false;
            }
            let same_layout = guard.iter().zip(packages.iter()).all(|(cur, next)| {
                let cur_eff = effective_cw_logical_size(&cur.pkg);
                let next_eff = effective_cw_logical_size(next);
                let clamped = grid.clamp_rect_to_safe(RectF::new(
                    cur.logical_x as f32,
                    cur.logical_y as f32,
                    cur.logical_w as f32,
                    cur.logical_h as f32,
                ));
                !cur.hwnd.is_null()
                    && cur.pkg.folder_path == next.folder_path
                    && (cur_eff.0 - next_eff.0).abs() < 0.5
                    && (cur_eff.1 - next_eff.1).abs() < 0.5
                    && (cur.pkg.meta.pos_x - next.meta.pos_x).abs() < 0.5
                    && (cur.pkg.meta.pos_y - next.meta.pos_y).abs() < 0.5
                    && (clamped.x - cur.logical_x as f32).abs() < 1.0
                    && (clamped.y - cur.logical_y as f32).abs() < 1.0
                    && cur.pkg.logic_js == next.logic_js
                    && (cur.metrics.dpi_scale_x - metrics.dpi_scale_x).abs() < 0.01
                    && (cur.metrics.dpi_scale_y - metrics.dpi_scale_y).abs() < 0.01
            });
            if !same_layout {
                return false;
            }
            let mut placed_cw: Vec<DesktopObstacle> = Vec::with_capacity(guard.len());
            for (cur, next) in guard.iter_mut().zip(packages.iter()) {
                cur.pkg = next.clone();
                cur.material_style = cfg.widgets.material_style.clone();
                if cur.card_corner_radius != cfg.bento_card_corner_radius {
                    cur.card_corner_radius = cfg.bento_card_corner_radius;
                    cur.backdrop_buf.clear();
                }
                cur.metrics = *metrics;
                cur.host_hwnd = host_hwnd;
                cur.glass = glass.cloned();
                cur.fold_cfg = fold_cfg;
                if visible {
                    placed_cw.push(DesktopObstacle {
                        id: cur.obstacle_id(),
                        kind: SurfaceKind::CustomWidget,
                        rect: RectF::new(
                            cur.logical_x as f32,
                            cur.logical_y as f32,
                            cur.logical_w as f32,
                            cur.logical_h as f32,
                        ),
                    });
                }
                let (pad_x, pad_y) = compute_cw_fold_padding(
                    cur.logical_x,
                    cur.logical_y,
                    cur.logical_w,
                    cur.logical_h,
                    metrics,
                    &fold_cfg,
                );
                if cur.fold_pad_x != pad_x || cur.fold_pad_y != pad_y {
                    cur.fold_pad_x = pad_x;
                    cur.fold_pad_y = pad_y;
                    let anchor = crate::desktop::resolve_above_desktop_anchor(cur.hwnd);
                    unsafe {
                        SetWindowPos(
                            cur.hwnd,
                            anchor,
                            cur.logical_x - pad_x,
                            cur.logical_y - pad_y,
                            cur.logical_w + pad_x * 2,
                            cur.logical_h + pad_y * 2,
                            SWP_NOACTIVATE,
                        );
                    }
                }
                cur.visible = visible;
                if !visible {
                    cur.dragging = false;
                    cur.drag_moved = false;
                    cur.resizing = false;
                    cur.resize_hovered = false;
                    cur.last_drag_move_at = None;
                    cur.widget_hovered = false;
                    cur.set_canvas_drag_active(false);
                    cur.disarm_fold_anim_timer();
                }
            }
            crate::desktop_layout::replace_kind_obstacles(
                SurfaceKind::CustomWidget,
                if visible { placed_cw } else { Vec::new() },
            );
            for cur in guard.iter_mut() {
                cur.last_skin = -1;
                cur.present_glass();
                unsafe { ShowWindow(cur.hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE }) };
            }
            true
        });
        if updated_in_place {
            LAST_CW_SYNC_SIG.with(|s| s.set(sync_sig));
            return;
        }

        Self::destroy();

        let dx = if metrics.dpi_scale_x > 0.1 { metrics.dpi_scale_x } else { 1.0 };
        let dy = if metrics.dpi_scale_y > 0.1 { metrics.dpi_scale_y } else { 1.0 };

        unsafe {
            let hinst = GetModuleHandleW(null());
            let cls = to_wide_z("DeskPilot.RustHost.CustomWidget");
            let wc = WNDCLASSEXW {
                cbSize: core::mem::size_of::<WNDCLASSEXW>() as u32,
                style: 0,
                lpfnWndProc: Some(custom_widget_wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: null_mut(),
                hCursor: null_mut(),
                hbrBackground: null_mut(),
                lpszMenuName: null(),
                lpszClassName: cls.as_ptr(),
                hIconSm: null_mut(),
            };
            RegisterClassExW(&wc);

            let mut sync_obstacles: Vec<DesktopObstacle> =
                crate::desktop_layout::snapshot_obstacles(None)
                    .into_iter()
                    .filter(|o| o.kind != SurfaceKind::CustomWidget)
                    .collect();
            let mut placed_cw: Vec<DesktopObstacle> = Vec::with_capacity(packages.len());
            let mut planned = Vec::with_capacity(packages.len());
            let work_r = metrics.work_left + metrics.work_w;
            let work_b = metrics.work_top + metrics.work_h;
            for (idx, mut pkg) in packages.into_iter().enumerate() {
                let obs_id = format!("custom_widget:{}", pkg.manifest.id);
                let (eff_w, eff_h) = effective_cw_logical_size(&pkg);
                let w = ((eff_w as f32) * dx).round().max(120.0) as i32;
                let h = ((eff_h as f32) * dy).round().max(72.0) as i32;
                let px_x = (pkg.meta.pos_x as f32) * dx;
                let px_y = (pkg.meta.pos_y as f32) * dy;
                let invalid = pkg.meta.pos_x < 0.0
                    || px_x < (metrics.work_left as f32 - 40.0 * dx)
                    || px_x > (work_r as f32 - 40.0 * dx)
                    || pkg.meta.pos_y < 0.0
                    || px_y > (work_b as f32 - 40.0 * dy);
                let (x, y) = if invalid {
                    let slot = crate::desktop_layout::allocate_wing_slot_for_widget(
                        w as f32,
                        h as f32,
                        idx % 2 == 0,
                        &sync_obstacles,
                        &grid,
                    );
                    let sx = slot.x.round() as i32;
                    let sy = slot.y.round() as i32;
                    let meta_x = ((sx as f64) / (dx as f64)).round();
                    let meta_y = ((sy as f64) / (dy as f64)).round();
                    pkg.meta.pos_x = meta_x;
                    pkg.meta.pos_y = meta_y;
                    crate::desktop_layout::record_authoritative_widget_pos(
                        &obs_id,
                        meta_x as f32,
                        meta_y as f32,
                    );
                    let _ = save_custom_widget_meta(&pkg);
                    (sx, sy)
                } else {
                    let clamped =
                        grid.clamp_rect_to_safe(RectF::new(px_x, px_y, w as f32, h as f32));
                    (clamped.x.round() as i32, clamped.y.round() as i32)
                };
                let obs = DesktopObstacle {
                    id: obs_id,
                    kind: SurfaceKind::CustomWidget,
                    rect: RectF::new(x as f32, y as f32, w as f32, h as f32),
                };
                sync_obstacles.push(obs.clone());
                if visible {
                    placed_cw.push(obs);
                }
                planned.push((pkg, x, y, w, h));
            }
            crate::desktop_layout::replace_kind_obstacles(
                SurfaceKind::CustomWidget,
                if visible { placed_cw } else { Vec::new() },
            );

            let mut spawned = Vec::with_capacity(planned.len());
            for (pkg, x, y, w, h) in planned {
                let (pad_x, pad_y) = compute_cw_fold_padding(x, y, w, h, metrics, &fold_cfg);
                let surf_x = x - pad_x;
                let surf_y = y - pad_y;
                let surf_w = w + pad_x * 2;
                let surf_h = h + pad_y * 2;

                let hwnd = CreateWindowExW(
                    WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                    cls.as_ptr(),
                    cls.as_ptr(),
                    WS_POPUP,
                    surf_x,
                    surf_y,
                    surf_w,
                    surf_h,
                    null_mut(),
                    null_mut(),
                    hinst,
                    null(),
                );
                if hwnd.is_null() {
                    continue;
                }
                let dcomp_host = glass
                    .map(|g| g.create_dcomp_host(hwnd))
                    .unwrap_or(null_mut());
                if pkg.manifest.refresh_seconds > 0 {
                    let ms = (pkg.manifest.refresh_seconds.clamp(1, 3600) as u32) * 1000;
                    SetTimer(hwnd, TIMER_CW_REFRESH_ID, ms, None);
                }

                let mut inner = CustomWidgetInner {
                    hwnd,
                    host_hwnd,
                    dcomp_host,
                    pkg,
                    material_style: cfg.widgets.material_style.clone(),
                    card_corner_radius: cfg.bento_card_corner_radius,
                    metrics: *metrics,
                    glass: glass.cloned(),
                    sandbox: QjsWidgetRuntime::create(),
                    state: JsonVal::Obj(Vec::new()),
                    inputs: HashMap::new(),
                    focused_input: None,
                    hits: Vec::new(),
                    dragging: false,
                    drag_moved: false,
                    drag_start_cursor: POINT { x: 0, y: 0 },
                    drag_start_rect: RECT {
                        left: 0,
                        top: 0,
                        right: 0,
                        bottom: 0,
                    },
                    drag_start_logical: (x, y),
                    resizing: false,
                    resize_start_cursor: (0, 0),
                    resize_start_w: w as f32,
                    resize_start_h: h as f32,
                    resize_hovered: false,
                    last_drag_move_at: None,
                    canvas_drag_notified: false,
                    visible,
                    fold_cfg,
                    fold_pad_x: pad_x,
                    fold_pad_y: pad_y,
                    logical_x: x,
                    logical_y: y,
                    logical_w: w,
                    logical_h: h,
                    hover_spring: SpringTransition::with_tuning(0.0, 16.2, 0.88),
                    widget_hovered: false,
                    mouse_tracked: false,
                    fold_anim_active: false,
                    fold_anim_ticks: 0,
                    active_fold_matrix: None,
                    last_fold_interactive: false,
                    last_rim: PrismaticRimParams::disabled(),
                    backdrop_buf: Vec::new(),
                    last_sig: 0,
                    last_sx: 0,
                    last_sy: 0,
                    last_w: 0,
                    last_h: 0,
                    last_skin: -1,
                };
                inner.refresh_state();
                crate::desktop::apply_desktop_overlay_guards(hwnd);
                let anchor = crate::desktop::resolve_above_desktop_anchor(hwnd);
                // Position & Z-order while STILL HIDDEN, commit first DComp frame, THEN show — zero black flash.
                SetWindowPos(hwnd, anchor, surf_x, surf_y, surf_w, surf_h, SWP_NOACTIVATE);
                inner.present_glass();
                ShowWindow(hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
                spawned.push(inner);
            }

            let old = ACTIVE_CUSTOM_WIDGETS.with(|cell| {
                cell.try_borrow_mut()
                    .ok()
                    .map(|mut g| core::mem::replace(&mut *g, spawned))
            });
            drop(old);
            LAST_CW_SYNC_SIG.with(|s| s.set(sync_sig));
        }
    }

    #[allow(dead_code)]
    pub fn set_visible(visible: bool) {
        let hwnds: Vec<HWND> = ACTIVE_CUSTOM_WIDGETS.with(|cell| {
            cell.try_borrow_mut()
                .ok()
                .map(|mut g| {
                    let mut out = Vec::with_capacity(g.len());
                    for w in g.iter_mut() {
                        w.visible = visible;
                        if !visible {
                            w.dragging = false;
                            w.drag_moved = false;
                            w.resizing = false;
                            w.resize_hovered = false;
                            w.last_drag_move_at = None;
                            w.widget_hovered = false;
                            w.set_canvas_drag_active(false);
                            w.disarm_fold_anim_timer();
                        } else if !w.hwnd.is_null() {
                            let sig = w
                                .glass
                                .as_ref()
                                .map(|gl| gl.wallpaper_signature())
                                .unwrap_or(0);
                            if w.backdrop_buf.is_empty()
                                || sig != w.last_sig
                                || w.last_fold_interactive
                            {
                                w.present_glass();
                            }
                        }
                        if !w.hwnd.is_null() {
                            out.push(w.hwnd);
                        }
                    }
                    out
                })
                .unwrap_or_default()
        });
        for hwnd in hwnds {
            unsafe {
                ShowWindow(hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
            }
        }
    }

    /// Lightweight live-wallpaper glass refresh: repaints visible custom widgets in-place
    /// when `wp_sig` changed with ZERO `SetWindowPos` and ZERO window teardown.
    pub fn repaint_glass_only() {
        ACTIVE_CUSTOM_WIDGETS.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                for cw in guard.iter_mut() {
                    if cw.visible && !cw.hwnd.is_null() && !cw.dragging && !cw.resizing {
                        let sig = cw
                            .glass
                            .as_ref()
                            .map(|g| cw.current_backdrop_sig(g))
                            .unwrap_or(0);
                        if sig != cw.last_sig {
                            cw.present_glass();
                        }
                    }
                }
            }
        });
    }

    /// Lightweight live 3D spatial fold / prismatic rim preview across active custom widgets.
    #[allow(dead_code)]
    pub fn apply_live_spatial_update(update: &crate::ipc::LiveSpatialUpdate) {
        ACTIVE_CUSTOM_WIDGETS.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                for cw in guard.iter_mut() {
                    cw.apply_live_spatial_update(update);
                }
            }
        });
    }

    pub fn repaint_all_for_edit_mode() {
        let edit_now = crate::spatial_zones::is_edit_mode();
        if !edit_now {
            crate::desktop_layout::hide_magnetic_seams();
        }
        ACTIVE_CUSTOM_WIDGETS.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                for cw in guard.iter_mut() {
                    if !edit_now {
                        let had_capture = cw.dragging || cw.resizing;
                        cw.dragging = false;
                        cw.drag_moved = false;
                        cw.resizing = false;
                        cw.resize_hovered = false;
                        cw.last_drag_move_at = None;
                        cw.set_canvas_drag_active(false);
                        if had_capture {
                            unsafe {
                                ReleaseCapture();
                            }
                        }
                    }
                    if cw.visible && !cw.hwnd.is_null() {
                        cw.present_glass();
                    }
                }
            }
        });
    }

    /// Restores any accidentally hidden/minimized visible custom widgets and re-pins them above the desktop layer (e.g. after `Win+D`).
    pub fn ensure_all_above_desktop() {
        let hwnds: Vec<HWND> = ACTIVE_CUSTOM_WIDGETS.with(|cell| {
            cell.try_borrow()
                .ok()
                .map(|guard| {
                    guard
                        .iter()
                        .filter(|cw| cw.visible && !cw.hwnd.is_null())
                        .map(|cw| cw.hwnd)
                        .collect()
                })
                .unwrap_or_default()
        });
        for hwnd in hwnds {
            unsafe {
                if IsWindow(hwnd) == 0 {
                    continue;
                }
                if IsIconic(hwnd) != 0 || IsWindowVisible(hwnd) == 0 {
                    ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                }
            }
            crate::desktop::ensure_window_above_desktop(hwnd);
        }
    }

    pub fn destroy() {
        LAST_CW_SYNC_SIG.with(|s| s.set(0));
        crate::desktop_layout::replace_kind_obstacles(SurfaceKind::CustomWidget, Vec::new());
        crate::desktop_layout::hide_magnetic_seams();
        let old = ACTIVE_CUSTOM_WIDGETS.with(|cell| {
            cell.try_borrow_mut()
                .ok()
                .map(|mut g| core::mem::take(&mut *g))
        });
        drop(old);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_widget_textarea_ime_render_and_blur_commit_work() {
        let manifest_json = r#"{
            "id": "test_memo_ime",
            "name": "IME Memo",
            "width": 280,
            "height": 200,
            "layout": {
                "type": "vstack",
                "spacing": 8,
                "children": [
                    { "type": "input", "name": "title", "action": "save_title" },
                    { "type": "textarea", "name": "body", "height": 100, "action": "save_body" }
                ]
            }
        }"#;
        let manifest = parse_manifest_json(manifest_json).expect("manifest parses");
        let mut inputs = HashMap::new();
        let mut ta_edit = TextEditState::with_text("第一行\n第二").with_allow_newlines(true);
        ta_edit.set_composition("hang");
        inputs.insert("body".to_string(), ta_edit);

        let mut prims = Vec::new();
        let mut hits = Vec::new();
        render_node(
            &manifest.layout,
            &JsonVal::Obj(Vec::new()),
            16.0,
            13.0,
            264.0,
            187.0,
            1.0,
            &inputs,
            Some("body"),
            &mut prims,
            &mut hits,
            0,
        );

        // Inline composition text spliced in textarea + underline & caret OverlayLine primitives
        let has_spliced = prims.iter().any(|p| {
            matches!(p, OverlayPrimitive::Text(t) if t.text == "第一行\n第二hang")
        });
        assert!(has_spliced, "textarea must render inline IME composition");
        let line_count = prims
            .iter()
            .filter(|p| matches!(p, OverlayPrimitive::Line(_)))
            .count();
        assert!(
            line_count >= 2,
            "focused composing textarea should emit IME underline + caret line (got {})",
            line_count
        );

        // Multiline caret offset advances vertically across '\n'
        let (_, y0, lh) = compute_multiline_caret_offset("第一行\n第二", 0, 11.8, 220.0);
        let (_, y1, _) =
            compute_multiline_caret_offset("第一行\n第二", "第一行\n第二".len(), 11.8, 220.0);
        assert!(y1 >= y0 + lh * 0.8);

        // Blur collects & commits multiline textarea text and clears composition
        let pkg = CustomWidgetPackage {
            manifest,
            logic_js: "function render(){return {};}".to_string(),
            meta: CustomWidgetUserMeta::default(),
            folder_path: PathBuf::new(),
        };
        let mut cw = CustomWidgetInner {
            hwnd: null_mut(),
            host_hwnd: 0,
            dcomp_host: null_mut(),
            pkg,
            material_style: "frosted".to_string(),
            card_corner_radius: 18,
            metrics: DesktopGridMetrics::default(),
            glass: None,
            sandbox: None,
            state: JsonVal::Obj(Vec::new()),
            inputs,
            focused_input: Some(("body".to_string(), "save_body".to_string(), true)),
            hits,
            dragging: false,
            drag_moved: false,
            drag_start_cursor: POINT { x: 0, y: 0 },
            drag_start_rect: RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            },
            drag_start_logical: (0, 0),
            resizing: false,
            resize_start_cursor: (0, 0),
            resize_start_w: 280.0,
            resize_start_h: 200.0,
            resize_hovered: false,
            last_drag_move_at: None,
            canvas_drag_notified: false,
            visible: true,
            fold_cfg: SpatialFoldConfig::default(),
            fold_pad_x: 0,
            fold_pad_y: 0,
            logical_x: 0,
            logical_y: 0,
            logical_w: 280,
            logical_h: 200,
            hover_spring: SpringTransition::with_tuning(0.0, 16.2, 0.88),
            widget_hovered: false,
            mouse_tracked: false,
            fold_anim_active: false,
            fold_anim_ticks: 0,
            active_fold_matrix: None,
            last_fold_interactive: false,
            last_rim: PrismaticRimParams::disabled(),
            backdrop_buf: Vec::new(),
            last_sig: 0,
            last_sx: 0,
            last_sy: 0,
            last_w: 0,
            last_h: 0,
            last_skin: -1,
        };
        let anchor = cw.focused_input_ime_anchor().expect("focused input anchor");
        assert!(anchor.0 >= 16 && anchor.2 >= 14);

        let committed = cw.blur_and_collect_textarea_commit();
        assert_eq!(
            committed,
            Some(("save_body".to_string(), "第一行\n第二".to_string()))
        );
        assert!(cw.focused_input.is_none());
        assert!(cw.inputs["body"].composition.is_empty());
    }

    #[test]
    fn custom_widget_effective_size_and_resize_snap_work() {
        let manifest_json = r#"{
            "id": "test_snap_cw",
            "name": "Snap Test",
            "width": 280,
            "height": 160,
            "layout": { "type": "text", "text": "Hi" }
        }"#;
        let manifest = parse_manifest_json(manifest_json).expect("manifest");
        let mut pkg = CustomWidgetPackage {
            manifest,
            logic_js: String::new(),
            meta: CustomWidgetUserMeta::default(),
            folder_path: PathBuf::new(),
        };
        assert_eq!(effective_cw_logical_size(&pkg), (280.0, 160.0));

        pkg.meta.override_width = Some(420);
        pkg.meta.override_height = Some(264);
        assert_eq!(effective_cw_logical_size(&pkg), (420.0, 264.0));

        // 1.0x DPI 1px continuous scaling + bounds [120..=720, 72..=600]
        assert_eq!(snap_cw_resize_size(245.0, 139.0, 1.0, 1.0), (245.0, 139.0));
        assert_eq!(snap_cw_resize_size(245.4, 139.6, 1.0, 1.0), (245.0, 140.0));
        assert_eq!(snap_cw_resize_size(40.0, 20.0, 1.0, 1.0), (120.0, 72.0));
        assert_eq!(snap_cw_resize_size(1200.0, 1200.0, 1.0, 1.0), (720.0, 600.0));

        // 1.5x DPI 1px logical continuous scaling & DPI-aware bounds
        assert_eq!(
            snap_cw_resize_size(313.0 * 1.5 + 0.2, 187.0 * 1.5 - 0.2, 1.5, 1.5),
            (313.0 * 1.5, 187.0 * 1.5)
        );
        assert_eq!(
            snap_cw_resize_size(50.0, 30.0, 1.5, 1.5),
            (120.0 * 1.5, 72.0 * 1.5)
        );
        assert_eq!(
            snap_cw_resize_size(2000.0, 2000.0, 1.5, 1.5),
            (720.0 * 1.5, 600.0 * 1.5)
        );
    }

    #[test]
    fn custom_widget_resize_handle_strictly_requires_edit_mode() {
        let _guard = crate::widgets::base::EDIT_MODE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev = crate::spatial_zones::is_edit_mode();
        if prev {
            let _ = crate::spatial_zones::toggle_edit_mode();
        }
        let manifest_json = r#"{
            "id": "test_edit_gate_cw",
            "name": "Edit Gate",
            "width": 280,
            "height": 160,
            "layout": { "type": "text", "text": "Hi" }
        }"#;
        let manifest = parse_manifest_json(manifest_json).expect("manifest");
        let pkg = CustomWidgetPackage {
            manifest,
            logic_js: String::new(),
            meta: CustomWidgetUserMeta::default(),
            folder_path: PathBuf::new(),
        };
        let mut metrics = DesktopGridMetrics::default();
        metrics.dpi_scale_x = 1.0;
        metrics.dpi_scale_y = 1.0;
        metrics.work_left = 0;
        metrics.work_top = 0;
        metrics.work_w = 1920;
        metrics.work_h = 1040;
        let mut cw = CustomWidgetInner {
            hwnd: null_mut(),
            host_hwnd: 0,
            dcomp_host: null_mut(),
            pkg,
            material_style: "frosted".to_string(),
            card_corner_radius: 18,
            metrics,
            glass: None,
            sandbox: None,
            state: JsonVal::Obj(Vec::new()),
            inputs: HashMap::new(),
            focused_input: None,
            hits: Vec::new(),
            dragging: false,
            drag_moved: false,
            drag_start_cursor: POINT { x: 0, y: 0 },
            drag_start_rect: RECT { left: 0, top: 0, right: 0, bottom: 0 },
            drag_start_logical: (0, 0),
            resizing: false,
            resize_start_cursor: (0, 0),
            resize_start_w: 280.0,
            resize_start_h: 160.0,
            resize_hovered: false,
            last_drag_move_at: None,
            canvas_drag_notified: false,
            visible: true,
            fold_cfg: SpatialFoldConfig::default(),
            fold_pad_x: 0,
            fold_pad_y: 0,
            logical_x: 0,
            logical_y: 0,
            logical_w: 280,
            logical_h: 160,
            hover_spring: SpringTransition::with_tuning(0.0, 16.2, 0.88),
            widget_hovered: false,
            mouse_tracked: false,
            fold_anim_active: false,
            fold_anim_ticks: 0,
            active_fold_matrix: None,
            last_fold_interactive: false,
            last_rim: PrismaticRimParams::disabled(),
            backdrop_buf: Vec::new(),
            last_sig: 0,
            last_sx: 0,
            last_sy: 0,
            last_w: 0,
            last_h: 0,
            last_skin: -1,
        };
        assert!(!cw.is_point_on_resize_handle(276.0, 156.0));
        let _ = crate::spatial_zones::toggle_edit_mode();
        assert!(crate::spatial_zones::is_edit_mode());
        assert!(cw.is_point_on_resize_handle(276.0, 156.0));
        assert!(!cw.is_point_on_resize_handle(20.0, 20.0));

        // Live spatial update (0° -> 10° -> 0°) recomputes fold_pad_x/y immediately
        cw.logical_x = 40;
        cw.logical_y = 80;
        cw.fold_cfg.enabled = true;
        cw.fold_cfg.max_angle_deg = 0.0;
        cw.fold_pad_x = 0;
        cw.fold_pad_y = 0;
        cw.apply_live_spatial_update(&crate::ipc::LiveSpatialUpdate::MaxAngle(10.0));
        assert!(
            cw.fold_pad_x > 0 || cw.fold_pad_y > 0,
            "live MaxAngle 0 -> 10 must expand custom widget fold_pad_x/y"
        );
        cw.apply_live_spatial_update(&crate::ipc::LiveSpatialUpdate::MaxAngle(0.0));
        assert_eq!((cw.fold_pad_x, cw.fold_pad_y), (0, 0));

        if !prev {
            let _ = crate::spatial_zones::toggle_edit_mode();
        }
    }
}
