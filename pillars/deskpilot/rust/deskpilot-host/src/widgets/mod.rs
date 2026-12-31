//! Pure-Rust Built-In Desktop Widgets Manager (`widgets/`).
//!
//! Hosts all 12 built-in optical liquid-glass desktop widgets on the desktop layer (`HWND_BOTTOM`):
//! Clock, Pomodoro, Countdown, QuickNote, AudioSpectrum, Media,
//! Calendar, Weather, Todo, Almanac, Perf, Photo.

pub mod audio_loopback;
pub mod base;
pub mod core_widgets;
pub mod extra_widgets;

use std::cell::RefCell;
use std::ptr::{null, null_mut};
use std::sync::Arc;

use deskpilot_glass::{PrismaticRimParams, SpatialFoldConfig, SpringTransition};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
    VK_MENU,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, GetCursorPos,
    GetWindowRect, IDC_SIZENWSE, IsIconic, IsWindow, IsWindowVisible, KillTimer, LoadCursorW,
    MF_CHECKED, MF_POPUP, MF_SEPARATOR, MF_STRING, PostMessageW, RegisterClassExW, SW_HIDE,
    SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetCursor, SetTimer, SetWindowPos, ShowWindow,
    TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON, TPM_TOPALIGN, TrackPopupMenu, WM_ACTIVATE,
    WM_CAPTURECHANGED, WM_CHAR, WM_DESTROY, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCHITTEST, WM_RBUTTONUP, WM_SETCURSOR,
    WM_TIMER, WM_WINDOWPOSCHANGING, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
    WS_EX_TOOLWINDOW, WS_POPUP,
};

const WA_INACTIVE: usize = 0;
const CTX_CMD_SETTINGS: usize = 4;
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_SYSCOMMAND: u32 = 0x0112;
const SC_MINIMIZE: usize = 0xF020;
const HTCLIENT: LRESULT = 1;
const HTTRANSPARENT: LRESULT = -1;
const MA_NOACTIVATE: LRESULT = 3;

use crate::config::{DesktopGridMetrics, HostConfig};
use crate::desktop_layout::{DesktopObstacle, DesktopSurfaceGrid, RectF, SurfaceKind};
use crate::glass::NativeGlassLib;
use crate::ime_edit::{
    TextEditState, WM_IME_COMPOSITION, WM_IME_ENDCOMPOSITION, WM_IME_SETCONTEXT,
    WM_IME_STARTCOMPOSITION, is_ctrl_down, is_shift_down, strip_ime_composition_window_flag,
};
use crate::providers::{cached_weather, request_weather_async};
use crate::smtc::NativeCoreSmtc;

use base::{
    CTX_CMD_HIDE, CTX_CMD_MOVE_PAGE_BASE, CTX_CMD_PRIMARY, CTX_CMD_REFRESH, CTX_CMD_RESET_SIZE,
    CTX_CMD_TOGGLE_EDIT, CTX_CMD_TOGGLE_PIN_ALL_PAGES, TIMER_WIDGET_DRAG_SETTLE_ID,
    TIMER_WIDGET_FOLD_ANIM_ID, TIMER_WIDGET_MEDIA_FEEDBACK_ID,
    TIMER_WIDGET_TICK_ID, WIDGET_CONFIG_SAVE_LOCK, WIDGET_DRAG_SETTLE_MS, WM_HOST_SYNC_OVERLAYS,
    WM_WIDGET_WEATHER_READY, WidgetInstance, WidgetKind, WidgetRuntimeState,
    compute_default_widget_position_with_obstacles, compute_max_widget_fold_padding,
    compute_widget_fold_padding, persist_widget_logical_pos_async, snap_widget_resize_size,
    to_wide_z,
};

thread_local! {
    static ACTIVE_WIDGETS: RefCell<Vec<WidgetInstance>> = RefCell::new(Vec::new());
    static WIDGET_EDIT_FOCUSED_HWND: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static WIDGETS_HOST_HWND: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
}

fn compute_widget_resize_target(w: &WidgetInstance, cur: POINT) -> (i32, i32) {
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
    let (snapped_w, snapped_h) = snap_widget_resize_size(
        w.kind,
        w.resize_start_w + dx_px,
        w.resize_start_h + dy_px,
        dpi_x,
        dpi_y,
    );
    let work_rect = RectF::new(
        w.metrics.work_left as f32,
        w.metrics.work_top as f32,
        w.metrics.work_w as f32,
        w.metrics.work_h as f32,
    );
    let grid = DesktopSurfaceGrid::from_work_area(
        work_rect,
        dpi_x,
        dpi_y,
        crate::desktop_layout::current_magnetic_gap_px() as f32,
        crate::desktop_layout::current_dock_reserved_bottom_px(),
    );
    let safe = grid.safe_work_area();
    let safe_r = (safe.x + safe.w).round() as i32;
    let safe_b = (safe.y + safe.h).round() as i32;
    let (min_lw, min_lh) = w.kind.min_logical_size();
    let min_px_w = (min_lw * dpi_x).round() as i32;
    let min_px_h = (min_lh * dpi_y).round() as i32;
    let max_avail_w = (safe_r - w.logical_x).max(min_px_w);
    let max_avail_h = (safe_b - w.logical_y).max(min_px_h);
    let new_w = (snapped_w.round() as i32).clamp(min_px_w, max_avail_w);
    let new_h = (snapped_h.round() as i32).clamp(min_px_h, max_avail_h);
    (new_w, new_h)
}

fn compute_widget_drag_dock(
    w: &WidgetInstance,
    cur: POINT,
) -> (DesktopSurfaceGrid, crate::desktop_layout::MagneticDockResult, f32) {
    let dx_px = cur.x - w.drag_start_cursor.x;
    let dy_px = cur.y - w.drag_start_cursor.y;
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
    let work_rect = RectF::new(
        w.metrics.work_left as f32,
        w.metrics.work_top as f32,
        w.metrics.work_w as f32,
        w.metrics.work_h as f32,
    );
    let grid = DesktopSurfaceGrid::from_work_area(
        work_rect,
        dpi_x,
        dpi_y,
        crate::desktop_layout::current_magnetic_gap_px() as f32,
        crate::desktop_layout::current_dock_reserved_bottom_px(),
    );
    let candidate = RectF::new(
        (w.drag_start_logical.0 + dx_px) as f32,
        (w.drag_start_logical.1 + dy_px) as f32,
        w.logical_w as f32,
        w.logical_h as f32,
    );
    let obs_id = w.obstacle_id();
    let obstacles = crate::desktop_layout::snapshot_obstacles(Some(&obs_id));
    let free_mode = unsafe { (GetAsyncKeyState(VK_MENU as i32) as u16 & 0x8000) != 0 };
    let dock = crate::desktop_layout::snap_drag_rect_unified(
        candidate,
        &obstacles,
        &grid,
        free_mode,
    );
    (grid, dock, 0.5 * (dpi_x + dpi_y))
}

pub(super) fn set_widget_edit_focus_hwnd(hwnd: HWND, focused: bool) {
    let h = hwnd as usize;
    WIDGET_EDIT_FOCUSED_HWND.with(|c| {
        if focused {
            c.set(h);
        } else if c.get() == h {
            c.set(0);
        }
    });
}

#[inline]
fn should_skip_widget_periodic_tick(kind: WidgetKind, occluded: bool) -> bool {
    occluded && kind != WidgetKind::Pomodoro
}

#[inline]
fn should_present_widget_after_tick(occluded: bool, pomo_running: bool) -> bool {
    !occluded || !pomo_running
}

fn with_widget<F, R>(hwnd: HWND, f: F) -> Option<R>
where
    F: FnOnce(&mut WidgetInstance) -> R,
{
    ACTIVE_WIDGETS.with(|cell| {
        let mut list = cell.try_borrow_mut().ok()?;
        list.iter_mut().find(|w| w.hwnd == hwnd).map(f)
    })
}

fn show_widget_context_menu(
    hwnd: HWND,
    kind: WidgetKind,
    current_page: u8,
    pinned_all_pages: bool,
) -> usize {
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return 0;
        }
        let title_w = to_wide_z(&format!("✨ {}", kind.display_name()));
        AppendMenuW(menu, MF_STRING, 0, title_w.as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        if let Some(primary) = kind.context_primary_label() {
            let p_w = to_wide_z(primary);
            AppendMenuW(menu, MF_STRING, CTX_CMD_PRIMARY, p_w.as_ptr());
        }
        let refresh_w = to_wide_z("刷新组件");
        AppendMenuW(menu, MF_STRING, CTX_CMD_REFRESH, refresh_w.as_ptr());
        let edit_label = if crate::spatial_zones::is_edit_mode() {
            "退出积木编辑态 (Alt+E)"
        } else {
            "进入积木编辑态 (Alt+E)"
        };
        let edit_w = to_wide_z(edit_label);
        AppendMenuW(menu, MF_STRING, CTX_CMD_TOGGLE_EDIT, edit_w.as_ptr());
        let reset_sz_w = to_wide_z("重置默认尺寸");
        AppendMenuW(menu, MF_STRING, CTX_CMD_RESET_SIZE, reset_sz_w.as_ptr());
        if crate::spatial_zones::DesktopPagerManager::is_enabled() {
            let page_count = crate::spatial_zones::DesktopPagerManager::page_count();
            if page_count > 1 {
                let sub = CreatePopupMenu();
                if !sub.is_null() {
                    let names = crate::spatial_zones::DesktopPagerManager::page_names();
                    for p in 0..page_count.min(crate::spatial_zones::pager::MAX_DESKTOP_PAGES) {
                        let name = names.get(p as usize).map(String::as_str).unwrap_or("");
                        let lbl = if name.is_empty() {
                            format!("移至第 {} 页", p + 1)
                        } else {
                            format!("移至第 {} 页 · {name}", p + 1)
                        };
                        let flags = MF_STRING
                            | if !pinned_all_pages && p == current_page {
                                MF_CHECKED
                            } else {
                                0
                            };
                        let lbl_w = to_wide_z(&lbl);
                        AppendMenuW(sub, flags, CTX_CMD_MOVE_PAGE_BASE + p as usize, lbl_w.as_ptr());
                    }
                    AppendMenuW(sub, MF_SEPARATOR, 0, null());
                    let pin_flags = MF_STRING | if pinned_all_pages { MF_CHECKED } else { 0 };
                    let pin_w = to_wide_z("固定到所有页");
                    AppendMenuW(sub, pin_flags, CTX_CMD_TOGGLE_PIN_ALL_PAGES, pin_w.as_ptr());
                    let sub_title = to_wide_z("桌面分页");
                    AppendMenuW(menu, MF_POPUP, sub as usize, sub_title.as_ptr());
                }
            }
        }
        let settings_w = to_wide_z("打开小组件设置");
        AppendMenuW(menu, MF_STRING, CTX_CMD_SETTINGS, settings_w.as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        let hide_w = to_wide_z("隐藏此小组件");
        AppendMenuW(menu, MF_STRING, CTX_CMD_HIDE, hide_w.as_ptr());

        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        let cmd = TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD,
            pt.x,
            pt.y,
            0,
            hwnd,
            null(),
        ) as usize;
        DestroyMenu(menu);
        cmd
    }
}

