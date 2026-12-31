//! Pure-Rust DirectComposition Zone Frame Host (1:1 high-fidelity replacement for `NativeZoneRenderer.cpp`).
//!
//! - Uses **100% hardware-composited translucent Liquid Glass** over DirectComposition (zero raw
//!   wallpaper-bitmap pixel stamping) so desktop icons and 60 FPS live wallpapers shine straight
//!   through with rock-solid, flicker-free color across all skins (`Liquid`, `Crystal`, `Aurora`,
//!   `Obsidian`, `Frosted`, `Hud`, `Hairline`, `Minimal`).
//! - Renders a completely transparent floating header bar above/below the zone body with colored accent dot,
//!   soft text drop shadow, DirectWrite title, fade divider line, and item count.

use std::sync::Once;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_COLOR_F, D2D1_GRADIENT_STOP, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT, D2D1_DRAW_TEXT_OPTIONS_NO_SNAP, D2D1_ELLIPSE,
    D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_ROUNDED_RECT,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1_UNIT_MODE_PIXELS, ID2D1DeviceContext,
    ID2D1LinearGradientBrush,
};
use windows::Win32::Graphics::DirectComposition::{
    DCOMPOSITION_BITMAP_INTERPOLATION_MODE_LINEAR, DCOMPOSITION_BORDER_MODE_SOFT,
    IDCompositionEffectGroup, IDCompositionMatrixTransform3D, IDCompositionSurface,
    IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_MEDIUM,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TRIMMING,
    DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dwm::{DWMWA_EXCLUDED_FROM_PEEK, DwmSetWindowAttribute};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, EnumWindows, FindWindowExW, FindWindowW,
    GWL_EXSTYLE, GetClassNameW, GetWindowLongPtrW, IsWindowVisible, RegisterClassExW, SetWindowPos,
    ShowWindow, HWND_BOTTOM, HWND_NOTOPMOST, HTTRANSPARENT, MA_NOACTIVATE, SC_MINIMIZE,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_SHOWNOACTIVATE, WINDOWPOS,
    WM_ERASEBKGND, WM_MOUSEACTIVATE, WM_NCHITTEST, WM_SYSCOMMAND, WM_WINDOWPOSCHANGING, WNDCLASSEXW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{BOOL, PCWSTR, w};
use windows_numerics::{Matrix4x4, Vector2};

use crate::dcomp::{
    begin_d2d_surface_draw, invalidate_shared_graphics, is_device_lost_hr, with_shared_gfx,
};
use crate::optics::GlassSkin;
use crate::spatial_fold::{PrismaticRimParams, eval_prismatic_rim};

#[repr(C, packed(4))]
#[derive(Debug, Clone, Copy, Default)]
pub struct ZoneRenderSpec {
    pub frame_left_px: i32,
    pub frame_top_px: i32,
    pub frame_width_px: i32,
    pub frame_height_px: i32,
    pub header_height_px: i32,
    pub header_at_bottom: i32,
    pub item_count: i32,
    pub skin_code: i32,
    pub accent_argb: u32,
    pub dpi_scale_x: f32,
    pub dpi_scale_y: f32,
    pub has_wallpaper_tex: i32,
}

static ZONE_CLASS_ONCE: Once = Once::new();

fn class_eq_ci(hwnd: HWND, name: &str) -> bool {
    let mut buf = [0u16; 64];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) } as usize;
    len > 0 && String::from_utf16_lossy(&buf[..len]).eq_ignore_ascii_case(name)
}

unsafe extern "system" fn find_defview_host_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if unsafe { FindWindowExW(Some(hwnd), None, w!("SHELLDLL_DefView"), PCWSTR::null()) }
        .is_ok_and(|h| !h.0.is_null())
    {
        unsafe { *(lparam.0 as *mut HWND) = hwnd };
        return BOOL(0);
    }
    BOOL(1)
}

fn find_desktop_host_hwnd() -> HWND {
    unsafe {
        if let Ok(prog) = FindWindowW(w!("Progman"), PCWSTR::null()) {
            if !prog.0.is_null()
                && FindWindowExW(Some(prog), None, w!("SHELLDLL_DefView"), PCWSTR::null())
                    .is_ok_and(|h| !h.0.is_null())
            {
                return prog;
            }
        }
        let mut found = HWND::default();
        let _ = EnumWindows(
            Some(find_defview_host_proc),
            LPARAM(&mut found as *mut HWND as isize),
        );
        found
    }
}

struct AnchorScan {
    self_hwnd: HWND,
    host: HWND,
    last_visible_non_topmost: HWND,
    last_non_topmost: HWND,
}

unsafe extern "system" fn enum_anchor_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let st = unsafe { &mut *(lparam.0 as *mut AnchorScan) };
    if hwnd == st.host {
        return BOOL(0);
    }
    if hwnd == st.self_hwnd
        || class_eq_ci(hwnd, "DeskPilot_PureRustZoneDComp")
        || class_eq_ci(hwnd, "DeskPilot_ZoneDragHandle")
    {
        return BOOL(1);
    }
    let ex = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
    if (ex & WS_EX_TOPMOST.0) == 0 {
        st.last_non_topmost = hwnd;
        if unsafe { IsWindowVisible(hwnd).as_bool() } {
            st.last_visible_non_topmost = hwnd;
        }
    }
    BOOL(1)
}

fn resolve_above_desktop_anchor(self_hwnd: HWND) -> HWND {
    let host = find_desktop_host_hwnd();
    if host.0.is_null() {
        return HWND_BOTTOM;
    }
    let mut scan = AnchorScan {
        self_hwnd,
        host,
        last_visible_non_topmost: HWND::default(),
        last_non_topmost: HWND::default(),
    };
    unsafe {
        let _ = EnumWindows(Some(enum_anchor_proc), LPARAM(&mut scan as *mut AnchorScan as isize));
    }
    if !scan.last_visible_non_topmost.0.is_null() {
        scan.last_visible_non_topmost
    } else if !scan.last_non_topmost.0.is_null() {
        scan.last_non_topmost
    } else {
        HWND_NOTOPMOST
    }
}