unsafe extern "system" fn widget_wnd_proc(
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
            with_widget(hwnd, |w| {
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
        WM_SETCURSOR => {
            if crate::spatial_zones::is_edit_mode() {
                let on_resize = with_widget(hwnd, |w| {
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
        WM_TIMER => {
            if wparam == TIMER_WIDGET_FOLD_ANIM_ID {
                let _ = with_widget(hwnd, |w| {
                    if !w.dragging && !w.resizing {
                        w.step_fold_animation();
                    }
                });
            } else if wparam == TIMER_WIDGET_DRAG_SETTLE_ID {
                let _ = with_widget(hwnd, |w| {
                    w.disarm_drag_settle_timer();
                    if w.dragging && w.drag_moved {
                        w.present_glass();
                    }
                });
            } else if wparam == TIMER_WIDGET_MEDIA_FEEDBACK_ID {
                unsafe { KillTimer(hwnd, TIMER_WIDGET_MEDIA_FEEDBACK_ID) };
                let _ = with_widget(hwnd, |w| {
                    if w.kind == WidgetKind::Media {
                        let _ = core_widgets::tick_core_widget(w);
                        w.last_sig = 0;
                        w.present_glass();
                    }
                });
            } else if wparam == TIMER_WIDGET_TICK_ID && !crate::desktop::is_host_suspended() {
                let occluded = crate::dock::is_desktop_occluded_by_foreground();
                let _ = with_widget(hwnd, |w| {
                    if w.dragging || w.resizing {
                        return;
                    }
                    if should_skip_widget_periodic_tick(w.kind, occluded) {
                        return;
                    }
                    let changed = match w.kind {
                        WidgetKind::Clock
                        | WidgetKind::Pomodoro
                        | WidgetKind::Countdown
                        | WidgetKind::QuickNote
                        | WidgetKind::AudioSpectrum
                        | WidgetKind::Media => core_widgets::tick_core_widget(w),
                        WidgetKind::Calendar
                        | WidgetKind::Weather
                        | WidgetKind::Todo
                        | WidgetKind::Almanac
                        | WidgetKind::Perf
                        | WidgetKind::Photo => extra_widgets::tick_extra_widget(w),
                    };
                    if changed && should_present_widget_after_tick(occluded, w.state.pomo_running) {
                        w.present_glass();
                    }
                });
            }
            0
        }
        WM_WIDGET_WEATHER_READY => {
            let _ = with_widget(hwnd, |w| {
                if w.kind == WidgetKind::Weather {
                    w.state.weather = cached_weather(&w.cfg.weather_city);
                    w.present_glass();
                }
            });
            0
        }
        WM_LBUTTONDOWN => {
            let lx = (lparam & 0xFFFF) as i16 as f32;
            let ly = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            let edit_mode = crate::spatial_zones::is_edit_mode();
            let hit = with_widget(hwnd, |w| {
                let (card_x, card_y) = w.map_client_to_card(lx, ly);
                if !w.is_point_inside_card(card_x, card_y) {
                    return None;
                }
                if edit_mode && w.is_point_on_resize_handle(card_x, card_y) {
                    if w.kind == WidgetKind::Todo {
                        let _ = extra_widgets::finish_todo_input(w);
                    }
                    w.hovered_hit = None;
                    w.hover_pointer_active = false;
                    w.hover_pointer_nx = 0.0;
                    w.hover_pointer_ny = 0.0;
                    w.last_hover_frame_at = None;
                    let mut cur = POINT { x: 0, y: 0 };
                    unsafe {
                        GetCursorPos(&mut cur);
                        SetCapture(hwnd);
                    }
                    w.resizing = true;
                    w.resize_hovered = true;
                    w.last_drag_move_at = None;
                    w.resize_start_cursor = (cur.x, cur.y);
                    w.resize_start_w = w.logical_w as f32;
                    w.resize_start_h = w.logical_h as f32;
                    w.disarm_drag_settle_timer();
                    w.disarm_fold_anim_timer();
                    w.set_smooth_active(true);
                    w.set_canvas_drag_active(true);
                    w.present_glass();
                    return None;
                }
                if let Some((act, idx)) = w.hit_test(card_x, card_y) {
                    return Some((act, idx));
                }
                if w.kind == WidgetKind::Todo && extra_widgets::finish_todo_input(w) {
                    w.present_glass();
                }
                if !edit_mode {
                    return None;
                }
                w.hovered_hit = None;
                w.hover_pointer_active = false;
                w.hover_pointer_nx = 0.0;
                w.hover_pointer_ny = 0.0;
                w.last_hover_frame_at = None;
                let mut cur = POINT { x: 0, y: 0 };
                let mut rc = RECT {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                };
                unsafe {
                    GetCursorPos(&mut cur);
                    GetWindowRect(hwnd, &mut rc);
                    SetCapture(hwnd);
                }
                w.dragging = true;
                w.drag_moved = false;
                w.last_drag_move_at = None;
                w.drag_start_cursor = cur;
                w.drag_start_rect = rc;
                w.drag_start_logical = (w.logical_x, w.logical_y);
                w.disarm_drag_settle_timer();
                w.disarm_fold_anim_timer();
                w.set_smooth_active(true);
                w.set_canvas_drag_active(true);
                let (max_px, max_py) = compute_max_widget_fold_padding(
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
                None
            })
            .flatten();

            if let Some((action, index)) = hit {
                let _ = with_widget(hwnd, |w| {
                    let mut dirty = false;
                    if w.kind == WidgetKind::Todo
                        && action != "todo_input"
                        && action != "todo_add_submit"
                        && extra_widgets::finish_todo_input(w)
                    {
                        dirty = true;
                    }
                    let click_dirty = match w.kind {
                        WidgetKind::Clock
                        | WidgetKind::Pomodoro
                        | WidgetKind::Countdown
                        | WidgetKind::QuickNote
                        | WidgetKind::AudioSpectrum
                        | WidgetKind::Media => core_widgets::handle_core_click(w, action, index),
                        WidgetKind::Calendar
                        | WidgetKind::Weather
                        | WidgetKind::Todo
                        | WidgetKind::Almanac
                        | WidgetKind::Perf
                        | WidgetKind::Photo => extra_widgets::handle_extra_click(w, action, index),
                    };
                    if dirty || click_dirty {
                        w.present_glass();
                    }
                });
            }
            0
        }
        WM_SYSCOMMAND => {
            if (wparam & 0xFFF0) == SC_MINIMIZE {
                return 0;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_WINDOWPOSCHANGING => {
            let edit_focused = WIDGET_EDIT_FOCUSED_HWND.with(|c| c.get() == hwnd as usize);
            crate::desktop::handle_desktop_overlay_poschanging(hwnd, lparam, !edit_focused);
            0
        }
        WM_CAPTURECHANGED => {
            crate::desktop_layout::hide_magnetic_seams();
            let _ = with_widget(hwnd, |w| {
                let was_active = w.dragging || w.resizing || w.last_fold_interactive;
                w.dragging = false;
                w.drag_moved = false;
                w.resizing = false;
                w.resize_hovered = false;
                w.last_drag_move_at = None;
                w.hover_pointer_active = false;
                w.hover_pointer_nx = 0.0;
                w.hover_pointer_ny = 0.0;
                w.last_hover_frame_at = None;
                w.disarm_drag_settle_timer();
                w.set_smooth_active(false);
                w.set_canvas_drag_active(false);
                w.mouse_tracked = false;
                let hover_cleared = w.hovered_hit.take().is_some();
                if was_active || hover_cleared {
                    w.present_glass();
                }
            });
            0
        }
        WM_DESTROY => {
            crate::desktop_layout::hide_magnetic_seams();
            let _ = with_widget(hwnd, |w| {
                w.dragging = false;
                w.drag_moved = false;
                w.resizing = false;
                w.resize_hovered = false;
                w.last_drag_move_at = None;
                w.widget_hovered = false;
                w.hover_pointer_active = false;
                w.hover_pointer_nx = 0.0;
                w.hover_pointer_ny = 0.0;
                w.last_hover_frame_at = None;
                w.disarm_drag_settle_timer();
                w.disarm_fold_anim_timer();
                w.set_smooth_active(false);
                w.set_canvas_drag_active(false);
            });
            0
        }
        WM_MOUSEMOVE => {
            let lx = (lparam & 0xFFFF) as i16 as f32;
            let ly = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            let _ = with_widget(hwnd, |w| {
                if w.resizing {
                    let now = std::time::Instant::now();
                    if w.last_drag_move_at.is_some_and(|t| {
                        now.duration_since(t) < std::time::Duration::from_millis(16)
                    }) {
                        return;
                    }
                    w.last_drag_move_at = Some(now);
                    let mut cur = POINT { x: 0, y: 0 };
                    unsafe {
                        GetCursorPos(&mut cur);
                    }
                    let (new_w, new_h) = compute_widget_resize_target(w, cur);
                    if new_w != w.logical_w || new_h != w.logical_h {
                        let (pad_x, pad_y) = compute_widget_fold_padding(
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
                        w.win_rect = (w.logical_x, w.logical_y, new_w, new_h);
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
                    let (card_x, card_y) = w.map_client_to_card(lx, ly);
                    let inside = w.is_point_inside_card(card_x, card_y);
                    let next_resize_hover = crate::spatial_zones::is_edit_mode()
                        && inside
                        && w.is_point_on_resize_handle(card_x, card_y);
                    let resize_hover_changed = next_resize_hover != w.resize_hovered;
                    w.resize_hovered = next_resize_hover;
                    let next_hover = if inside && !next_resize_hover {
                        w.hit_test(card_x, card_y)
                    } else {
                        None
                    };
                    let hit_changed = next_hover != w.hovered_hit;
                    if hit_changed {
                        w.hovered_hit = next_hover;
                    }
                    let prev_widget_hovered = w.widget_hovered;
                    if inside {
                        let lw = w.logical_w.max(1) as f32;
                        let lh = w.logical_h.max(1) as f32;
                        let nx = ((card_x / lw) * 2.0 - 1.0).clamp(-1.0, 1.0);
                        let ny = ((card_y / lh) * 2.0 - 1.0).clamp(-1.0, 1.0);
                        let now = std::time::Instant::now();
                        let moved_enough = !w.hover_pointer_active
                            || (nx - w.hover_pointer_nx).abs() > 0.025
                            || (ny - w.hover_pointer_ny).abs() > 0.025;
                        let throttle_ready = w.last_hover_frame_at.is_none_or(|t| {
                            now.duration_since(t) >= std::time::Duration::from_millis(16)
                        });
                        if hit_changed || resize_hover_changed || (moved_enough && throttle_ready) {
                            w.hover_pointer_nx = nx;
                            w.hover_pointer_ny = ny;
                            w.hover_pointer_active = true;
                            w.last_hover_frame_at = Some(now);
                            w.set_widget_hovered(true);
                            if prev_widget_hovered {
                                w.present_glass();
                            }
                        } else {
                            w.set_widget_hovered(true);
                        }
                    } else {
                        let had_ptr = w.hover_pointer_active;
                        w.hover_pointer_active = false;
                        w.hover_pointer_nx = 0.0;
                        w.hover_pointer_ny = 0.0;
                        w.last_hover_frame_at = None;
                        w.set_widget_hovered(false);
                        if (hit_changed || resize_hover_changed || had_ptr) && !prev_widget_hovered {
                            w.present_glass();
                        }
                    }
                    return;
                }
                let now = std::time::Instant::now();
                if w.last_drag_move_at.is_some_and(|t| {
                    now.duration_since(t) < std::time::Duration::from_millis(16)
                }) {
                    return;
                }
                w.last_drag_move_at = Some(now);
                let mut cur = POINT { x: 0, y: 0 };
                unsafe {
                    GetCursorPos(&mut cur);
                }
                let dx_px = cur.x - w.drag_start_cursor.x;
                let dy_px = cur.y - w.drag_start_cursor.y;
                if dx_px.abs() > 3 || dy_px.abs() > 3 {
                    w.drag_moved = true;
                }
                if !w.drag_moved {
                    return;
                }
                let (_grid, dock, avg_dpi) = compute_widget_drag_dock(w, cur);
                let nx = dock.x.round() as i32;
                let ny = dock.y.round() as i32;
                w.logical_x = nx;
                w.logical_y = ny;
                w.win_rect.0 = nx;
                w.win_rect.1 = ny;
                crate::desktop_layout::show_magnetic_seams(&dock.seams, avg_dpi);

                // Pure native full-framerate pan move + live GPU 3D spatial fold matrix update
                // using full unflattened fold angle (`hover_t = 0.0`) so dragging into left/right
                // wings visibly folds in real time; arm an 80ms settle timer to refresh refraction/rim.
                unsafe {
                    SetWindowPos(
                        hwnd,
                        null_mut(),
                        nx - w.fold_pad_x,
                        ny - w.fold_pad_y,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    SetTimer(
                        hwnd,
                        TIMER_WIDGET_DRAG_SETTLE_ID,
                        WIDGET_DRAG_SETTLE_MS,
                        None,
                    );
                }
                let pose = w.compute_current_pose(0.0);
                if let Some(glass) = w.glass.clone() {
                    w.apply_spatial_fold_matrix_with_pose(&glass, pose);
                }
            });
            0
        }
        WM_LBUTTONUP => {
            let _ = with_widget(hwnd, |w| {
                if w.resizing {
                    w.resizing = false;
                    w.last_drag_move_at = None;
                    w.set_smooth_active(false);
                    w.set_canvas_drag_active(false);
                    let mut cur = POINT { x: 0, y: 0 };
                    unsafe {
                        GetCursorPos(&mut cur);
                        ReleaseCapture();
                    }
                    let (final_w, final_h) = compute_widget_resize_target(w, cur);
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
                    let (min_lw, min_lh) = w.kind.min_logical_size();
                    let (max_lw, max_lh) = w.kind.max_logical_size();
                    let logical_w_unscaled =
                        (w.logical_w as f32 / dpi_x).round().clamp(min_lw, max_lw) as i32;
                    let logical_h_unscaled =
                        (w.logical_h as f32 / dpi_y).round().clamp(min_lh, max_lh) as i32;
                    let key = w.kind.config_key();
                    w.cfg.custom_sizes.insert(
                        key.to_string(),
                        crate::config::WidgetSizeConfig {
                            width: logical_w_unscaled,
                            height: logical_h_unscaled,
                        },
                    );
                    let (pad_x, pad_y) = compute_widget_fold_padding(
                        w.logical_x,
                        w.logical_y,
                        w.logical_w,
                        w.logical_h,
                        &w.metrics,
                        &w.fold_cfg,
                    );
                    w.fold_pad_x = pad_x;
                    w.fold_pad_y = pad_y;
                    w.win_rect = (w.logical_x, w.logical_y, w.logical_w, w.logical_h);
                    w.sync_sig = compute_widget_sync_sig_with_fold(
                        w.kind,
                        &w.cfg,
                        &w.fold_cfg,
                        &w.metrics,
                        w.win_rect,
                        w.visible,
                    );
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
                    let obs_id = w.obstacle_id();
                    let final_rect = RectF::new(
                        w.logical_x as f32,
                        w.logical_y as f32,
                        w.logical_w as f32,
                        w.logical_h as f32,
                    );
                    crate::desktop_layout::upsert_obstacle(
                        &obs_id,
                        SurfaceKind::BuiltinWidget,
                        final_rect,
                    );
                    w.last_sig = 0;
                    w.present_glass();
                    crate::desktop_layout::record_authoritative_widget_size(
                        key,
                        logical_w_unscaled as f32,
                        logical_h_unscaled as f32,
                    );
                    let host_hwnd = w.host_hwnd;
                    std::thread::spawn(move || {
                        {
                            let _guard = WIDGET_CONFIG_SAVE_LOCK.lock();
                            let _ = crate::config::save_widget_custom_size(
                                None,
                                key,
                                logical_w_unscaled,
                                logical_h_unscaled,
                            );
                        }
                        if host_hwnd != 0 {
                            unsafe {
                                PostMessageW(host_hwnd as HWND, WM_HOST_SYNC_OVERLAYS, 0, 0);
                            }
                        }
                        crate::ipc::notify_console_host_refresh("widgets");
                    });
                    return;
                }
                if !w.dragging {
                    return;
                }
                crate::desktop_layout::hide_magnetic_seams();
                let mut cur = POINT { x: 0, y: 0 };
                unsafe {
                    GetCursorPos(&mut cur);
                    ReleaseCapture();
                }
                let moved = w.drag_moved
                    || (cur.x - w.drag_start_cursor.x).abs() > 3
                    || (cur.y - w.drag_start_cursor.y).abs() > 3;
                w.dragging = false;
                w.drag_moved = false;
                w.last_drag_move_at = None;
                w.disarm_drag_settle_timer();
                w.set_smooth_active(false);
                w.set_canvas_drag_active(false);
                if moved {
                    let (grid, dock, _) = compute_widget_drag_dock(w, cur);
                    let clamped = grid.clamp_rect_to_safe(RectF::new(
                        dock.x.round(),
                        dock.y.round(),
                        w.logical_w as f32,
                        w.logical_h as f32,
                    ));
                    let sx = clamped.x.round() as i32;
                    let sy = clamped.y.round() as i32;
                    let obs_id = w.obstacle_id();
                    let final_rect =
                        RectF::new(sx as f32, sy as f32, w.logical_w as f32, w.logical_h as f32);
                    crate::desktop_layout::upsert_obstacle(
                        &obs_id,
                        SurfaceKind::BuiltinWidget,
                        final_rect,
                    );
                    let (pad_x, pad_y) = compute_widget_fold_padding(
                        sx,
                        sy,
                        w.logical_w,
                        w.logical_h,
                        &w.metrics,
                        &w.fold_cfg,
                    );
                    w.logical_x = sx;
                    w.logical_y = sy;
                    w.fold_pad_x = pad_x;
                    w.fold_pad_y = pad_y;
                    w.win_rect = (sx, sy, w.logical_w, w.logical_h);
                    w.sync_sig = compute_widget_sync_sig_with_fold(
                        w.kind,
                        &w.cfg,
                        &w.fold_cfg,
                        &w.metrics,
                        w.win_rect,
                        w.visible,
                    );
                    let anchor = crate::desktop::resolve_above_desktop_anchor(hwnd);
                    unsafe {
                        SetWindowPos(
                            hwnd,
                            anchor,
                            sx - pad_x,
                            sy - pad_y,
                            w.logical_w + pad_x * 2,
                            w.logical_h + pad_y * 2,
                            SWP_NOACTIVATE,
                        );
                    }
                    w.last_sig = 0;
                    w.present_glass();
                    w.save_current_position();
                } else {
                    let (pad_x, pad_y) = compute_widget_fold_padding(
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
                        unsafe {
                            SetWindowPos(
                                hwnd,
                                null_mut(),
                                w.logical_x - pad_x,
                                w.logical_y - pad_y,
                                w.logical_w + pad_x * 2,
                                w.logical_h + pad_y * 2,
                                SWP_NOZORDER | SWP_NOACTIVATE,
                            );
                        }
                        w.present_glass();
                    } else if w.last_fold_interactive {
                        w.present_glass();
                    }
                }
            });
            0
        }
        WM_MOUSELEAVE => {
            let _ = with_widget(hwnd, |w| {
                w.mouse_tracked = false;
                let hover_cleared = w.hovered_hit.take().is_some();
                let resize_hover_cleared = core::mem::replace(&mut w.resize_hovered, false);
                let had_ptr = w.hover_pointer_active;
                w.hover_pointer_active = false;
                w.hover_pointer_nx = 0.0;
                w.hover_pointer_ny = 0.0;
                w.last_hover_frame_at = None;
                let was_widget_hovered = w.widget_hovered;
                w.set_widget_hovered(false);
                if (hover_cleared || resize_hover_cleared || had_ptr) && !was_widget_hovered {
                    w.present_glass();
                }
            });
            0
        }
        WM_ACTIVATE => {
            if (wparam & 0xFFFF) == WA_INACTIVE {
                let _ = with_widget(hwnd, |w| {
                    let mut dirty = match w.kind {
                        WidgetKind::QuickNote => core_widgets::finish_note_edit(w),
                        WidgetKind::Todo => extra_widgets::finish_todo_input(w),
                        _ => false,
                    };
                    w.mouse_tracked = false;
                    if w.hovered_hit.take().is_some() {
                        dirty = true;
                    }
                    if dirty {
                        w.present_glass();
                    }
                });
            }
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) & 0xFFFF) as i16;
            let _ = with_widget(hwnd, |w| {
                if w.kind == WidgetKind::Todo && extra_widgets::handle_todo_scroll(w, delta) {
                    w.present_glass();
                }
            });
            0
        }
        WM_IME_SETCONTEXT => {
            let focused = with_widget(hwnd, |w| w.is_text_input_focused()).unwrap_or(false);
            let lp = if focused {
                strip_ime_composition_window_flag(lparam)
            } else {
                lparam
            };
            unsafe { DefWindowProcW(hwnd, msg, wparam, lp) }
        }
        WM_IME_STARTCOMPOSITION => {
            let anchor = with_widget(hwnd, |w| {
                let raw = match w.kind {
                    WidgetKind::QuickNote if w.state.note_editing => {
                        Some(core_widgets::note_ime_anchor(w))
                    }
                    WidgetKind::Todo if w.state.todo_input_focused => {
                        Some(extra_widgets::todo_ime_anchor(w))
                    }
                    _ => None,
                }?;
                let (mx, my) = w.map_card_to_client(raw.0, raw.1);
                Some((mx, my, raw.2))
            })
            .flatten();
            if let Some((cx, cy, lh)) = anchor {
                TextEditState::handle_ime_start_composition(hwnd, cx, cy, lh);
                return 0;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_IME_COMPOSITION => {
            let mut suppress_def = false;
            let _ = with_widget(hwnd, |w| {
                let outcome = match w.kind {
                    WidgetKind::QuickNote if w.state.note_editing => {
                        core_widgets::handle_note_ime_composition(w, hwnd, lparam)
                    }
                    WidgetKind::Todo if w.state.todo_input_focused => {
                        extra_widgets::handle_todo_ime_composition(w, hwnd, lparam)
                    }
                    _ => return,
                };
                if outcome.changed {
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
            let _ = with_widget(hwnd, |w| {
                let dirty = match w.kind {
                    WidgetKind::QuickNote => core_widgets::handle_note_ime_end(w),
                    WidgetKind::Todo => extra_widgets::handle_todo_ime_end(w),
                    _ => false,
                };
                if dirty {
                    w.present_glass();
                }
            });
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_KEYDOWN => {
            let vk = wparam as u32;
            let ctrl = is_ctrl_down();
            let shift = is_shift_down();
            let mut handled = false;
            let _ = with_widget(hwnd, |w| {
                if !w.is_text_input_focused() {
                    return;
                }
                let (h, dirty) = match w.kind {
                    WidgetKind::QuickNote => core_widgets::handle_note_keydown(w, vk, ctrl, shift),
                    WidgetKind::Todo => extra_widgets::handle_todo_keydown(w, vk, ctrl, shift),
                    _ => (false, false),
                };
                handled = h;
                if dirty {
                    w.present_glass();
                }
            });
            if handled {
                return 0;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_CHAR => {
            let mut handled = false;
            let _ = with_widget(hwnd, |w| {
                if !w.is_text_input_focused() {
                    return;
                }
                let (h, dirty) = match w.kind {
                    WidgetKind::QuickNote => core_widgets::handle_note_char(w, wparam),
                    WidgetKind::Todo => extra_widgets::handle_todo_char(w, wparam),
                    _ => (false, false),
                };
                handled = h;
                if dirty {
                    w.present_glass();
                }
            });
            if handled {
                return 0;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_RBUTTONUP => {
            let lx = (lparam & 0xFFFF) as i16 as f32;
            let ly = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            let ctx_opt = with_widget(hwnd, |w| {
                let (card_x, card_y) = w.map_client_to_card(lx, ly);
                if w.is_point_inside_card(card_x, card_y) {
                    Some((w.kind, w.page_index, w.pinned_all_pages, w.host_hwnd))
                } else {
                    None
                }
            })
            .flatten();
            if let Some((kind, current_page, pinned_all_pages, w_host_hwnd)) = ctx_opt {
                let cmd = show_widget_context_menu(hwnd, kind, current_page, pinned_all_pages);
                match cmd {
                    CTX_CMD_PRIMARY => {
                        let _ = with_widget(hwnd, |w| {
                            let dirty = match w.kind {
                                WidgetKind::Clock => core_widgets::handle_core_click(w, "clock_style", 0),
                                WidgetKind::Pomodoro => core_widgets::handle_core_click(w, "pomo_mode", 0),
                                WidgetKind::AudioSpectrum => core_widgets::handle_core_click(w, "spec_palette", 0),
                                WidgetKind::QuickNote => core_widgets::handle_core_click(w, "note_edit", 0),
                                WidgetKind::Calendar => extra_widgets::handle_extra_click(w, "cal_today", 0),
                                WidgetKind::Weather => extra_widgets::handle_extra_click(w, "weather_refresh", 0),
                                WidgetKind::Photo => extra_widgets::handle_extra_click(w, "photo_next", 0),
                                _ => false,
                            };
                            if dirty {
                                w.present_glass();
                            }
                        });
                    }
                    CTX_CMD_REFRESH => {
                        let _ = with_widget(hwnd, |w| {
                            w.last_sig = 0;
                            match w.kind {
                                WidgetKind::Weather => {
                                    request_weather_async(
                                        &w.cfg.weather_city,
                                        true,
                                        w.hwnd as usize,
                                        WM_WIDGET_WEATHER_READY,
                                    );
                                }
                                WidgetKind::Photo => {
                                    w.state.reload_photo_folder(&w.cfg.photo_folder);
                                }
                                _ => {}
                            }
                            w.present_glass();
                        });
                    }
                    CTX_CMD_TOGGLE_EDIT => {
                        let mut host_hwnd = with_widget(hwnd, |w| w.host_hwnd).unwrap_or(0);
                        if host_hwnd == 0 {
                            host_hwnd = WIDGETS_HOST_HWND.with(|c| c.get());
                        }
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
                            WidgetsManager::repaint_all_for_edit_mode();
                            crate::custom_widget::CustomWidgetManager::repaint_all_for_edit_mode();
                        }
                    }
                    CTX_CMD_RESET_SIZE => {
                        let _ = with_widget(hwnd, |w| {
                            let key = w.kind.config_key();
                            w.cfg.custom_sizes.remove(key);
                            let defaults = crate::config::DesktopWidgetsConfig::default();
                            match w.kind {
                                WidgetKind::QuickNote => {
                                    w.cfg.note_width = defaults.note_width;
                                    w.cfg.note_height = defaults.note_height;
                                }
                                WidgetKind::AudioSpectrum => {
                                    w.cfg.spectrum_width = defaults.spectrum_width;
                                    w.cfg.spectrum_height = defaults.spectrum_height;
                                }
                                _ => {}
                            }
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
                            let (lw, lh) = w.kind.logical_size(&w.cfg);
                            let nw = (lw * dpi_x).round().max(120.0) as i32;
                            let nh = (lh * dpi_y).round().max(64.0) as i32;
                            let work_r = w.metrics.work_left + w.metrics.work_w;
                            let work_b = w.metrics.work_top + w.metrics.work_h;
                            w.logical_x = w
                                .logical_x
                                .clamp(w.metrics.work_left, (work_r - nw).max(w.metrics.work_left));
                            w.logical_y = w
                                .logical_y
                                .clamp(w.metrics.work_top, (work_b - nh).max(w.metrics.work_top));
                            let (pad_x, pad_y) = compute_widget_fold_padding(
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
                            w.win_rect = (w.logical_x, w.logical_y, nw, nh);
                            w.sync_sig = compute_widget_sync_sig_with_fold(
                                w.kind,
                                &w.cfg,
                                &w.fold_cfg,
                                &w.metrics,
                                w.win_rect,
                                w.visible,
                            );
                            let obs_id = w.obstacle_id();
                            let final_rect =
                                RectF::new(w.logical_x as f32, w.logical_y as f32, nw as f32, nh as f32);
                            crate::desktop_layout::upsert_obstacle(
                                &obs_id,
                                SurfaceKind::BuiltinWidget,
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
                            crate::desktop_layout::record_authoritative_widget_size(key, lw, lh);
                            let host_hwnd = w.host_hwnd;
                            std::thread::spawn(move || {
                                {
                                    let _guard = WIDGET_CONFIG_SAVE_LOCK.lock();
                                    let _ = crate::config::clear_widget_custom_size(None, key);
                                }
                                if host_hwnd != 0 {
                                    unsafe {
                                        PostMessageW(
                                            host_hwnd as HWND,
                                            WM_HOST_SYNC_OVERLAYS,
                                            0,
                                            0,
                                        );
                                    }
                                }
                                crate::ipc::notify_console_host_refresh("widgets");
                            });
                        });
                    }
                    CTX_CMD_SETTINGS => {
                        crate::ipc::open_console_tab_on_demand(3);
                    }
                    CTX_CMD_HIDE => {
                        let _ = with_widget(hwnd, |w| w.hide_and_persist());
                    }
                    CTX_CMD_TOGGLE_PIN_ALL_PAGES => {
                        let host = if w_host_hwnd != 0 {
                            w_host_hwnd as usize
                        } else {
                            WIDGETS_HOST_HWND.with(|c| c.get()) as usize
                        };
                        let _ = crate::spatial_zones::DesktopPagerManager::toggle_widget_pin_all_pages(
                            kind.config_key(),
                            host,
                        );
                    }
                    cmd if (CTX_CMD_MOVE_PAGE_BASE
                        ..CTX_CMD_MOVE_PAGE_BASE
                            + crate::spatial_zones::pager::MAX_DESKTOP_PAGES as usize)
                        .contains(&cmd) =>
                    {
                        let target_page = (cmd - CTX_CMD_MOVE_PAGE_BASE) as u8;
                        let host = if w_host_hwnd != 0 {
                            w_host_hwnd as usize
                        } else {
                            WIDGETS_HOST_HWND.with(|c| c.get()) as usize
                        };
                        crate::spatial_zones::DesktopPagerManager::move_widget_to_page(
                            kind.config_key(),
                            target_page,
                            host,
                        );
                    }
                    _ => {}
                }
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

pub fn compute_widget_sync_sig_with_fold(
    kind: WidgetKind,
    wcfg: &crate::config::DesktopWidgetsConfig,
    fold_cfg: &SpatialFoldConfig,
    metrics: &DesktopGridMetrics,
    rect: (i32, i32, i32, i32),
    visible: bool,
) -> u64 {
    let fold_sig = (
        fold_cfg.enabled,
        fold_cfg.mode,
        fold_cfg.max_angle_deg.to_bits(),
        fold_cfg.hover_flatten,
        fold_cfg.prismatic_rim_intensity.to_bits(),
    );
    let base = (
        kind,
        rect,
        visible,
        (
            metrics.work_left,
            metrics.work_top,
            metrics.work_w,
            metrics.work_h,
        ),
        metrics.dpi_scale_x.to_bits(),
        metrics.dpi_scale_y.to_bits(),
        &wcfg.material_style,
        wcfg.enable_wallpaper_refraction,
        wcfg.widget_opacity.to_bits(),
        fold_sig,
    );
    match kind {
        WidgetKind::Clock => crate::config::hash_debug_sig(&(base, &wcfg.clock_style)),
        WidgetKind::Pomodoro => crate::config::hash_debug_sig(&(
            base,
            wcfg.focus_minutes,
            wcfg.short_break_minutes,
            wcfg.long_break_minutes,
        )),
        WidgetKind::Countdown => crate::config::hash_debug_sig(&(
            base,
            &wcfg.countdown_title,
            &wcfg.countdown_target_date,
        )),
        WidgetKind::QuickNote => {
            crate::config::hash_debug_sig(&(base, &wcfg.note_title, &wcfg.note_text))
        }
        WidgetKind::AudioSpectrum => crate::config::hash_debug_sig(&(
            base,
            wcfg.spectrum_bar_count,
            &wcfg.spectrum_palette,
        )),
        WidgetKind::Weather => crate::config::hash_debug_sig(&(base, &wcfg.weather_city)),
        WidgetKind::Todo => crate::config::hash_debug_sig(&(base, &wcfg.todo_items)),
        WidgetKind::Photo => crate::config::hash_debug_sig(&(
            base,
            &wcfg.photo_folder,
            wcfg.photo_interval_seconds,
        )),
        WidgetKind::Media | WidgetKind::Calendar | WidgetKind::Almanac | WidgetKind::Perf => {
            crate::config::hash_debug_sig(&base)
        }
    }
}

#[allow(dead_code)]
pub fn compute_widget_sync_sig(
    kind: WidgetKind,
    wcfg: &crate::config::DesktopWidgetsConfig,
    metrics: &DesktopGridMetrics,
    rect: (i32, i32, i32, i32),
    visible: bool,
) -> u64 {
    compute_widget_sync_sig_with_fold(
        kind,
        wcfg,
        &SpatialFoldConfig::default(),
        metrics,
        rect,
        visible,
    )
}

pub struct WidgetsManager;

impl WidgetsManager {
    pub fn set_host_hwnd(host_hwnd: usize) {
        let h = host_hwnd as isize;
        WIDGETS_HOST_HWND.with(|c| c.set(h));
        ACTIVE_WIDGETS.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                for w in guard.iter_mut() {
                    w.host_hwnd = h;
                }
            }
        });
    }

    pub fn sync(
        cfg: &HostConfig,
        metrics: &DesktopGridMetrics,
        glass: Option<&Arc<NativeGlassLib>>,
        smtc: Option<&Arc<NativeCoreSmtc>>,
        visible: bool,
    ) {
        crate::desktop_layout::set_seam_glass(glass.cloned());
        let enabled_kinds: Vec<WidgetKind> = WidgetKind::ALL
            .iter()
            .copied()
            .filter(|k| k.is_enabled(&cfg.widgets))
            .collect();
        if enabled_kinds.is_empty() {
            Self::destroy();
            return;
        }

        let dx = if metrics.dpi_scale_x > 0.1 {
            metrics.dpi_scale_x
        } else {
            1.0
        };
        let dy = if metrics.dpi_scale_y > 0.1 {
            metrics.dpi_scale_y
        } else {
            1.0
        };

        // Drain existing active widgets outside RefCell borrow so we can diff incrementally
        // and drop disabled widgets cleanly with zero DestroyWindow re-entrancy.
        let existing_list: Vec<WidgetInstance> = ACTIVE_WIDGETS.with(|cell| {
            cell.try_borrow_mut()
                .ok()
                .map(|mut g| core::mem::take(&mut *g))
                .unwrap_or_default()
        });
        let mut existing_map: std::collections::HashMap<WidgetKind, WidgetInstance> =
            existing_list.into_iter().map(|w| (w.kind, w)).collect();

        unsafe {
            let hinst = GetModuleHandleW(null());
            let cls = to_wide_z("DeskPilot.RustHost.DesktopWidget");
            let wc = WNDCLASSEXW {
                cbSize: core::mem::size_of::<WNDCLASSEXW>() as u32,
                style: 0,
                lpfnWndProc: Some(widget_wnd_proc),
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

            let mut next_active = Vec::with_capacity(enabled_kinds.len());
            let work_r = metrics.work_left + metrics.work_w;
            let work_b = metrics.work_top + metrics.work_h;
            let work_rect = RectF::new(
                metrics.work_left as f32,
                metrics.work_top as f32,
                metrics.work_w as f32,
                metrics.work_h as f32,
            );
            let grid = DesktopSurfaceGrid::from_work_area(
                work_rect,
                dx,
                dy,
                crate::desktop_layout::current_magnetic_gap_px() as f32,
                crate::desktop_layout::current_dock_reserved_bottom_px(),
            );
            let fold_cfg = cfg.spatial_fold_config();

            let pages_enabled = cfg.desktop_pages.enabled;
            let active_page = cfg.desktop_pages.clamped_active_page();
            let mut placed_widgets: Vec<(DesktopObstacle, Option<u8>)> =
                Vec::with_capacity(enabled_kinds.len());
            let mut planned: Vec<(WidgetKind, i32, i32, i32, i32, u8, bool)> =
                Vec::with_capacity(enabled_kinds.len());
            for (slot_idx, kind) in enabled_kinds.into_iter().enumerate() {
                let key = kind.config_key();
                let w_page = if pages_enabled {
                    cfg.desktop_pages.widget_page(key)
                } else {
                    0
                };
                let w_pinned = pages_enabled && cfg.desktop_pages.is_widget_pinned(key);
                let (min_w, min_h) = kind.min_logical_size();
                let (max_w, max_h) = kind.max_logical_size();
                let (lw, lh) = if let Some((aw, ah)) =
                    crate::desktop_layout::get_authoritative_widget_size(key)
                {
                    (aw.clamp(min_w, max_w), ah.clamp(min_h, max_h))
                } else {
                    kind.logical_size(&cfg.widgets)
                };
                let w = (lw * dx).round().max((min_w * dx).round()) as i32;
                let h = (lh * dy).round().max((min_h * dy).round()) as i32;
                let (cx, cy) = if let Some((ax, ay)) =
                    crate::desktop_layout::get_authoritative_widget_pos(key)
                {
                    (ax as f64, ay as f64)
                } else {
                    kind.config_pos(&cfg.widgets)
                };
                let px_x = (cx as f32) * dx;
                let px_y = (cy as f32) * dy;
                let invalid = cx < 0.0
                    || cy < 0.0
                    || px_x < (metrics.work_left as f32 - 40.0 * dx)
                    || px_x > (work_r as f32 - 40.0 * dx)
                    || px_y > (work_b as f32 - 40.0 * dy);
                let (x, y) = if invalid {
                    let mut page_obstacles: Vec<DesktopObstacle> =
                        crate::desktop_layout::snapshot_obstacles_for_page(None, w_page)
                            .into_iter()
                            .filter(|o| o.kind != SurfaceKind::BuiltinWidget)
                            .collect();
                    for (prev_obs, prev_page) in &placed_widgets {
                        if prev_page.is_none() || *prev_page == Some(w_page) || w_pinned {
                            page_obstacles.push(prev_obs.clone());
                        }
                    }
                    let (ax, ay) = compute_default_widget_position_with_obstacles(
                        slot_idx,
                        w,
                        h,
                        metrics,
                        &page_obstacles,
                    );
                    let lx = (ax as f32 / dx).round();
                    let ly = (ay as f32 / dy).round();
                    crate::desktop_layout::record_authoritative_widget_pos(key, lx, ly);
                    persist_widget_logical_pos_async(kind, lx, ly);
                    (ax, ay)
                } else {
                    let clamped = grid.clamp_rect_to_safe(RectF::new(
                        px_x.round(),
                        px_y.round(),
                        w as f32,
                        h as f32,
                    ));
                    (clamped.x.round() as i32, clamped.y.round() as i32)
                };
                if visible {
                    let obs = DesktopObstacle {
                        id: format!("widget:{key}"),
                        kind: SurfaceKind::BuiltinWidget,
                        rect: RectF::new(x as f32, y as f32, w as f32, h as f32),
                    };
                    let obs_page = if w_pinned { None } else { Some(w_page) };
                    placed_widgets.push((obs, obs_page));
                }
                planned.push((kind, x, y, w, h, w_page, w_pinned));
            }
            crate::desktop_layout::replace_kind_obstacles_with_pages(
                SurfaceKind::BuiltinWidget,
                if visible { placed_widgets } else { Vec::new() },
            );

            for (kind, x, y, w, h, w_page, w_pinned) in planned {
                let w_visible = crate::spatial_zones::pager::effective_card_visibility(
                    visible,
                    w_page,
                    active_page,
                    w_pinned,
                    pages_enabled,
                );
                let (pad_x, pad_y) = compute_widget_fold_padding(x, y, w, h, metrics, &fold_cfg);
                let surf_x = x - pad_x;
                let surf_y = y - pad_y;
                let surf_w = w + pad_x * 2;
                let surf_h = h + pad_y * 2;
                let target_rect = (x, y, w, h);
                let sig = compute_widget_sync_sig_with_fold(
                    kind,
                    &cfg.widgets,
                    &fold_cfg,
                    metrics,
                    target_rect,
                    w_visible,
                );

                if let Some(mut inst) = existing_map.remove(&kind) {
                    inst.host_hwnd = WIDGETS_HOST_HWND.with(|c| c.get());
                    let page_meta_changed =
                        inst.page_index != w_page || inst.pinned_all_pages != w_pinned;
                    let radius_changed = inst.card_corner_radius != cfg.bento_card_corner_radius;
                    if inst.sync_sig == sig && !radius_changed && !page_meta_changed {
                        next_active.push(inst);
                        continue;
                    }
                    let old_city = inst.cfg.weather_city.clone();
                    let old_photo_dir = inst.cfg.photo_folder.clone();
                    let rect_changed = inst.win_rect != target_rect
                        || inst.fold_pad_x != pad_x
                        || inst.fold_pad_y != pad_y;
                    let vis_changed = inst.visible != w_visible;
                    inst.cfg = cfg.widgets.clone();
                    inst.metrics = *metrics;
                    inst.glass = glass.cloned();
                    inst.smtc = smtc.cloned();
                    inst.fold_cfg = fold_cfg;
                    inst.fold_pad_x = pad_x;
                    inst.fold_pad_y = pad_y;
                    inst.logical_x = x;
                    inst.logical_y = y;
                    inst.logical_w = w;
                    inst.logical_h = h;
                    inst.card_corner_radius = cfg.bento_card_corner_radius;
                    if radius_changed {
                        inst.backdrop_buf.clear();
                    }
                    inst.sync_sig = sig;
                    inst.visible = w_visible;
                    inst.page_index = w_page;
                    inst.pinned_all_pages = w_pinned;
                    inst.win_rect = target_rect;
                    inst.last_sig = 0;

                    if kind == WidgetKind::Weather && old_city != cfg.widgets.weather_city {
                        inst.state.weather = cached_weather(&cfg.widgets.weather_city);
                        request_weather_async(
                            &cfg.widgets.weather_city,
                            true,
                            inst.hwnd as usize,
                            WM_WIDGET_WEATHER_READY,
                        );
                    } else if kind == WidgetKind::Photo && old_photo_dir != cfg.widgets.photo_folder
                    {
                        inst.state.reload_photo_folder(&cfg.widgets.photo_folder);
                    } else if kind == WidgetKind::QuickNote && !inst.state.note_editing {
                        inst.state.note_text = cfg.widgets.note_text.clone();
                        inst.state.note_edit.sync_external(&inst.state.note_text);
                    }

                    if rect_changed || (vis_changed && w_visible) {
                        let anchor = crate::desktop::resolve_above_desktop_anchor(inst.hwnd);
                        SetWindowPos(
                            inst.hwnd,
                            anchor,
                            surf_x,
                            surf_y,
                            surf_w,
                            surf_h,
                            SWP_NOACTIVATE,
                        );
                    }
                    if !w_visible {
                        inst.dragging = false;
                        inst.drag_moved = false;
                        inst.resizing = false;
                        inst.resize_hovered = false;
                        inst.last_drag_move_at = None;
                        inst.widget_hovered = false;
                        inst.hover_pointer_active = false;
                        inst.hover_pointer_nx = 0.0;
                        inst.hover_pointer_ny = 0.0;
                        inst.last_hover_frame_at = None;
                        inst.disarm_drag_settle_timer();
                        inst.disarm_fold_anim_timer();
                        inst.set_smooth_active(false);
                        inst.set_canvas_drag_active(false);
                    }
                    if w_visible {
                        inst.present_glass();
                    }
                    if vis_changed {
                        ShowWindow(
                            inst.hwnd,
                            if w_visible { SW_SHOWNOACTIVATE } else { SW_HIDE },
                        );
                    }
                    next_active.push(inst);
                    continue;
                }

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
                crate::desktop::apply_desktop_overlay_guards(hwnd);
                let dcomp_host = glass
                    .map(|g| g.create_dcomp_host(hwnd))
                    .unwrap_or(null_mut());
                let tick_ms = kind.tick_interval_ms();
                if tick_ms > 0 {
                    SetTimer(hwnd, TIMER_WIDGET_TICK_ID, tick_ms, None);
                }

                let mut inst = WidgetInstance {
                    kind,
                    hwnd,
                    host_hwnd: WIDGETS_HOST_HWND.with(|c| c.get()),
                    dcomp_host,
                    cfg: cfg.widgets.clone(),
                    metrics: *metrics,
                    glass: glass.cloned(),
                    smtc: smtc.cloned(),
                    state: WidgetRuntimeState::from_config(kind, &cfg.widgets),
                    hits: Vec::new(),
                    hovered_hit: None,
                    mouse_tracked: false,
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
                    smooth_active: false,
                    canvas_drag_notified: false,
                    fold_cfg,
                    fold_pad_x: pad_x,
                    fold_pad_y: pad_y,
                    logical_x: x,
                    logical_y: y,
                    logical_w: w,
                    logical_h: h,
                    hover_spring: SpringTransition::with_tuning(0.0, 16.2, 0.88),
                    widget_hovered: false,
                    hover_pointer_nx: 0.0,
                    hover_pointer_ny: 0.0,
                    hover_pointer_active: false,
                    last_hover_frame_at: None,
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
                    card_corner_radius: cfg.bento_card_corner_radius,
                    sync_sig: sig,
                    visible: w_visible,
                    page_index: w_page,
                    pinned_all_pages: w_pinned,
                    win_rect: target_rect,
                };

                if kind == WidgetKind::Weather {
                    request_weather_async(
                        &cfg.widgets.weather_city,
                        false,
                        hwnd as usize,
                        WM_WIDGET_WEATHER_READY,
                    );
                } else if kind == WidgetKind::Media || kind == WidgetKind::AudioSpectrum {
                    if let Some(s) = inst.smtc.as_ref() {
                        inst.state.media_snap = s.query_snapshot();
                    }
                } else if kind == WidgetKind::Perf {
                    inst.state.telemetry = crate::providers::sample_telemetry_now();
                }

                let anchor = crate::desktop::resolve_above_desktop_anchor(hwnd);
                // Position & Z-order while STILL HIDDEN, commit first DComp frame, THEN show — zero black flash.
                SetWindowPos(hwnd, anchor, surf_x, surf_y, surf_w, surf_h, SWP_NOACTIVATE);
                if w_visible {
                    inst.present_glass();
                }
                ShowWindow(
                    hwnd,
                    if w_visible { SW_SHOWNOACTIVATE } else { SW_HIDE },
                );
                next_active.push(inst);
            }

            let has_spectrum = next_active
                .iter()
                .any(|w| w.kind == WidgetKind::AudioSpectrum && w.visible);
            if has_spectrum {
                audio_loopback::ensure_started();
            } else {
                audio_loopback::stop();
            }

            // Drop any widgets that were disabled cleanly outside ACTIVE_WIDGETS borrow
            drop(existing_map);

            let old = ACTIVE_WIDGETS.with(|cell| {
                cell.try_borrow_mut()
                    .ok()
                    .map(|mut g| core::mem::replace(&mut *g, next_active))
            });
            drop(old);
        }
    }

    /// Synchronizes live `TodoWidget` items from `config.json` (called when Dynamic Island mutates Todos).
    pub fn refresh_todos_from_config() {
        let latest = crate::config::load_host_config(None).widgets.todo_items;
        ACTIVE_WIDGETS.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                for w in guard.iter_mut() {
                    if w.kind == WidgetKind::Todo {
                        w.state.todo_items = latest.clone();
                        w.state.todo_scroll = w
                            .state
                            .todo_scroll
                            .min(w.state.todo_items.len().saturating_sub(1));
                        w.present_glass();
                    }
                }
            }
        });
    }

    #[allow(dead_code)]
    pub fn set_visible(visible: bool) {
        let pages_enabled = crate::spatial_zones::DesktopPagerManager::is_enabled();
        let active_page = crate::spatial_zones::DesktopPagerManager::active_page();
        Self::apply_active_page_visibility(active_page, pages_enabled, visible);
    }

    /// Collects non-pinned widget HWNDs & home surface origins on `page` for GPU slide transitions.
    pub(crate) fn collect_page_slide_handles(
        page: u8,
    ) -> Vec<crate::spatial_zones::pager::SlideSurfaceHandle> {
        ACTIVE_WIDGETS.with(|cell| {
            cell.try_borrow()
                .ok()
                .map(|guard| {
                    guard
                        .iter()
                        .filter(|w| !w.pinned_all_pages && w.page_index == page && !w.hwnd.is_null())
                        .map(|w| crate::spatial_zones::pager::SlideSurfaceHandle {
                            hwnd: w.hwnd,
                            home_x: w.logical_x - w.fold_pad_x,
                            home_y: w.logical_y - w.fold_pad_y,
                        })
                        .collect()
                })
                .unwrap_or_default()
        })
    }

    /// Ensures widgets on `page` have fresh glass frames before sliding into view.
    pub(crate) fn prepare_page_for_reveal(page: u8) {
        ACTIVE_WIDGETS.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                for w in guard.iter_mut() {
                    if !w.pinned_all_pages && w.page_index == page && !w.hwnd.is_null() {
                        let sig = w
                            .glass
                            .as_ref()
                            .map(|gl| w.current_backdrop_sig(gl))
                            .unwrap_or(0);
                        if w.backdrop_buf.is_empty()
                            || sig != w.last_sig
                            || w.last_fold_interactive
                        {
                            w.present_glass();
                        }
                    }
                }
            }
        });
    }

    /// Applies exact page-scoped & pin-aware visibility across all active built-in widgets.
    pub(crate) fn apply_active_page_visibility(
        active_page: u8,
        pages_enabled: bool,
        overlays_visible: bool,
    ) {
        let mut spectrum_visible = false;
        let actions: Vec<(HWND, bool)> = ACTIVE_WIDGETS.with(|cell| {
            cell.try_borrow_mut()
                .ok()
                .map(|mut g| {
                    let mut out = Vec::with_capacity(g.len());
                    for w in g.iter_mut() {
                        let target_vis = crate::spatial_zones::pager::effective_card_visibility(
                            overlays_visible,
                            w.page_index,
                            active_page,
                            w.pinned_all_pages,
                            pages_enabled,
                        );
                        w.visible = target_vis;
                        if target_vis && w.kind == WidgetKind::AudioSpectrum {
                            spectrum_visible = true;
                        }
                        if !target_vis {
                            w.dragging = false;
                            w.drag_moved = false;
                            w.resizing = false;
                            w.resize_hovered = false;
                            w.last_drag_move_at = None;
                            w.widget_hovered = false;
                            w.hover_pointer_active = false;
                            w.hover_pointer_nx = 0.0;
                            w.hover_pointer_ny = 0.0;
                            w.last_hover_frame_at = None;
                            w.disarm_drag_settle_timer();
                            w.disarm_fold_anim_timer();
                            w.set_smooth_active(false);
                            w.set_canvas_drag_active(false);
                        } else if !w.hwnd.is_null() {
                            let sig = w
                                .glass
                                .as_ref()
                                .map(|gl| w.current_backdrop_sig(gl))
                                .unwrap_or(0);
                            if w.backdrop_buf.is_empty()
                                || sig != w.last_sig
                                || w.last_fold_interactive
                            {
                                w.present_glass();
                            }
                        }
                        if !w.hwnd.is_null() {
                            out.push((w.hwnd, target_vis));
                        }
                    }
                    out
                })
                .unwrap_or_default()
        });
        for (hwnd, show) in actions {
            if show {
                crate::desktop::ensure_window_above_desktop(hwnd);
            }
            unsafe {
                ShowWindow(hwnd, if show { SW_SHOWNOACTIVATE } else { SW_HIDE });
            }
        }
        if spectrum_visible {
            audio_loopback::ensure_started();
        } else {
            audio_loopback::stop();
        }
    }

    /// Lightweight live-wallpaper glass refresh: repaints at most `max_count` stale desktop widgets
    /// per UI turn with ZERO `SetWindowPos` and ZERO Z-order changes; returns `true` if more remain.
    pub fn repaint_glass_batch(max_count: usize) -> bool {
        let limit = max_count.max(1);
        ACTIVE_WIDGETS.with(|cell| {
            let Ok(mut guard) = cell.try_borrow_mut() else {
                return false;
            };
            let mut updated = 0usize;
            for w in guard.iter_mut() {
                if !w.visible || w.hwnd.is_null() || w.dragging || w.resizing {
                    continue;
                }
                let sig = w
                    .glass
                    .as_ref()
                    .map(|g| w.current_backdrop_sig(g))
                    .unwrap_or(0);
                if sig != w.last_sig {
                    if updated >= limit {
                        return true;
                    }
                    w.present_glass();
                    updated += 1;
                }
            }
            false
        })
    }

    #[allow(dead_code)]
    pub fn repaint_glass_only() {
        while Self::repaint_glass_batch(usize::MAX) {}
    }

    /// Lightweight live 3D spatial fold / prismatic rim preview across active built-in widgets.
    #[allow(dead_code)]
    pub fn apply_live_spatial_update(update: &crate::ipc::LiveSpatialUpdate) {
        ACTIVE_WIDGETS.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                for w in guard.iter_mut() {
                    w.apply_live_spatial_update(update);
                }
            }
        });
    }

    pub fn repaint_all_for_edit_mode() {
        let edit_now = crate::spatial_zones::is_edit_mode();
        if !edit_now {
            crate::desktop_layout::hide_magnetic_seams();
        }
        ACTIVE_WIDGETS.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                for w in guard.iter_mut() {
                    if !edit_now {
                        let had_capture = w.dragging || w.resizing;
                        w.dragging = false;
                        w.drag_moved = false;
                        w.resizing = false;
                        w.resize_hovered = false;
                        w.last_drag_move_at = None;
                        if had_capture {
                            w.disarm_drag_settle_timer();
                            w.set_smooth_active(false);
                            w.set_canvas_drag_active(false);
                            unsafe {
                                ReleaseCapture();
                            }
                        }
                    }
                    if w.visible && !w.hwnd.is_null() {
                        w.present_glass();
                    }
                }
            }
        });
    }

    /// Restores any accidentally hidden/minimized visible built-in widgets and re-pins them above the desktop layer (e.g. after `Win+D`).
    pub fn ensure_all_above_desktop() {
        let hwnds: Vec<HWND> = ACTIVE_WIDGETS.with(|cell| {
            cell.try_borrow()
                .ok()
                .map(|guard| {
                    guard
                        .iter()
                        .filter(|w| w.visible && !w.hwnd.is_null())
                        .map(|w| w.hwnd)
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
        WIDGET_EDIT_FOCUSED_HWND.with(|c| c.set(0));
        audio_loopback::stop();
        crate::desktop_layout::replace_kind_obstacles(SurfaceKind::BuiltinWidget, Vec::new());
        crate::desktop_layout::hide_magnetic_seams();
        let old = ACTIVE_WIDGETS.with(|cell| {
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
    use deskpilot_glass::OverlayPrimitive;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_LEFT, VK_RETURN};

    fn make_headless_widget(kind: WidgetKind) -> WidgetInstance {
        let mut cfg = crate::config::DesktopWidgetsConfig::default();
        cfg.note_text = "初始便签".to_string();
        let mut metrics = DesktopGridMetrics::default();
        metrics.dpi_scale_x = 1.0;
        metrics.dpi_scale_y = 1.0;
        WidgetInstance {
            kind,
            hwnd: null_mut(),
            host_hwnd: 0,
            dcomp_host: null_mut(),
            cfg: cfg.clone(),
            metrics,
            glass: None,
            smtc: None,
            state: WidgetRuntimeState::from_config(kind, &cfg),
            hits: Vec::new(),
            hovered_hit: None,
            mouse_tracked: false,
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
            resize_start_w: 268.0,
            resize_start_h: 248.0,
            resize_hovered: false,
            last_drag_move_at: None,
            smooth_active: false,
            canvas_drag_notified: false,
            fold_cfg: SpatialFoldConfig::default(),
            fold_pad_x: 0,
            fold_pad_y: 0,
            logical_x: 0,
            logical_y: 0,
            logical_w: 268,
            logical_h: 248,
            hover_spring: SpringTransition::with_tuning(0.0, 16.2, 0.88),
            widget_hovered: false,
            hover_pointer_nx: 0.0,
            hover_pointer_ny: 0.0,
            hover_pointer_active: false,
            last_hover_frame_at: None,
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
            card_corner_radius: 18,
            sync_sig: 0,
            visible: true,
            page_index: 0,
            pinned_all_pages: false,
            win_rect: (0, 0, 268, 248),
        }
    }

    #[test]
    fn quick_note_ime_newlines_surrogates_and_scene_rendering_work() {
        let mut w = make_headless_widget(WidgetKind::QuickNote);
        assert!(w.state.note_edit.allow_newlines);
        assert_eq!(w.state.note_edit.text, "初始便签");

        w.state.note_editing = true;
        // Enter inserts newline at cursor
        let (handled, dirty) = core_widgets::handle_note_keydown(&mut w, VK_RETURN as u32, false, false);
        assert!(handled && dirty);
        assert_eq!(w.state.note_text, "初始便签\n");
        // Follow-up WM_CHAR(0x0D) suppressed cleanly (no double newline)
        let (_, dirty2) = core_widgets::handle_note_char(&mut w, 0x0D);
        assert!(!dirty2);
        assert_eq!(w.state.note_text, "初始便签\n");

        // UTF-16 surrogate pair Emoji 🚀
        let (h_hi, d_hi) = core_widgets::handle_note_char(&mut w, 0xD83D);
        assert!(h_hi && !d_hi);
        let (h_lo, d_lo) = core_widgets::handle_note_char(&mut w, 0xDE80);
        assert!(h_lo && d_lo);
        assert_eq!(w.state.note_text, "初始便签\n🚀");

        // Live IME pre-edit composition renders inline + underline + caret
        w.state.note_edit.set_composition("nihao");
        let mut prims = Vec::new();
        let mut hits = Vec::new();
        core_widgets::build_core_widget_scene(
            WidgetKind::QuickNote,
            &w.cfg,
            &w.state,
            268.0,
            248.0,
            1.0,
            &mut prims,
            &mut hits,
        );
        assert!(prims.iter().any(|p| {
            matches!(
                p,
                OverlayPrimitive::Text(t) if t.text == "初始便签\n🚀nihao"
            ) || matches!(
                p,
                OverlayPrimitive::LegibleText(lt) if lt.text.text == "初始便签\n🚀nihao"
            )
        }));
        assert!(
            prims
                .iter()
                .filter(|p| matches!(p, OverlayPrimitive::Line(_)))
                .count()
                >= 2
        );
        let (ax, ay, lh) = core_widgets::note_ime_anchor(&w);
        assert!(ax >= 24 && ay >= 46 && lh >= 14);
    }

    #[test]
    fn todo_widget_ime_editing_surrogates_and_scene_rendering_work() {
        let mut w = make_headless_widget(WidgetKind::Todo);
        assert!(!w.state.todo_edit.allow_newlines);
        w.state.todo_input_focused = true;

        // Commit CJK via TextEditState + move Left + Emoji surrogate pair
        assert!(w.state.todo_edit.commit_composition("买牛奶"));
        w.state.todo_input.clone_from(&w.state.todo_edit.text);
        let (h_left, d_left) =
            extra_widgets::handle_todo_keydown(&mut w, VK_LEFT as u32, false, false);
        assert!(h_left && d_left);
        let _ = extra_widgets::handle_todo_char(&mut w, 0xD83D);
        let (h_lo, d_lo) = extra_widgets::handle_todo_char(&mut w, 0xDE80);
        assert!(h_lo && d_lo);
        assert_eq!(w.state.todo_input, "买牛🚀奶");

        // Live IME composition renders inline with underline & caret
        w.state.todo_edit.set_composition("kaixin");
        let mut prims = Vec::new();
        let mut hits = Vec::new();
        extra_widgets::build_extra_widget_scene(
            WidgetKind::Todo,
            &w.cfg,
            &w.state,
            268.0,
            248.0,
            1.0,
            &mut prims,
            &mut hits,
        );
        assert!(prims.iter().any(|p| {
            matches!(
                p,
                OverlayPrimitive::Text(t) if t.text == "买牛🚀kaixin奶"
            ) || matches!(
                p,
                OverlayPrimitive::LegibleText(lt) if lt.text.text == "买牛🚀kaixin奶"
            )
        }));
        assert!(
            prims
                .iter()
                .filter(|p| matches!(p, OverlayPrimitive::Line(_)))
                .count()
                >= 2
        );
        let (ax, ay, lh) = extra_widgets::todo_ime_anchor(&w);
        assert!(ax >= 22 && ay >= 34 && lh >= 16);
    }

    #[test]
    fn spatial_fold_config_parsing_sync_sig_and_inverse_homography_hit_test() {
        let parsed = crate::config::parse_host_config_json(
            r#"{
                "SpatialFoldEnabled": true,
                "SpatialFoldMode": "trifold",
                "SpatialFoldMaxAngle": 25.0,
                "SpatialFoldHoverFlatten": false,
                "PrismaticRimIntensity": 1.5
            }"#,
        );
        let fc = parsed.spatial_fold_config();
        assert!(fc.enabled);
        assert_eq!(fc.mode, deskpilot_glass::SpatialFoldMode::Trifold);
        assert!((fc.max_angle_deg - 22.0).abs() < 1e-4);
        assert!(!fc.hover_flatten);
        assert!((fc.prismatic_rim_intensity - 1.0).abs() < 1e-4);

        let wcfg = crate::config::DesktopWidgetsConfig::default();
        let mut metrics = DesktopGridMetrics::default();
        metrics.dpi_scale_x = 1.0;
        metrics.dpi_scale_y = 1.0;
        metrics.work_w = 1920;
        metrics.work_h = 1040;
        let rect = (40, 80, 268, 248);

        let base_fc = SpatialFoldConfig::default();
        let s0 = compute_widget_sync_sig_with_fold(
            WidgetKind::Clock,
            &wcfg,
            &base_fc,
            &metrics,
            rect,
            true,
        );
        let mut fc_enabled = base_fc;
        fc_enabled.enabled = false;
        assert_ne!(
            s0,
            compute_widget_sync_sig_with_fold(
                WidgetKind::Clock,
                &wcfg,
                &fc_enabled,
                &metrics,
                rect,
                true
            )
        );
        let mut fc_mode = base_fc;
        fc_mode.mode = deskpilot_glass::SpatialFoldMode::Trifold;
        assert_ne!(
            s0,
            compute_widget_sync_sig_with_fold(
                WidgetKind::Clock,
                &wcfg,
                &fc_mode,
                &metrics,
                rect,
                true
            )
        );
        let mut fc_angle = base_fc;
        fc_angle.max_angle_deg = 14.0;
        assert_ne!(
            s0,
            compute_widget_sync_sig_with_fold(
                WidgetKind::Clock,
                &wcfg,
                &fc_angle,
                &metrics,
                rect,
                true
            )
        );
        let mut fc_flat = base_fc;
        fc_flat.hover_flatten = false;
        assert_ne!(
            s0,
            compute_widget_sync_sig_with_fold(
                WidgetKind::Clock,
                &wcfg,
                &fc_flat,
                &metrics,
                rect,
                true
            )
        );
        let mut fc_rim = base_fc;
        fc_rim.prismatic_rim_intensity = 0.25;
        assert_ne!(
            s0,
            compute_widget_sync_sig_with_fold(
                WidgetKind::Clock,
                &wcfg,
                &fc_rim,
                &metrics,
                rect,
                true
            )
        );

        // Inverse-homography roundtrip on a left-wing 3D-folded widget
        let mut w = make_headless_widget(WidgetKind::Clock);
        w.metrics = metrics;
        w.logical_x = 40;
        w.logical_y = 80;
        w.logical_w = 268;
        w.logical_h = 248;
        w.fold_cfg = base_fc;
        let (px, py) = compute_widget_fold_padding(40, 80, 268, 248, &metrics, &base_fc);
        assert!(px > 0 || py > 0, "left-wing folded widget must allocate padding");
        w.fold_pad_x = px;
        w.fold_pad_y = py;
        let pose = w.compute_current_pose(0.0);
        assert!(pose.yaw_deg > 1.0, "left-wing pose should have positive yaw");
        let mat = deskpilot_glass::build_dcomp_wing_fold_matrix(
            (w.logical_x - px) as f32,
            (w.logical_y - py) as f32,
            metrics.work_left as f32,
            metrics.work_top as f32,
            metrics.work_w as f32,
            metrics.work_h as f32,
            pose.yaw_deg,
        )
        .expect("wing fold matrix");
        w.active_fold_matrix = Some(mat);

        // Project a card-local button point -> client space -> unproject back to card space
        let (btn_x, btn_y) = (180.0f32, 92.0f32);
        let (cli_x, cli_y) =
            deskpilot_glass::project_point_2d(&mat, btn_x + px as f32, btn_y + py as f32);
        let (rx, ry) = w.map_client_to_card(cli_x, cli_y);
        assert!(
            (rx - btn_x).abs() < 0.05 && (ry - btn_y).abs() < 0.05,
            "roundtrip drift: expected ({btn_x}, {btn_y}), got ({rx}, {ry})"
        );
        assert!(w.is_point_inside_card(rx, ry));

        // Gutter point outside card must not report inside
        let (gx, gy) = deskpilot_glass::project_point_2d(&mat, 0.0, 0.0);
        let (urx, ury) = w.map_client_to_card(gx, gy);
        assert!(!w.is_point_inside_card(urx, ury));
    }

    #[test]
    fn widget_drag_from_center_to_wings_transitions_fold_matrix_and_yaw_sign() {
        let mut w = make_headless_widget(WidgetKind::Clock);
        let metrics = DesktopGridMetrics {
            screen_w: 1920,
            screen_h: 1080,
            work_left: 0,
            work_top: 0,
            work_w: 1920,
            work_h: 1032,
            dpi_scale_x: 1.0,
            dpi_scale_y: 1.0,
            ..Default::default()
        };
        w.metrics = metrics;
        w.logical_w = 268;
        w.logical_h = 200;
        w.fold_cfg = SpatialFoldConfig {
            enabled: true,
            mode: deskpilot_glass::SpatialFoldMode::Adaptive,
            max_angle_deg: 11.0,
            hover_flatten: true,
            prismatic_rim_intensity: 0.78,
        };

        // 1. Center (`nx = 0.0`): flat (`yaw_deg == 0`, `active_fold_matrix == None`)
        let center_x = (metrics.work_w - w.logical_w) / 2;
        let center_y = (metrics.work_h - w.logical_h) / 2;
        let pose_center = w.update_position_for_fold_test(center_x, center_y);
        assert!(
            pose_center.norm_x.abs() < 0.01 && pose_center.yaw_deg.abs() < 0.01,
            "center widget should be flat, got pose={pose_center:?}"
        );
        assert!(
            w.active_fold_matrix.is_none(),
            "center widget should have active_fold_matrix == None"
        );

        // 2. Drag to left wing (`nx ≈ -0.75`): folds with positive yaw_deg and active matrix
        let left_cx = metrics.work_left as f32 + metrics.work_w as f32 * 0.125;
        let left_x = (left_cx - w.logical_w as f32 * 0.5).round() as i32;
        let pose_left = w.update_position_for_fold_test(left_x, 120);
        assert!(
            (pose_left.norm_x - (-0.75)).abs() < 0.02,
            "expected nx ≈ -0.75, got {}",
            pose_left.norm_x
        );
        assert!(
            pose_left.yaw_deg > 1.0,
            "left-wing widget must have positive yaw_deg, got {}",
            pose_left.yaw_deg
        );
        assert!(
            w.active_fold_matrix.is_some(),
            "left-wing widget must activate 3D fold matrix"
        );
        assert!(
            w.fold_pad_x > 0 || w.fold_pad_y > 0,
            "left-wing widget must expand fold padding"
        );

        // 3. Drag to right wing (`nx ≈ +0.75`): flips to negative yaw_deg with active matrix
        let right_cx = metrics.work_left as f32 + metrics.work_w as f32 * 0.875;
        let right_x = (right_cx - w.logical_w as f32 * 0.5).round() as i32;
        let pose_right = w.update_position_for_fold_test(right_x, 120);
        assert!(
            (pose_right.norm_x - 0.75).abs() < 0.02,
            "expected nx ≈ +0.75, got {}",
            pose_right.norm_x
        );
        assert!(
            pose_right.yaw_deg < -1.0,
            "right-wing widget must have negative yaw_deg, got {}",
            pose_right.yaw_deg
        );
        assert!(
            w.active_fold_matrix.is_some(),
            "right-wing widget must activate 3D fold matrix"
        );
    }

    #[test]
    fn widget_kind_config_keys_are_unique_and_bounds_cover_defaults() {
        let cfg = crate::config::DesktopWidgetsConfig::default();
        let mut seen = std::collections::HashSet::new();
        for kind in WidgetKind::ALL {
            let key = kind.config_key();
            assert!(!key.is_empty());
            assert!(
                seen.insert(key),
                "duplicate config_key `{key}` for {kind:?}"
            );
            let (min_w, min_h) = kind.min_logical_size();
            let (max_w, max_h) = kind.max_logical_size();
            let (def_w, def_h) = kind.logical_size(&cfg);
            assert!(min_w < max_w && min_h < max_h, "invalid bounds for {kind:?}");
            assert!(
                def_w >= min_w && def_w <= max_w && def_h >= min_h && def_h <= max_h,
                "default size ({def_w}, {def_h}) outside bounds ({min_w}..={max_w}, {min_h}..={max_h}) for {kind:?}"
            );
        }
        assert_eq!(seen.len(), 12);
        assert_eq!(WidgetKind::QuickNote.config_key(), "note");
        assert_eq!(WidgetKind::AudioSpectrum.config_key(), "spectrum");
    }

    #[test]
    fn widget_logical_size_honors_custom_sizes_clamping_and_legacy_fallback() {
        let mut cfg = crate::config::DesktopWidgetsConfig::default();
        cfg.note_width = 340.0;
        cfg.note_height = 220.0;
        cfg.spectrum_width = 410.0;
        cfg.spectrum_height = 100.0;

        // Legacy fallback when custom_sizes has no entry
        assert_eq!(WidgetKind::QuickNote.logical_size(&cfg), (340.0, 220.0));
        assert_eq!(WidgetKind::AudioSpectrum.logical_size(&cfg), (410.0, 100.0));

        // Custom size overrides default and legacy fields
        cfg.custom_sizes.insert(
            "note".to_string(),
            crate::config::WidgetSizeConfig { width: 420, height: 310 },
        );
        assert_eq!(WidgetKind::QuickNote.logical_size(&cfg), (420.0, 310.0));

        // Clamping to min..=max
        cfg.custom_sizes.insert(
            "clock".to_string(),
            crate::config::WidgetSizeConfig { width: 50, height: 9999 },
        );
        let (min_w, _) = WidgetKind::Clock.min_logical_size();
        let (_, max_h) = WidgetKind::Clock.max_logical_size();
        assert_eq!(WidgetKind::Clock.logical_size(&cfg), (min_w, max_h));

        // Non-positive custom size falls back cleanly to Bento 4×2 (302×146)
        cfg.custom_sizes.insert(
            "media".to_string(),
            crate::config::WidgetSizeConfig { width: 0, height: 120 },
        );
        assert_eq!(WidgetKind::Media.logical_size(&cfg), (302.0, 146.0));
    }

    #[test]
    fn snap_widget_resize_size_snaps_to_bento_grid_spans_and_clamps_by_dpi() {
        // 1.0× DPI 1px continuous scaling (no Bento grid span snapping)
        let (w1, h1) = snap_widget_resize_size(WidgetKind::Clock, 233.4, 157.6, 1.0, 1.0);
        assert!((w1 - 233.0).abs() < 1e-4 && (h1 - 158.0).abs() < 1e-4);

        // Clamping below min_logical_size() and above max_logical_size() across all 12 kinds
        for kind in WidgetKind::ALL {
            let (min_w, min_h) = kind.min_logical_size();
            let (max_w, max_h) = kind.max_logical_size();
            let (lo_w, lo_h) = snap_widget_resize_size(kind, 40.0, 10.0, 1.0, 1.0);
            assert!((lo_w - min_w).abs() < 1e-4 && (lo_h - min_h).abs() < 1e-4);
            let (hi_w, hi_h) = snap_widget_resize_size(kind, 3000.0, 3000.0, 1.0, 1.0);
            assert!((hi_w - max_w).abs() < 1e-4 && (hi_h - max_h).abs() < 1e-4);
        }

        // Raised anti-clipping minimum sizes
        assert!(WidgetKind::Calendar.min_logical_size().1 >= 124.0);
        assert!(WidgetKind::Almanac.min_logical_size().1 >= 104.0);
        assert!(WidgetKind::Media.min_logical_size().1 >= 80.0);
        assert!(WidgetKind::Pomodoro.min_logical_size().1 >= 96.0);
        assert!(WidgetKind::Countdown.min_logical_size().1 >= 72.0);
        assert!(WidgetKind::Perf.min_logical_size().0 >= 140.0);

        // 1.5× DPI 1px logical continuous scaling & DPI-aware clamping
        let (w15, h15) = snap_widget_resize_size(
            WidgetKind::Media,
            233.0 * 1.5 + 0.2,
            157.0 * 1.5 - 0.2,
            1.5,
            1.5,
        );
        assert!((w15 - 233.0 * 1.5).abs() < 1e-3 && (h15 - 157.0 * 1.5).abs() < 1e-3);
        let (min_mw, min_mh) = WidgetKind::Media.min_logical_size();
        let (lo15_w, lo15_h) = snap_widget_resize_size(WidgetKind::Media, 50.0, 30.0, 1.5, 1.5);
        assert!((lo15_w - min_mw * 1.5).abs() < 1e-3 && (lo15_h - min_mh * 1.5).abs() < 1e-3);

        // Live spatial update (0° -> 10° -> 0°) recomputes fold_pad_x/y immediately
        let mut w = make_headless_widget(WidgetKind::Clock);
        w.metrics.work_left = 0;
        w.metrics.work_top = 0;
        w.metrics.work_w = 1920;
        w.metrics.work_h = 1040;
        w.logical_x = 40;
        w.logical_y = 80;
        w.logical_w = 268;
        w.logical_h = 160;
        w.fold_cfg.enabled = true;
        w.fold_cfg.max_angle_deg = 0.0;
        w.fold_pad_x = 0;
        w.fold_pad_y = 0;
        w.apply_live_spatial_update(&crate::ipc::LiveSpatialUpdate::MaxAngle(10.0));
        assert!(
            w.fold_pad_x > 0 || w.fold_pad_y > 0,
            "live MaxAngle 0 -> 10 must expand widget fold_pad_x/y"
        );
        w.apply_live_spatial_update(&crate::ipc::LiveSpatialUpdate::MaxAngle(0.0));
        assert_eq!((w.fold_pad_x, w.fold_pad_y), (0, 0));
    }

    #[test]
    fn widget_breakpoint_classification_and_all_12_widgets_render_responsively() {
        use base::WidgetBreakpoint;

        assert_eq!(WidgetBreakpoint::classify(160.0, 120.0, 1.0), WidgetBreakpoint::Compact);
        assert_eq!(WidgetBreakpoint::classify(240.0, 88.0, 1.0), WidgetBreakpoint::Compact);
        assert_eq!(WidgetBreakpoint::classify(256.0, 128.0, 1.0), WidgetBreakpoint::Standard);
        assert_eq!(WidgetBreakpoint::classify(360.0, 160.0, 1.0), WidgetBreakpoint::Expanded);
        assert_eq!(WidgetBreakpoint::classify(260.0, 240.0, 1.0), WidgetBreakpoint::Expanded);
        // DPI-aware classification: 384×192 @ 1.5× == 256×128 logical -> Standard
        assert_eq!(WidgetBreakpoint::classify(384.0, 192.0, 1.5), WidgetBreakpoint::Standard);

        // Smoke render all 12 widgets across Compact, Standard, and Expanded sizes
        let sizes = [(168.0f32, 84.0f32), (268.0, 168.0), (420.0, 320.0)];
        for kind in WidgetKind::ALL {
            let w = make_headless_widget(kind);
            for (rw, rh) in sizes {
                let mut prims = Vec::new();
                let mut hits = Vec::new();
                match kind {
                    WidgetKind::Clock
                    | WidgetKind::Pomodoro
                    | WidgetKind::Countdown
                    | WidgetKind::QuickNote
                    | WidgetKind::AudioSpectrum
                    | WidgetKind::Media => {
                        core_widgets::build_core_widget_scene(
                            kind,
                            &w.cfg,
                            &w.state,
                            rw,
                            rh,
                            1.0,
                            &mut prims,
                            &mut hits,
                        );
                    }
                    _ => {
                        extra_widgets::build_extra_widget_scene(
                            kind,
                            &w.cfg,
                            &w.state,
                            rw,
                            rh,
                            1.0,
                            &mut prims,
                            &mut hits,
                        );
                    }
                }
                assert!(
                    !prims.is_empty(),
                    "{kind:?} produced empty primitives at ({rw}, {rh})"
                );
            }
        }
    }

    #[test]
    fn compute_widget_spatial_pose_matches_sign_convention_and_wing_profile() {
        let (wl, wt, ww, wh) = (0.0f32, 0.0f32, 1920.0f32, 1040.0f32);
        let cfg = SpatialFoldConfig {
            enabled: true,
            mode: deskpilot_glass::SpatialFoldMode::Adaptive,
            max_angle_deg: 11.0,
            hover_flatten: true,
            prismatic_rim_intensity: 0.78,
        };
        let cx_for_nx = |nx: f32| wl + ww * 0.5 + nx * (ww * 0.5);

        // 1. Flat center plane inside |nx| <= 0.30
        for nx in [-0.30f32, -0.15, 0.0, 0.15, 0.30] {
            let p = base::compute_widget_spatial_pose(
                cfg,
                cx_for_nx(nx),
                wh * 0.5,
                wl,
                wt,
                ww,
                wh,
                0.0,
            );
            assert!(
                p.yaw_deg.abs() < 1e-5 && p.pitch_deg.abs() < 1e-5,
                "center plane nx={nx} must be flat, got {p:?}"
            );
        }

        // 2. Smooth monotonic transition in 0.30..0.38
        let p_mid1 = base::compute_widget_spatial_pose(
            cfg,
            cx_for_nx(-0.32),
            wh * 0.5,
            wl,
            wt,
            ww,
            wh,
            0.0,
        );
        let p_mid2 = base::compute_widget_spatial_pose(
            cfg,
            cx_for_nx(-0.34),
            wh * 0.5,
            wl,
            wt,
            ww,
            wh,
            0.0,
        );
        let p_mid3 = base::compute_widget_spatial_pose(
            cfg,
            cx_for_nx(-0.36),
            wh * 0.5,
            wl,
            wt,
            ww,
            wh,
            0.0,
        );
        assert!(p_mid1.yaw_deg > 0.0 && p_mid1.yaw_deg < p_mid2.yaw_deg);
        assert!(p_mid2.yaw_deg < p_mid3.yaw_deg && p_mid3.yaw_deg < cfg.max_angle_deg);
        // Smoothstep midpoint at nx = -0.34 is exact 0.5 * max_angle_deg
        assert!(
            (p_mid2.yaw_deg - cfg.max_angle_deg * 0.5).abs() < 1e-3,
            "expected midpoint 5.5 deg, got {}",
            p_mid2.yaw_deg
        );

        // 3. Coplanar full ±max_angle reached by |nx| >= 0.38 with exact sign match
        let glass_left = deskpilot_glass::compute_spatial_pose(
            cx_for_nx(-0.75),
            200.0,
            wl,
            wt,
            ww,
            wh,
            &cfg,
            0.0,
            1.0,
        );
        let glass_right = deskpilot_glass::compute_spatial_pose(
            cx_for_nx(0.75),
            200.0,
            wl,
            wt,
            ww,
            wh,
            &cfg,
            0.0,
            1.0,
        );
        for nx in [-0.54f32, -0.70, -0.85] {
            let p = base::compute_widget_spatial_pose(cfg, cx_for_nx(nx), 200.0, wl, wt, ww, wh, 0.0);
            assert!(
                (p.yaw_deg - cfg.max_angle_deg).abs() < 1e-4 && p.pitch_deg.abs() < 1e-5,
                "left wing nx={nx} must lock coplanar +max_angle, got {p:?}"
            );
            assert_eq!(p.yaw_deg.signum(), glass_left.yaw_deg.signum());
        }
        for nx in [0.54f32, 0.70, 0.85] {
            let p = base::compute_widget_spatial_pose(cfg, cx_for_nx(nx), 200.0, wl, wt, ww, wh, 0.0);
            assert!(
                (p.yaw_deg + cfg.max_angle_deg).abs() < 1e-4 && p.pitch_deg.abs() < 1e-5,
                "right wing nx={nx} must lock coplanar -max_angle, got {p:?}"
            );
            assert_eq!(p.yaw_deg.signum(), glass_right.yaw_deg.signum());
        }

        // 4. Unified coplanar hover relief scales by (1 - 0.32 * hover_t) to prevent hover shrink
        let p_hover_half = base::compute_widget_spatial_pose(
            cfg,
            cx_for_nx(-0.60),
            wh * 0.5,
            wl,
            wt,
            ww,
            wh,
            0.5,
        );
        assert!((p_hover_half.yaw_deg - cfg.max_angle_deg * 0.84).abs() < 1e-4);
        let p_hover_full = base::compute_widget_spatial_pose(
            cfg,
            cx_for_nx(-0.60),
            wh * 0.5,
            wl,
            wt,
            ww,
            wh,
            1.0,
        );
        assert!((p_hover_full.yaw_deg - cfg.max_angle_deg * 0.68).abs() < 1e-4);

        // 5. Disabled or degenerate work_w returns flat SpatialPose::default()
        let mut off_cfg = cfg;
        off_cfg.enabled = false;
        assert_eq!(
            base::compute_widget_spatial_pose(off_cfg, cx_for_nx(-0.8), 200.0, wl, wt, ww, wh, 0.0),
            deskpilot_glass::SpatialPose::default()
        );
        assert_eq!(
            base::compute_widget_spatial_pose(cfg, 100.0, 200.0, wl, wt, 0.0, wh, 0.0),
            deskpilot_glass::SpatialPose::default()
        );
    }

    #[test]
    fn eval_widget_prismatic_rim_is_luminous_across_wings_and_center() {
        let (wl, wt, ww, wh) = (0.0f32, 0.0f32, 1920.0f32, 1040.0f32);
        let cfg = SpatialFoldConfig {
            enabled: true,
            mode: deskpilot_glass::SpatialFoldMode::Adaptive,
            max_angle_deg: 10.0,
            hover_flatten: true,
            prismatic_rim_intensity: 0.78,
        };
        let cx_for_nx = |nx: f32| wl + ww * 0.5 + nx * (ww * 0.5);

        for nx in [-0.75f32, -0.35, 0.0, 0.75] {
            let pose = base::compute_widget_spatial_pose(
                cfg,
                cx_for_nx(nx),
                wh * 0.5,
                wl,
                wt,
                ww,
                wh,
                0.0,
            );
            for is_light in [false, true] {
                let rim = base::eval_widget_prismatic_rim(cfg, pose, is_light);
                assert!(
                    rim.intensity >= cfg.prismatic_rim_intensity * 0.68 - 1e-4,
                    "nx={nx} is_light={is_light} rim intensity too low: {}",
                    rim.intensity
                );
                assert!(rim.vector_rim_mode, "2x native D2D vector_rim_mode must be enabled");
            }
        }

        // Disabled prismatic rim yields zero intensity
        let mut zero_cfg = cfg;
        zero_cfg.prismatic_rim_intensity = 0.0;
        let pose = base::compute_widget_spatial_pose(zero_cfg, cx_for_nx(-0.7), 200.0, wl, wt, ww, wh, 0.0);
        let off_rim = base::eval_widget_prismatic_rim(zero_cfg, pose, false);
        assert!(off_rim.intensity <= 1e-5);
        assert!(!off_rim.vector_rim_mode);
    }

    #[test]
    fn default_widget_positions_spawn_in_wings_and_sync_sig_tracks_work_area() {
        let metrics = DesktopGridMetrics {
            screen_w: 1920,
            screen_h: 1080,
            work_left: 0,
            work_top: 0,
            work_w: 1920,
            work_h: 1040,
            dpi_scale_x: 1.0,
            dpi_scale_y: 1.0,
            ..Default::default()
        };
        let work_cx = metrics.work_left as f32 + metrics.work_w as f32 * 0.5;
        for slot in 0..12 {
            let (x, _y) = base::compute_default_widget_position(slot, 268, 160, &metrics);
            let card_cx = x as f32 + 134.0;
            let nx = (card_cx - work_cx) / (metrics.work_w as f32 * 0.5);
            assert!(
                nx.abs() >= 0.24,
                "slot {slot} spawned too close to center spine (nx={nx:.3}, x={x})"
            );
        }

        let wcfg = crate::config::DesktopWidgetsConfig::default();
        let fc = SpatialFoldConfig::default();
        let sig_a = compute_widget_sync_sig_with_fold(
            WidgetKind::Clock,
            &wcfg,
            &fc,
            &metrics,
            (40, 80, 268, 160),
            true,
        );
        let mut metrics_b = metrics;
        metrics_b.work_w = 2560;
        let sig_b = compute_widget_sync_sig_with_fold(
            WidgetKind::Clock,
            &wcfg,
            &fc,
            &metrics_b,
            (40, 80, 268, 160),
            true,
        );
        assert_ne!(sig_a, sig_b, "sync sig must invalidate when work area dimensions change");
    }

    #[test]
    fn widget_resize_handle_strictly_requires_edit_mode() {
        let _guard = base::EDIT_MODE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = crate::spatial_zones::is_edit_mode();
        if prev {
            let _ = crate::spatial_zones::toggle_edit_mode();
        }
        let w = make_headless_widget(WidgetKind::Clock);
        let corner_x = w.logical_w as f32 - 4.0;
        let corner_y = w.logical_h as f32 - 4.0;
        assert!(!w.is_point_on_resize_handle(corner_x, corner_y));

        let _ = crate::spatial_zones::toggle_edit_mode();
        assert!(crate::spatial_zones::is_edit_mode());
        assert!(w.is_point_on_resize_handle(corner_x, corner_y));
        assert!(!w.is_point_on_resize_handle(20.0, 20.0));

        if !prev {
            let _ = crate::spatial_zones::toggle_edit_mode();
        }
    }

    #[test]
    fn occluded_periodic_tick_skips_visual_widgets_but_preserves_pomodoro_countdown() {
        for kind in WidgetKind::ALL {
            assert!(!should_skip_widget_periodic_tick(kind, false));
            if kind == WidgetKind::Pomodoro {
                assert!(!should_skip_widget_periodic_tick(kind, true));
            } else {
                assert!(should_skip_widget_periodic_tick(kind, true));
            }
        }
        assert!(should_present_widget_after_tick(false, true));
        assert!(should_present_widget_after_tick(false, false));
        assert!(!should_present_widget_after_tick(true, true));
        assert!(should_present_widget_after_tick(true, false));
    }

    #[test]
    fn widget_fold_interactive_tracks_drag_resize_and_fold_anim() {
        let mut w = make_headless_widget(WidgetKind::Clock);
        assert!(!w.is_fold_interactive());
        w.dragging = true;
        assert!(w.is_fold_interactive());
        w.dragging = false;
        assert!(!w.is_fold_interactive());
        w.resizing = true;
        assert!(w.is_fold_interactive());
        w.resizing = false;
        w.fold_anim_active = true;
        assert!(w.is_fold_interactive());
        w.fold_anim_active = false;
        assert!(!w.is_fold_interactive());
    }
}