unsafe extern "system" fn zone_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_ERASEBKGND => LRESULT(1),
        WM_SYSCOMMAND if (wparam.0 & 0xFFF0) == SC_MINIMIZE as usize => LRESULT(0),
        WM_WINDOWPOSCHANGING if lparam.0 != 0 => {
            let pos = unsafe { &mut *(lparam.0 as *mut WINDOWPOS) };
            if (pos.flags.0 & SWP_NOMOVE.0) == 0 && (pos.x <= -30000 || pos.y <= -30000) {
                pos.flags |= SWP_NOMOVE | SWP_NOSIZE;
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn ensure_zone_class() {
    ZONE_CLASS_ONCE.call_once(|| unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: core::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(zone_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: w!("DeskPilot_PureRustZoneDComp"),
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
    });
}

#[inline]
fn argb_to_colorf(argb: u32, alpha_override: Option<f32>) -> D2D1_COLOR_F {
    let a = alpha_override.unwrap_or(((argb >> 24) & 0xFF) as f32 / 255.0);
    let r = ((argb >> 16) & 0xFF) as f32 / 255.0;
    let g = ((argb >> 8) & 0xFF) as f32 / 255.0;
    let b = (argb & 0xFF) as f32 / 255.0;
    D2D1_COLOR_F { r, g, b, a }
}

#[inline]
fn crystal_rim_endpoints(ox: f32, oy: f32, w: f32, h: f32) -> (Vector2, Vector2) {
    (Vector2 { X: ox, Y: oy }, Vector2 { X: ox + w, Y: oy + h })
}

fn create_crystal_rim_brush(
    d2d: &ID2D1DeviceContext,
    ox: f32,
    oy: f32,
    w: f32,
    h: f32,
    intensity: f32,
    is_aurora: bool,
) -> Option<ID2D1LinearGradientBrush> {
    let sa = |a: f32| (a / 255.0 * intensity).clamp(0.0, 1.0);
    let stops: Vec<D2D1_GRADIENT_STOP> = if is_aurora {
        vec![
            D2D1_GRADIENT_STOP { position: 0.00, color: D2D1_COLOR_F { r: 110.0 / 255.0, g: 231.0 / 255.0, b: 1.0, a: sa(235.0) } },
            D2D1_GRADIENT_STOP { position: 0.42, color: D2D1_COLOR_F { r: 167.0 / 255.0, g: 139.0 / 255.0, b: 250.0 / 255.0, a: sa(95.0) } },
            D2D1_GRADIENT_STOP { position: 0.58, color: D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: sa(55.0) } },
            D2D1_GRADIENT_STOP { position: 1.00, color: D2D1_COLOR_F { r: 56.0 / 255.0, g: 189.0 / 255.0, b: 248.0 / 255.0, a: sa(210.0) } },
        ]
    } else {
        vec![
            D2D1_GRADIENT_STOP { position: 0.00, color: D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: sa(235.0) } },
            D2D1_GRADIENT_STOP { position: 0.28, color: D2D1_COLOR_F { r: 230.0 / 255.0, g: 240.0 / 255.0, b: 1.0, a: sa(85.0) } },
            D2D1_GRADIENT_STOP { position: 0.52, color: D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: sa(38.0) } },
            D2D1_GRADIENT_STOP { position: 0.78, color: D2D1_COLOR_F { r: 220.0 / 255.0, g: 236.0 / 255.0, b: 1.0, a: sa(92.0) } },
            D2D1_GRADIENT_STOP { position: 1.00, color: D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: sa(205.0) } },
        ]
    };
    let (start_pt, end_pt) = crystal_rim_endpoints(ox, oy, w, h);
    unsafe {
        let gsc = windows::Win32::Graphics::Direct2D::ID2D1RenderTarget::CreateGradientStopCollection(
            d2d,
            &stops,
            windows::Win32::Graphics::Direct2D::D2D1_GAMMA_2_2,
            windows::Win32::Graphics::Direct2D::D2D1_EXTEND_MODE_CLAMP,
        )
        .ok()?;
        d2d.CreateLinearGradientBrush(
            &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: start_pt,
                endPoint: end_pt,
            },
            None,
            &gsc,
        )
        .ok()
    }
}

fn prismatic_rim_changed(a: &PrismaticRimParams, b: &PrismaticRimParams) -> bool {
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

fn mat4_approx_eq(a: &Option<Matrix4x4>, b: &Option<Matrix4x4>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => {
            (x.M11 - y.M11).abs() < 1e-5
                && (x.M12 - y.M12).abs() < 1e-5
                && (x.M13 - y.M13).abs() < 1e-5
                && (x.M14 - y.M14).abs() < 1e-5
                && (x.M21 - y.M21).abs() < 1e-5
                && (x.M22 - y.M22).abs() < 1e-5
                && (x.M23 - y.M23).abs() < 1e-5
                && (x.M24 - y.M24).abs() < 1e-5
                && (x.M31 - y.M31).abs() < 1e-5
                && (x.M32 - y.M32).abs() < 1e-5
                && (x.M33 - y.M33).abs() < 1e-5
                && (x.M34 - y.M34).abs() < 1e-5
                && (x.M41 - y.M41).abs() < 1e-5
                && (x.M42 - y.M42).abs() < 1e-5
                && (x.M43 - y.M43).abs() < 1e-5
                && (x.M44 - y.M44).abs() < 1e-5
        }
        _ => false,
    }
}

/// Draws a multi-segment optical prismatic bevel rim (sharp 1.5px outer edge + soft 3.5px inner halo)
/// around the zone body rounded rectangle by sampling `eval_prismatic_rim` along Top, Right, Bottom,
/// and Left segments so zone frames share the exact 5-zone directional dispersion of widgets.
#[allow(clippy::too_many_arguments)]
unsafe fn draw_prismatic_zone_rim(
    d2d: &ID2D1DeviceContext,
    ox: f32,
    oy: f32,
    fw: f32,
    fh: f32,
    r: f32,
    dpi_x: f32,
    bg_luma: f32,
    rim: &PrismaticRimParams,
) {
    if rim.intensity <= 0.01 || fw < 24.0 || fh < 24.0 {
        return;
    }
    let outer_stroke = 1.65 * dpi_x;
    let inner_stroke = 3.5 * dpi_x;
    let outer_rr = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: ox + outer_stroke * 0.5,
            top: oy + outer_stroke * 0.5,
            right: ox + fw - outer_stroke * 0.5,
            bottom: oy + fh - outer_stroke * 0.5,
        },
        radiusX: r,
        radiusY: r,
    };
    let inner_inset = 2.0 * dpi_x;
    let has_inner = fw > inner_inset * 4.0 && fh > inner_inset * 4.0;
    let inner_rr = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: ox + inner_inset,
            top: oy + inner_inset,
            right: ox + fw - inner_inset,
            bottom: oy + fh - inner_inset,
        },
        radiusX: (r - inner_inset).max(2.0),
        radiusY: (r - inner_inset).max(2.0),
    };

    let build_edge_stops = |samples: &[(f32, f32, f32, f32, f32); 6], alpha_scale: f32| -> [D2D1_GRADIENT_STOP; 6] {
        let mut out = [D2D1_GRADIENT_STOP::default(); 6];
        for (i, &(pos, nx, ny, ux, uy)) in samples.iter().enumerate() {
            let perim_t = (0.5 + 0.28 * ux + 0.22 * uy).clamp(0.0, 1.0);
            let s = eval_prismatic_rim(nx, ny, perim_t, bg_luma, rim);
            let a = (s.chroma_weight * alpha_scale).clamp(0.0, 0.96);
            out[i] = D2D1_GRADIENT_STOP {
                position: pos,
                color: D2D1_COLOR_F {
                    r: (s.tint_r / 255.0).clamp(0.0, 1.0),
                    g: (s.tint_g / 255.0).clamp(0.0, 1.0),
                    b: (s.tint_b / 255.0).clamp(0.0, 1.0),
                    a,
                },
            };
        }
        out
    };

    let d45 = core::f32::consts::FRAC_1_SQRT_2;
    let edge_band = r.max(10.0 * dpi_x).min(fw * 0.45).min(fh * 0.45);
    let edges: [(D2D_RECT_F, Vector2, Vector2, [(f32, f32, f32, f32, f32); 6]); 4] = [
        // Top edge (6 stops across left-top corner -> mid-top -> right-top corner)
        (
            D2D_RECT_F { left: ox, top: oy, right: ox + fw, bottom: oy + edge_band },
            Vector2 { X: ox, Y: oy },
            Vector2 { X: ox + fw, Y: oy },
            [
                (0.00, -d45, -d45, -1.0, -1.0),
                (0.20, -0.34, -0.940, -0.6, -1.0),
                (0.40, -0.09, -0.996, -0.2, -1.0),
                (0.60, 0.09, -0.996, 0.2, -1.0),
                (0.80, 0.34, -0.940, 0.6, -1.0),
                (1.00, d45, -d45, 1.0, -1.0),
            ],
        ),
        // Bottom edge (6 stops across left-bottom corner -> mid-bottom -> right-bottom corner)
        (
            D2D_RECT_F { left: ox, top: oy + fh - edge_band, right: ox + fw, bottom: oy + fh },
            Vector2 { X: ox, Y: oy + fh },
            Vector2 { X: ox + fw, Y: oy + fh },
            [
                (0.00, -d45, d45, -1.0, 1.0),
                (0.20, -0.34, 0.940, -0.6, 1.0),
                (0.40, -0.09, 0.996, -0.2, 1.0),
                (0.60, 0.09, 0.996, 0.2, 1.0),
                (0.80, 0.34, 0.940, 0.6, 1.0),
                (1.00, d45, d45, 1.0, 1.0),
            ],
        ),
        // Left edge (strictly between top & bottom bands -> zero overlap!)
        (
            D2D_RECT_F { left: ox, top: oy + edge_band, right: ox + edge_band, bottom: oy + fh - edge_band },
            Vector2 { X: ox, Y: oy },
            Vector2 { X: ox, Y: oy + fh },
            [
                (0.00, -d45, -d45, -1.0, -1.0),
                (0.20, -0.940, -0.34, -1.0, -0.6),
                (0.40, -0.996, -0.09, -1.0, -0.2),
                (0.60, -0.996, 0.09, -1.0, 0.2),
                (0.80, -0.940, 0.34, -1.0, 0.6),
                (1.00, -d45, d45, -1.0, 1.0),
            ],
        ),
        // Right edge (strictly between top & bottom bands -> zero overlap!)
        (
            D2D_RECT_F { left: ox + fw - edge_band, top: oy + edge_band, right: ox + fw, bottom: oy + fh - edge_band },
            Vector2 { X: ox + fw, Y: oy },
            Vector2 { X: ox + fw, Y: oy + fh },
            [
                (0.00, d45, -d45, 1.0, -1.0),
                (0.20, 0.940, -0.34, 1.0, -0.6),
                (0.40, 0.996, -0.09, 1.0, -0.2),
                (0.60, 0.996, 0.09, 1.0, 0.2),
                (0.80, 0.940, 0.34, 1.0, 0.6),
                (1.00, d45, d45, 1.0, 1.0),
            ],
        ),
    ];

    for (clip_rc, sp, ep, samples) in &edges {
        if clip_rc.right <= clip_rc.left || clip_rc.bottom <= clip_rc.top {
            continue;
        }
        let outer_stops = build_edge_stops(samples, 0.96);
        let max_a = outer_stops.iter().fold(0.0f32, |acc, s| acc.max(s.color.a));
        if max_a <= 0.005 {
            continue;
        }
        unsafe {
            d2d.PushAxisAlignedClip(clip_rc, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            if has_inner {
                let inner_stops = build_edge_stops(samples, 0.19);
                if let Ok(gsc) = windows::Win32::Graphics::Direct2D::ID2D1RenderTarget::CreateGradientStopCollection(
                    d2d,
                    &inner_stops,
                    windows::Win32::Graphics::Direct2D::D2D1_GAMMA_2_2,
                    windows::Win32::Graphics::Direct2D::D2D1_EXTEND_MODE_CLAMP,
                ) {
                    if let Ok(br) = d2d.CreateLinearGradientBrush(
                        &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: *sp, endPoint: *ep },
                        None,
                        &gsc,
                    ) {
                        d2d.DrawRoundedRectangle(&inner_rr, &br, inner_stroke, None);
                    }
                }
            }
            if let Ok(gsc) = windows::Win32::Graphics::Direct2D::ID2D1RenderTarget::CreateGradientStopCollection(
                d2d,
                &outer_stops,
                windows::Win32::Graphics::Direct2D::D2D1_GAMMA_2_2,
                windows::Win32::Graphics::Direct2D::D2D1_EXTEND_MODE_CLAMP,
            ) {
                if let Ok(br) = d2d.CreateLinearGradientBrush(
                    &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: *sp, endPoint: *ep },
                    None,
                    &gsc,
                ) {
                    d2d.DrawRoundedRectangle(&outer_rr, &br, outer_stroke, None);
                }
            }
            d2d.PopAxisAlignedClip();
        }
    }
}

/// Pure dirty-check for zone glass body surface: ignores screen position and `has_wallpaper_tex`
/// so dragging/moving or live-wallpaper ticks NEVER trigger redundant Clear/Commit flickers.
#[inline]
fn zone_body_spec_changed(prev: &ZoneRenderSpec, next: &ZoneRenderSpec) -> bool {
    prev.frame_width_px != next.frame_width_px
        || prev.frame_height_px != next.frame_height_px
        || prev.header_height_px != next.header_height_px
        || prev.header_at_bottom != next.header_at_bottom
        || prev.skin_code != next.skin_code
        || (GlassSkin::from_code(next.skin_code) == GlassSkin::Hud && prev.accent_argb != next.accent_argb)
        || (prev.dpi_scale_x - next.dpi_scale_x).abs() > 0.005
        || (prev.dpi_scale_y - next.dpi_scale_y).abs() > 0.005
}

/// Pure dirty-check for zone floating header surface.
#[inline]
fn zone_header_spec_changed(
    prev: &ZoneRenderSpec,
    prev_title: &str,
    next: &ZoneRenderSpec,
    next_title: &str,
) -> bool {
    prev.frame_width_px != next.frame_width_px
        || prev.header_height_px != next.header_height_px
        || prev.header_at_bottom != next.header_at_bottom
        || prev.item_count != next.item_count
        || prev.accent_argb != next.accent_argb
        || (prev.dpi_scale_x - next.dpi_scale_x).abs() > 0.005
        || (prev.dpi_scale_y - next.dpi_scale_y).abs() > 0.005
        || prev_title != next_title
}

pub struct ZoneDCompHost {
    hwnd: HWND,
    generation: u64,
    target: Option<IDCompositionTarget>,
    root_visual: Option<IDCompositionVisual>,
    body_visual: Option<IDCompositionVisual>,
    header_visual: Option<IDCompositionVisual>,
    body_surface: Option<IDCompositionSurface>,
    header_surface: Option<IDCompositionSurface>,
    effect_group: Option<IDCompositionEffectGroup>,
    fold_transform3d: Option<IDCompositionMatrixTransform3D>,
    fold_matrix: Option<Matrix4x4>,
    fold_pad_x: i32,
    fold_pad_y: i32,
    prismatic_rim: PrismaticRimParams,
    body_w: i32,
    body_h: i32,
    hdr_w: i32,
    hdr_h: i32,
    last_spec: ZoneRenderSpec,
    last_title: String,
    has_last_spec: bool,
}

unsafe impl Send for ZoneDCompHost {}

impl ZoneDCompHost {
    pub fn create() -> Option<Self> {
        ensure_zone_class();
        let hinst = unsafe { GetModuleHandleW(None).unwrap_or_default() };
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP
                    | WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE,
                w!("DeskPilot_PureRustZoneDComp"),
                w!("DeskPilotZone"),
                WS_POPUP,
                0,
                0,
                80,
                80,
                None,
                None,
                Some(hinst.into()),
                None,
            )
            .ok()?
        };
        if hwnd.0.is_null() {
            return None;
        }
        unsafe {
            let exclude: i32 = 1;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_EXCLUDED_FROM_PEEK,
                &exclude as *const i32 as *const _,
                core::mem::size_of::<i32>() as u32,
            );
        }
        let mut host = Self {
            hwnd,
            generation: 0,
            target: None,
            root_visual: None,
            body_visual: None,
            header_visual: None,
            body_surface: None,
            header_surface: None,
            effect_group: None,
            fold_transform3d: None,
            fold_matrix: None,
            fold_pad_x: 0,
            fold_pad_y: 0,
            prismatic_rim: PrismaticRimParams::disabled(),
            body_w: 0,
            body_h: 0,
            hdr_w: 0,
            hdr_h: 0,
            last_spec: ZoneRenderSpec::default(),
            last_title: String::new(),
            has_last_spec: false,
        };
        if host.ensure_visual_tree() {
            Some(host)
        } else {
            None
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn has_glass_body(&self) -> bool {
        self.body_surface.is_some()
    }

    pub fn fold_padding(&self) -> (i32, i32) {
        (self.fold_pad_x, self.fold_pad_y)
    }

    /// Updates 3D perspective fold padding, root visual 4×4 transform, and optical prismatic rim
    /// parameters cleanly without altering logical coordinates passed to `update` / `update_position`.
    pub fn set_spatial_visuals(
        &mut self,
        fold_matrix: Option<Matrix4x4>,
        pad_x: i32,
        pad_y: i32,
        rim: PrismaticRimParams,
    ) -> bool {
        let pad_x = pad_x.clamp(0, 48);
        let pad_y = pad_y.clamp(0, 48);
        let pad_changed = self.fold_pad_x != pad_x || self.fold_pad_y != pad_y;
        let mat_changed = !mat4_approx_eq(&self.fold_matrix, &fold_matrix);
        let rim_changed = prismatic_rim_changed(&self.prismatic_rim, &rim);

        self.fold_pad_x = pad_x;
        self.fold_pad_y = pad_y;
        self.fold_matrix = fold_matrix;
        self.prismatic_rim = rim;

        if !self.ensure_visual_tree() {
            return false;
        }
        if !pad_changed && !mat_changed && !rim_changed {
            return true;
        }

        if pad_changed && self.has_last_spec {
            let s = self.last_spec;
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    None,
                    s.frame_left_px - self.fold_pad_x,
                    s.frame_top_px - self.fold_pad_y,
                    s.frame_width_px + self.fold_pad_x * 2,
                    s.frame_height_px + self.fold_pad_y * 2,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                );
            }
        }

        let dcomp_ok = with_shared_gfx(|dev| {
            if pad_changed && self.has_last_spec {
                let s = self.last_spec;
                let hdr_h = s.header_height_px.clamp(16, s.frame_height_px);
                let body_h = (s.frame_height_px - hdr_h).max(24);
                let body_y = if s.header_at_bottom != 0 { 0 } else { hdr_h };
                let hdr_y = if s.header_at_bottom != 0 { body_h } else { 0 };
                if let Some(bv) = self.body_visual.as_ref() {
                    unsafe {
                        let _ = bv.SetOffsetX2(self.fold_pad_x as f32);
                        let _ = bv.SetOffsetY2((self.fold_pad_y + body_y) as f32);
                    }
                }
                if let Some(hv) = self.header_visual.as_ref() {
                    unsafe {
                        let _ = hv.SetOffsetX2(self.fold_pad_x as f32);
                        let _ = hv.SetOffsetY2((self.fold_pad_y + hdr_y) as f32);
                    }
                }
            }

            if let Some(rv) = self.root_visual.as_ref() {
                match self.fold_matrix.as_ref() {
                    Some(mat) => {
                        if self.effect_group.is_none() {
                            self.effect_group = unsafe { dev.dcomp_device.CreateEffectGroup().ok() };
                        }
                        if self.fold_transform3d.is_none() {
                            self.fold_transform3d =
                                unsafe { dev.dcomp_device.CreateMatrixTransform3D().ok() };
                        }
                        if let (Some(eg), Some(t3d)) =
                            (self.effect_group.as_ref(), self.fold_transform3d.as_ref())
                        {
                            unsafe {
                                let _ = t3d.SetMatrix(mat as *const Matrix4x4);
                                let _ = eg.SetTransform3D(t3d);
                                let _ = rv.SetEffect(eg);
                            }
                        }
                    }
                    None => unsafe {
                        if let Some(eg) = self.effect_group.as_ref() {
                            let _ = eg.SetTransform3D(None);
                        }
                        let _ = rv.SetEffect(None);
                    },
                }
            }

            if !rim_changed || !self.has_last_spec {
                if let Err(e) = unsafe { dev.dcomp_device.Commit() } {
                    if is_device_lost_hr(e.code()) {
                        invalidate_shared_graphics();
                        return false;
                    }
                }
            }
            true
        })
        .unwrap_or(false);

        if !dcomp_ok {
            return false;
        }

        if rim_changed && self.has_last_spec {
            let spec = self.last_spec;
            let title = self.last_title.clone();
            return self.render_surfaces_internal(&spec, &title, true, false);
        }
        true
    }

    fn ensure_visual_tree(&mut self) -> bool {
        with_shared_gfx(|dev| {
            if self.generation == dev.generation && self.target.is_some() {
                return true;
            }
            self.body_surface = None;
            self.header_surface = None;
            self.fold_transform3d = None;
            self.effect_group = None;
            self.body_visual = None;
            self.header_visual = None;
            self.root_visual = None;
            self.target = None;
            self.body_w = 0;
            self.body_h = 0;
            self.hdr_w = 0;
            self.hdr_h = 0;

            let Ok(target) = (unsafe { dev.dcomp_device.CreateTargetForHwnd(self.hwnd, false) })
            else {
                return false;
            };
            let Ok(root) = (unsafe { dev.dcomp_device.CreateVisual() }) else {
                return false;
            };
            let Ok(body) = (unsafe { dev.dcomp_device.CreateVisual() }) else {
                return false;
            };
            let Ok(hdr) = (unsafe { dev.dcomp_device.CreateVisual() }) else {
                return false;
            };
            unsafe {
                for v in [&root, &body, &hdr] {
                    let _ = v.SetBitmapInterpolationMode(DCOMPOSITION_BITMAP_INTERPOLATION_MODE_LINEAR);
                    let _ = v.SetBorderMode(DCOMPOSITION_BORDER_MODE_SOFT);
                }
                let _ = root.AddVisual(&body, false, None);
                let _ = root.AddVisual(&hdr, true, Some(&body));
                if target.SetRoot(&root).is_err() {
                    return false;
                }
            }
            self.generation = dev.generation;
            self.target = Some(target);
            self.root_visual = Some(root);
            self.body_visual = Some(body);
            self.header_visual = Some(hdr);
            true
        })
        .unwrap_or(false)
    }

    pub fn update(&mut self, spec: &ZoneRenderSpec, title: &str) -> bool {
        if spec.frame_width_px <= 0 || spec.frame_height_px <= 0 {
            return false;
        }
        let had_tree = self.target.is_some();
        let prev_gen = self.generation;
        if !self.ensure_visual_tree() {
            return false;
        }
        let tree_rebuilt = !had_tree || self.generation != prev_gen;
        let w = spec.frame_width_px.max(40);
        let hdr_h = spec.header_height_px.clamp(16, spec.frame_height_px);
        let body_h = (spec.frame_height_px - hdr_h).max(24);
        let skin = GlassSkin::from_code(spec.skin_code);

        let rect_changed = !self.has_last_spec
            || self.last_spec.frame_left_px != spec.frame_left_px
            || self.last_spec.frame_top_px != spec.frame_top_px
            || self.last_spec.frame_width_px != spec.frame_width_px
            || self.last_spec.frame_height_px != spec.frame_height_px;
        let body_missing =
            skin != GlassSkin::Minimal && (self.body_surface.is_none() || self.body_w != w || self.body_h != body_h);
        let header_missing = self.header_surface.is_none() || self.hdr_w != w || self.hdr_h != hdr_h;
        let redraw_body = tree_rebuilt
            || !self.has_last_spec
            || body_missing
            || zone_body_spec_changed(&self.last_spec, spec);
        let redraw_header = tree_rebuilt
            || !self.has_last_spec
            || header_missing
            || zone_header_spec_changed(&self.last_spec, &self.last_title, spec, title);

        self.last_spec = *spec;
        self.last_title.clear();
        self.last_title.push_str(title);
        self.has_last_spec = true;

        if rect_changed {
            let anchor = resolve_above_desktop_anchor(self.hwnd);
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(anchor),
                    spec.frame_left_px - self.fold_pad_x,
                    spec.frame_top_px - self.fold_pad_y,
                    spec.frame_width_px + self.fold_pad_x * 2,
                    spec.frame_height_px + self.fold_pad_y * 2,
                    SWP_NOACTIVATE,
                );
            }
        }

        if !redraw_body && !redraw_header {
            return true;
        }
        self.render_surfaces_internal(spec, title, redraw_body, redraw_header)
    }

    /// Ensures the zone's DirectComposition glass surfaces are populated (e.g. after D3D device loss)
    /// without issuing redundant `BeginDraw`/`Clear`/`Commit` repaints on healthy surfaces.
    pub fn repaint_glass_only(&mut self) -> bool {
        if !self.has_last_spec || self.hwnd.0.is_null() {
            return false;
        }
        if !self.ensure_visual_tree() {
            return false;
        }
        let spec = self.last_spec;
        let title = self.last_title.clone();
        let w = spec.frame_width_px.max(40);
        let hdr_h = spec.header_height_px.clamp(16, spec.frame_height_px);
        let body_h = (spec.frame_height_px - hdr_h).max(24);
        let skin = GlassSkin::from_code(spec.skin_code);
        let need_body =
            skin != GlassSkin::Minimal && (self.body_surface.is_none() || self.body_w != w || self.body_h != body_h);
        let need_header = self.header_surface.is_none() || self.hdr_w != w || self.hdr_h != hdr_h;
        if !need_body && !need_header {
            return true;
        }
        self.render_surfaces_internal(&spec, &title, need_body, need_header)
    }

    fn render_surfaces_internal(
        &mut self,
        spec: &ZoneRenderSpec,
        title: &str,
        redraw_body: bool,
        redraw_header: bool,
    ) -> bool {
        let w = spec.frame_width_px.max(40);
        let hdr_h = spec.header_height_px.clamp(16, spec.frame_height_px);
        let body_h = (spec.frame_height_px - hdr_h).max(24);
        let body_y = if spec.header_at_bottom != 0 { 0 } else { hdr_h };
        let hdr_y = if spec.header_at_bottom != 0 { body_h } else { 0 };
        let dpi_x = if spec.dpi_scale_x > 0.25 { spec.dpi_scale_x } else { 1.0 };
        let dpi_y = if spec.dpi_scale_y > 0.25 { spec.dpi_scale_y } else { 1.0 };
        let skin = GlassSkin::from_code(spec.skin_code);
        let is_liquid_skin = matches!(skin, GlassSkin::Liquid | GlassSkin::Aurora | GlassSkin::Crystal);

        let title_wide: Vec<u16> = title.encode_utf16().collect();
        let count_wide: Vec<u16> = format!("{}", spec.item_count).encode_utf16().collect();
        let accent = argb_to_colorf(spec.accent_argb, Some(235.0 / 255.0));

        with_shared_gfx(|dev| {
            // Position visuals cleanly so header sits OUTSIDE the glass body (exact 1:1 match to legacy!)
            // Offset by `(fold_pad_x, fold_pad_y)` when 3D spatial fold padding is active.
            if let Some(bv) = self.body_visual.as_ref() {
                unsafe {
                    let _ = bv.SetOffsetX2(self.fold_pad_x as f32);
                    let _ = bv.SetOffsetY2((self.fold_pad_y + body_y) as f32);
                }
            }
            if let Some(hv) = self.header_visual.as_ref() {
                unsafe {
                    let _ = hv.SetOffsetX2(self.fold_pad_x as f32);
                    let _ = hv.SetOffsetY2((self.fold_pad_y + hdr_y) as f32);
                }
            }
            // Re-attach 3D fold transform after visual tree rebuild (e.g. device-lost recovery)
            if let (Some(mat), Some(rv)) = (self.fold_matrix.as_ref(), self.root_visual.as_ref()) {
                if self.effect_group.is_none() {
                    self.effect_group = unsafe { dev.dcomp_device.CreateEffectGroup().ok() };
                }
                if self.fold_transform3d.is_none() {
                    self.fold_transform3d = unsafe { dev.dcomp_device.CreateMatrixTransform3D().ok() };
                }
                if let (Some(eg), Some(t3d)) = (self.effect_group.as_ref(), self.fold_transform3d.as_ref()) {
                    unsafe {
                        let _ = t3d.SetMatrix(mat as *const Matrix4x4);
                        let _ = eg.SetTransform3D(t3d);
                        let _ = rv.SetEffect(eg);
                    }
                }
            }

            // 1. Body surface (100% deterministic hardware DComp translucent Liquid Glass — zero raw wallpaper pixel stamping!)
            if skin == GlassSkin::Minimal {
                if let Some(bv) = self.body_visual.as_ref() {
                    let _ = unsafe { bv.SetContent(None) };
                }
                self.body_surface = None;
                self.body_w = 0;
                self.body_h = 0;
            } else if redraw_body {
                if self.body_surface.is_none() || self.body_w != w || self.body_h != body_h {
                    if let Ok(surf) = unsafe {
                        dev.dcomp_device.CreateSurface(
                            w as u32,
                            body_h as u32,
                            DXGI_FORMAT_B8G8R8A8_UNORM,
                            DXGI_ALPHA_MODE_PREMULTIPLIED,
                        )
                    } {
                        if let Some(bv) = self.body_visual.as_ref() {
                            let _ = unsafe { bv.SetContent(&surf) };
                        }
                        self.body_surface = Some(surf);
                        self.body_w = w;
                        self.body_h = body_h;
                    }
                }
                if let Some(bsurf) = self.body_surface.as_ref() {
                    if let Some((target_bmp, off)) = begin_d2d_surface_draw(bsurf, &dev.d2d_context) {
                        unsafe {
                            dev.d2d_context.SetTarget(&target_bmp);
                            dev.d2d_context.SetUnitMode(D2D1_UNIT_MODE_PIXELS);
                            dev.d2d_context.BeginDraw();
                            dev.d2d_context.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));

                            let fw = w as f32;
                            let fh = body_h as f32;
                            let ox = off.x as f32;
                            let oy = off.y as f32;

                            if is_liquid_skin {
                                // Rock-solid hardware DComp translucent Liquid Glass (zero live-wallpaper copy flicker)
                                let r = (18.0 * dpi_x).min(fw.min(fh) * 0.45);
                                let thick = 1.25 * dpi_x;
                                let rr = D2D1_ROUNDED_RECT {
                                    rect: D2D_RECT_F {
                                        left: ox + thick * 0.5,
                                        top: oy + thick * 0.5,
                                        right: ox + fw - thick * 0.5,
                                        bottom: oy + fh - thick * 0.5,
                                    },
                                    radiusX: r,
                                    radiusY: r,
                                };
                                let fill_a = match skin {
                                    GlassSkin::Crystal => 18.0 / 255.0,
                                    GlassSkin::Aurora => 22.0 / 255.0,
                                    _ => 24.0 / 255.0,
                                };
                                if skin == GlassSkin::Aurora {
                                    let aurora_stops = [
                                        D2D1_GRADIENT_STOP { position: 0.0, color: D2D1_COLOR_F { r: 104.0 / 255.0, g: 212.0 / 255.0, b: 248.0 / 255.0, a: fill_a } },
                                        D2D1_GRADIENT_STOP { position: 1.0, color: D2D1_COLOR_F { r: 182.0 / 255.0, g: 144.0 / 255.0, b: 248.0 / 255.0, a: fill_a } },
                                    ];
                                    if let Ok(coll) = windows::Win32::Graphics::Direct2D::ID2D1RenderTarget::CreateGradientStopCollection(
                                        &dev.d2d_context,
                                        &aurora_stops,
                                        windows::Win32::Graphics::Direct2D::D2D1_GAMMA_2_2,
                                        windows::Win32::Graphics::Direct2D::D2D1_EXTEND_MODE_CLAMP,
                                    ) {
                                        let (sp, ep) = crystal_rim_endpoints(ox, oy, fw, fh);
                                        if let Ok(bg) = dev.d2d_context.CreateLinearGradientBrush(
                                            &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: sp, endPoint: ep },
                                            None,
                                            &coll,
                                        ) {
                                            dev.d2d_context.FillRoundedRectangle(&rr, &bg);
                                        }
                                    }
                                } else {
                                    let tint = D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: fill_a };
                                    if let Ok(bg) = dev.d2d_context.CreateSolidColorBrush(&tint, None) {
                                        dev.d2d_context.FillRoundedRectangle(&rr, &bg);
                                    }
                                }
                                // Soft top skylight gradient sheen for 3D optical glass curvature (atlas-offset safe!)
                                let sheen_stops = [
                                    D2D1_GRADIENT_STOP { position: 0.0, color: D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 22.0 / 255.0 } },
                                    D2D1_GRADIENT_STOP { position: 0.32, color: D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.0 } },
                                ];
                                if let Ok(coll) = windows::Win32::Graphics::Direct2D::ID2D1RenderTarget::CreateGradientStopCollection(
                                    &dev.d2d_context,
                                    &sheen_stops,
                                    windows::Win32::Graphics::Direct2D::D2D1_GAMMA_2_2,
                                    windows::Win32::Graphics::Direct2D::D2D1_EXTEND_MODE_CLAMP,
                                ) {
                                    if let Ok(sheen) = dev.d2d_context.CreateLinearGradientBrush(
                                        &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                                            startPoint: Vector2 { X: ox, Y: oy },
                                            endPoint: Vector2 { X: ox, Y: oy + fh },
                                        },
                                        None,
                                        &coll,
                                    ) {
                                        dev.d2d_context.FillRoundedRectangle(&rr, &sheen);
                                    }
                                }
                                let intensity = if skin == GlassSkin::Crystal { 1.05 } else { 0.96 };
                                if let Some(rim) = create_crystal_rim_brush(
                                    &dev.d2d_context,
                                    ox,
                                    oy,
                                    fw,
                                    fh,
                                    intensity,
                                    skin == GlassSkin::Aurora,
                                ) {
                                    dev.d2d_context.DrawRoundedRectangle(&rr, &rim, thick, None);
                                }
                                // Subtle inner bevel highlight ring for crisp Liquid Glass depth
                                let inset = 2.0 * dpi_x;
                                if fw > inset * 4.0 && fh > inset * 4.0 {
                                    let inner_rr = D2D1_ROUNDED_RECT {
                                        rect: D2D_RECT_F {
                                            left: ox + inset,
                                            top: oy + inset,
                                            right: ox + fw - inset,
                                            bottom: oy + fh - inset,
                                        },
                                        radiusX: (r - inset).max(2.0),
                                        radiusY: (r - inset).max(2.0),
                                    };
                                    let inner_c = D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 34.0 / 255.0 };
                                    if let Ok(inner_br) = dev.d2d_context.CreateSolidColorBrush(&inner_c, None) {
                                        dev.d2d_context.DrawRoundedRectangle(&inner_rr, &inner_br, 0.85 * dpi_x, None);
                                    }
                                }
                                if self.prismatic_rim.intensity > 0.01 {
                                    draw_prismatic_zone_rim(
                                        &dev.d2d_context,
                                        ox,
                                        oy,
                                        fw,
                                        fh,
                                        r,
                                        dpi_x,
                                        0.55,
                                        &self.prismatic_rim,
                                    );
                                }
                            } else if skin == GlassSkin::Obsidian {
                                let r = (16.0 * dpi_x).min(fw.min(fh) * 0.45);
                                let thick = 1.1 * dpi_x;
                                let rr = D2D1_ROUNDED_RECT {
                                    rect: D2D_RECT_F {
                                        left: ox + thick * 0.5,
                                        top: oy + thick * 0.5,
                                        right: ox + fw - thick * 0.5,
                                        bottom: oy + fh - thick * 0.5,
                                    },
                                    radiusX: r,
                                    radiusY: r,
                                };
                                let tint = D2D1_COLOR_F {
                                    r: 12.0 / 255.0,
                                    g: 16.0 / 255.0,
                                    b: 26.0 / 255.0,
                                    a: 46.0 / 255.0,
                                };
                                if let Ok(bg) = dev.d2d_context.CreateSolidColorBrush(&tint, None) {
                                    dev.d2d_context.FillRoundedRectangle(&rr, &bg);
                                }
                                if let Some(rim) = create_crystal_rim_brush(&dev.d2d_context, ox, oy, fw, fh, 0.65, false) {
                                    dev.d2d_context.DrawRoundedRectangle(&rr, &rim, thick, None);
                                }
                                if self.prismatic_rim.intensity > 0.01 {
                                    draw_prismatic_zone_rim(
                                        &dev.d2d_context,
                                        ox,
                                        oy,
                                        fw,
                                        fh,
                                        r,
                                        dpi_x,
                                        0.26,
                                        &self.prismatic_rim,
                                    );
                                }
                            } else {
                                // Hairline / Frosted / HUD
                                let r = 14.0 * dpi_x;
                                let thick = 1.0 * dpi_x;
                                let rr = D2D1_ROUNDED_RECT {
                                    rect: D2D_RECT_F {
                                        left: ox + thick * 0.5,
                                        top: oy + thick * 0.5,
                                        right: ox + fw - thick * 0.5,
                                        bottom: oy + fh - thick * 0.5,
                                    },
                                    radiusX: r,
                                    radiusY: r,
                                };
                                if skin == GlassSkin::Frosted {
                                    let bg_c = D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 16.0 / 255.0 };
                                    if let Ok(bg) = dev.d2d_context.CreateSolidColorBrush(&bg_c, None) {
                                        dev.d2d_context.FillRoundedRectangle(&rr, &bg);
                                    }
                                }
                                let rim_a = if skin == GlassSkin::Hud { 56.0 / 255.0 } else { 90.0 / 255.0 };
                                let rim_c = D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: rim_a };
                                if let Ok(rim) = dev.d2d_context.CreateSolidColorBrush(&rim_c, None) {
                                    dev.d2d_context.DrawRoundedRectangle(&rr, &rim, thick, None);
                                }
                                if self.prismatic_rim.intensity > 0.01 {
                                    draw_prismatic_zone_rim(
                                        &dev.d2d_context,
                                        ox,
                                        oy,
                                        fw,
                                        fh,
                                        r,
                                        dpi_x,
                                        0.48,
                                        &self.prismatic_rim,
                                    );
                                }
                                if skin == GlassSkin::Hud {
                                    // Crisp 4-corner HUD tactical L-brackets in zone accent color
                                    let arm = (12.0 * dpi_x).min(fw * 0.22).min(fh * 0.22);
                                    let pad = 1.5 * dpi_x;
                                    let stroke = 2.0 * dpi_x;
                                    let hud_c = D2D1_COLOR_F { r: accent.r, g: accent.g, b: accent.b, a: 0.92 };
                                    if let Ok(hbr) = dev.d2d_context.CreateSolidColorBrush(&hud_c, None) {
                                        let l = ox + pad;
                                        let t = oy + pad;
                                        let rgt = ox + fw - pad;
                                        let bot = oy + fh - pad;
                                        dev.d2d_context.DrawLine(Vector2 { X: l, Y: t }, Vector2 { X: l + arm, Y: t }, &hbr, stroke, None);
                                        dev.d2d_context.DrawLine(Vector2 { X: l, Y: t }, Vector2 { X: l, Y: t + arm }, &hbr, stroke, None);
                                        dev.d2d_context.DrawLine(Vector2 { X: rgt, Y: t }, Vector2 { X: rgt - arm, Y: t }, &hbr, stroke, None);
                                        dev.d2d_context.DrawLine(Vector2 { X: rgt, Y: t }, Vector2 { X: rgt, Y: t + arm }, &hbr, stroke, None);
                                        dev.d2d_context.DrawLine(Vector2 { X: l, Y: bot }, Vector2 { X: l + arm, Y: bot }, &hbr, stroke, None);
                                        dev.d2d_context.DrawLine(Vector2 { X: l, Y: bot }, Vector2 { X: l, Y: bot - arm }, &hbr, stroke, None);
                                        dev.d2d_context.DrawLine(Vector2 { X: rgt, Y: bot }, Vector2 { X: rgt - arm, Y: bot }, &hbr, stroke, None);
                                        dev.d2d_context.DrawLine(Vector2 { X: rgt, Y: bot }, Vector2 { X: rgt, Y: bot - arm }, &hbr, stroke, None);
                                    }
                                }
                            }

                            let end_hr = dev.d2d_context.EndDraw(None, None);
                            dev.d2d_context.SetTarget(None);
                            drop(target_bmp);
                            let _ = bsurf.EndDraw();
                            if let Err(e) = end_hr {
                                if is_device_lost_hr(e.code()) || e.code().0 == -2003238900i32 {
                                    invalidate_shared_graphics();
                                    return false;
                                }
                            }
                        }
                    }
                }
            }

            // 2. Transparent floating header bar (skip during wallpaper-only glass repaints!)
            if redraw_header {
            if self.header_surface.is_none() || self.hdr_w != w || self.hdr_h != hdr_h {
                if let Ok(surf) = unsafe {
                    dev.dcomp_device.CreateSurface(
                        w as u32,
                        hdr_h as u32,
                        DXGI_FORMAT_B8G8R8A8_UNORM,
                        DXGI_ALPHA_MODE_PREMULTIPLIED,
                    )
                } {
                    if let Some(hv) = self.header_visual.as_ref() {
                        let _ = unsafe { hv.SetContent(&surf) };
                    }
                    self.header_surface = Some(surf);
                    self.hdr_w = w;
                    self.hdr_h = hdr_h;
                }
            }
            if let Some(hsurf) = self.header_surface.as_ref() {
                if let Some((target_bmp, off)) = begin_d2d_surface_draw(hsurf, &dev.d2d_context) {
                    unsafe {
                        dev.d2d_context.SetTarget(&target_bmp);
                        dev.d2d_context.SetUnitMode(D2D1_UNIT_MODE_PIXELS);
                        dev.d2d_context.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                        dev.d2d_context.BeginDraw();
                        dev.d2d_context.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));
                        let fold_snap_flag = if self.fold_matrix.is_some() {
                            D2D1_DRAW_TEXT_OPTIONS_NO_SNAP
                        } else {
                            windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE
                        };

                        let ox = off.x as f32;
                        let oy = off.y as f32;
                        let margin_x = 4.0 * dpi_x;
                        let center_y = if spec.header_at_bottom != 0 {
                            oy + hdr_h as f32 * 0.5
                        } else {
                            oy + hdr_h as f32 * 0.5 - 1.0 * dpi_y
                        };
                        let dot_r = 3.0 * dpi_x;
                        let dot_cx = ox + margin_x + dot_r;

                        let shadow_c = D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.72 };
                        let title_c = D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 242.0 / 255.0 };
                        let count_c = D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 185.0 / 255.0 };
                        let shadow_br = dev.d2d_context.CreateSolidColorBrush(&shadow_c, None).ok();
                        let acc_br = dev.d2d_context.CreateSolidColorBrush(&accent, None).ok();
                        let title_br = dev.d2d_context.CreateSolidColorBrush(&title_c, None).ok();
                        let count_br = dev.d2d_context.CreateSolidColorBrush(&count_c, None).ok();

                        // Subtle fading header divider line adjacent to zone body
                        let div_y = if spec.header_at_bottom != 0 {
                            oy + 1.0 * dpi_y
                        } else {
                            oy + hdr_h as f32 - 1.0 * dpi_y
                        };
                        let div_stops = [
                            D2D1_GRADIENT_STOP { position: 0.0, color: D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.24 } },
                            D2D1_GRADIENT_STOP { position: 0.65, color: D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.09 } },
                            D2D1_GRADIENT_STOP { position: 1.0, color: D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.0 } },
                        ];
                        if let Ok(coll) = windows::Win32::Graphics::Direct2D::ID2D1RenderTarget::CreateGradientStopCollection(
                            &dev.d2d_context,
                            &div_stops,
                            windows::Win32::Graphics::Direct2D::D2D1_GAMMA_2_2,
                            windows::Win32::Graphics::Direct2D::D2D1_EXTEND_MODE_CLAMP,
                        ) {
                            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                                startPoint: Vector2 { X: ox + margin_x, Y: div_y },
                                endPoint: Vector2 { X: ox + w as f32 - margin_x, Y: div_y },
                            };
                            if let Ok(div_br) = dev.d2d_context.CreateLinearGradientBrush(&props, None, &coll) {
                                dev.d2d_context.DrawLine(
                                    Vector2 { X: ox + margin_x, Y: div_y },
                                    Vector2 { X: ox + w as f32 - margin_x, Y: div_y },
                                    &div_br,
                                    1.0 * dpi_y,
                                    None,
                                );
                            }
                        }

                        if let Some(sb) = shadow_br.as_ref() {
                            dev.d2d_context.FillEllipse(
                                &D2D1_ELLIPSE {
                                    point: Vector2 { X: dot_cx, Y: center_y + 1.0 * dpi_y },
                                    radiusX: dot_r,
                                    radiusY: dot_r,
                                },
                                sb,
                            );
                        }
                        if let Some(ab) = acc_br.as_ref() {
                            dev.d2d_context.FillEllipse(
                                &D2D1_ELLIPSE {
                                    point: Vector2 { X: dot_cx, Y: center_y },
                                    radiusX: dot_r,
                                    radiusY: dot_r,
                                },
                                ab,
                            );
                        }

                        if !title_wide.is_empty() {
                            let font_sz = (12.0 * dpi_y).clamp(11.0, 28.0);
                            if let Ok(fmt) = dev.dwrite_factory.CreateTextFormat(
                                w!("Microsoft YaHei UI"),
                                None,
                                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                                DWRITE_FONT_STYLE_NORMAL,
                                DWRITE_FONT_STRETCH_NORMAL,
                                font_sz,
                                PCWSTR(w!("zh-CN").as_ptr()),
                            ) {
                                let _ = fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
                                let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                                let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                                if let Ok(sign) = dev.dwrite_factory.CreateEllipsisTrimmingSign(&fmt) {
                                    let trim = DWRITE_TRIMMING {
                                        granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                                        delimiter: 0,
                                        delimiterCount: 0,
                                    };
                                    let _ = fmt.SetTrimming(&trim, &sign);
                                }
                                let tx0 = dot_cx + dot_r + 7.0 * dpi_x;
                                let tx1 = ox + w as f32 - 36.0 * dpi_x;
                                if let Some(sb) = shadow_br.as_ref() {
                                    let s_rc = D2D_RECT_F {
                                        left: tx0,
                                        top: oy + 1.0 * dpi_y,
                                        right: tx1,
                                        bottom: oy + hdr_h as f32 + 1.0 * dpi_y,
                                    };
                                    dev.d2d_context.DrawText(&title_wide, &fmt, &s_rc, sb, D2D1_DRAW_TEXT_OPTIONS_CLIP | fold_snap_flag, DWRITE_MEASURING_MODE_NATURAL);
                                }
                                if let Some(tb) = title_br.as_ref() {
                                    let t_rc = D2D_RECT_F {
                                        left: tx0,
                                        top: oy,
                                        right: tx1,
                                        bottom: oy + hdr_h as f32,
                                    };
                                    dev.d2d_context.DrawText(&title_wide, &fmt, &t_rc, tb, D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT | fold_snap_flag, DWRITE_MEASURING_MODE_NATURAL);
                                }
                            }
                        }

                        if spec.item_count > 0 {
                            let c_sz = (10.5 * dpi_y).clamp(10.0, 24.0);
                            if let Ok(cfmt) = dev.dwrite_factory.CreateTextFormat(
                                w!("Microsoft YaHei UI"),
                                None,
                                DWRITE_FONT_WEIGHT_MEDIUM,
                                DWRITE_FONT_STYLE_NORMAL,
                                DWRITE_FONT_STRETCH_NORMAL,
                                c_sz,
                                PCWSTR(w!("zh-CN").as_ptr()),
                            ) {
                                let _ = cfmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING);
                                let _ = cfmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                                if let Some(cb) = count_br.as_ref() {
                                    let c_rc = D2D_RECT_F {
                                        left: ox + w as f32 - 44.0 * dpi_x,
                                        top: oy,
                                        right: ox + w as f32 - margin_x,
                                        bottom: oy + hdr_h as f32,
                                    };
                                    dev.d2d_context.DrawText(&count_wide, &cfmt, &c_rc, cb, D2D1_DRAW_TEXT_OPTIONS_CLIP | fold_snap_flag, DWRITE_MEASURING_MODE_NATURAL);
                                }
                            }
                        }

                        let hdr_end = dev.d2d_context.EndDraw(None, None);
                        dev.d2d_context.SetTarget(None);
                        drop(target_bmp);
                        let _ = hsurf.EndDraw();
                        if let Err(e) = hdr_end {
                            if is_device_lost_hr(e.code()) || e.code().0 == -2003238900i32 {
                                invalidate_shared_graphics();
                                return false;
                            }
                        }
                    }
                }
            }
            }

            if let Err(e) = unsafe { dev.dcomp_device.Commit() } {
                if is_device_lost_hr(e.code()) {
                    invalidate_shared_graphics();
                    return false;
                }
            }
            true
        })
        .unwrap_or(false)
    }

    /// Updates tracked pixel coordinates without issuing a redundant `SetWindowPos`
    /// when the caller already moved the HWND atomically via `BeginDeferWindowPos`.
    pub fn sync_tracked_position(&mut self, left_px: i32, top_px: i32) {
        if self.has_last_spec {
            self.last_spec.frame_left_px = left_px;
            self.last_spec.frame_top_px = top_px;
        }
    }

    pub fn update_position(&mut self, left_px: i32, top_px: i32, refresh_glass: bool) -> bool {
        if self.hwnd.0.is_null() {
            return false;
        }
        let pos_changed = !self.has_last_spec
            || self.last_spec.frame_left_px != left_px
            || self.last_spec.frame_top_px != top_px;
        if pos_changed {
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    None,
                    left_px - self.fold_pad_x,
                    top_px - self.fold_pad_y,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER,
                );
            }
        }
        if self.has_last_spec {
            self.last_spec.frame_left_px = left_px;
            self.last_spec.frame_top_px = top_px;
            if refresh_glass {
                return self.repaint_glass_only();
            }
        }
        true
    }

    pub fn set_visible(&self, visible: bool) -> bool {
        if self.hwnd.0.is_null() {
            return false;
        }
        unsafe {
            let _ = ShowWindow(self.hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
        }
        true
    }
}

impl Drop for ZoneDCompHost {
    fn drop(&mut self) {
        let _ = with_shared_gfx(|dev| unsafe {
            if let Some(bv) = self.body_visual.as_ref() {
                let _ = bv.SetContent(None);
            }
            if let Some(hv) = self.header_visual.as_ref() {
                let _ = hv.SetContent(None);
            }
            if let Some(rv) = self.root_visual.as_ref() {
                let _ = rv.SetEffect(None);
                let _ = rv.RemoveAllVisuals();
            }
            if let Some(t) = self.target.as_ref() {
                let _ = t.SetRoot(None);
            }
            self.body_surface = None;
            self.header_surface = None;
            self.fold_transform3d = None;
            self.effect_group = None;
            self.body_visual = None;
            self.header_visual = None;
            self.root_visual = None;
            self.target = None;
            let _ = dev.dcomp_device.Commit();
        });
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = DestroyWindow(self.hwnd);
            }
            self.hwnd = HWND::default();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_spec() -> ZoneRenderSpec {
        ZoneRenderSpec {
            frame_left_px: 120,
            frame_top_px: 80,
            frame_width_px: 360,
            frame_height_px: 260,
            header_height_px: 28,
            header_at_bottom: 0,
            item_count: 6,
            skin_code: GlassSkin::Liquid as i32,
            accent_argb: 0xFF38_BDF8,
            dpi_scale_x: 1.25,
            dpi_scale_y: 1.25,
            has_wallpaper_tex: 1,
        }
    }

    #[test]
    fn crystal_rim_endpoints_apply_dcomp_atlas_offset() {
        let (sp, ep) = crystal_rim_endpoints(512.0, 256.0, 360.0, 232.0);
        assert_eq!((sp.X, sp.Y), (512.0, 256.0));
        assert_eq!((ep.X, ep.Y), (872.0, 488.0));
    }

    #[test]
    fn zone_body_dirty_ignores_position_count_and_wallpaper_tex_changes() {
        let a = sample_spec();
        let mut b = a;
        b.frame_left_px = 420;
        b.frame_top_px = 310;
        b.item_count = 12;
        b.has_wallpaper_tex = 0;
        b.accent_argb = 0xFFFB_7185; // non-HUD accent only affects header dot
        assert!(!zone_body_spec_changed(&a, &b));

        // Real visual body changes DO trigger body redraw
        let mut skin_changed = a;
        skin_changed.skin_code = GlassSkin::Aurora as i32;
        assert!(zone_body_spec_changed(&a, &skin_changed));

        let mut resized = a;
        resized.frame_width_px += 40;
        assert!(zone_body_spec_changed(&a, &resized));

        let mut hud_a = a;
        hud_a.skin_code = GlassSkin::Hud as i32;
        let mut hud_b = hud_a;
        hud_b.accent_argb = 0xFF34_D399;
        assert!(zone_body_spec_changed(&hud_a, &hud_b));
    }

    #[test]
    fn zone_header_dirty_tracks_title_count_and_accent_without_false_positives() {
        let a = sample_spec();
        let mut b = a;
        b.frame_left_px = 300;
        b.has_wallpaper_tex = 0;
        assert!(!zone_header_spec_changed(&a, "网络代理 & 效率工具", &b, "网络代理 & 效率工具"));
        assert!(zone_header_spec_changed(&a, "网络代理 & 效率工具", &b, "常用工具"));

        b.item_count = 7;
        assert!(zone_header_spec_changed(&a, "网络代理 & 效率工具", &b, "网络代理 & 效率工具"));
    }
}
