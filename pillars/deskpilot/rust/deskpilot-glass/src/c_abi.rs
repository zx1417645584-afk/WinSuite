//! 100% C-ABI compatible exports (`dp_glass_*`) matching legacy `DeskPilot.NativeGlass.dll`,
//! allowing `.NET 8 --console-host` to transparently adopt pure-Rust `deskpilot_glass.dll`
//! with zero C# interop changes, eliminating the C++20 build dependency completely.

use std::ffi::c_void;

use windows::Win32::Foundation::HWND;

use crate::blur::{blur_bgra_3pass, resize_bgra};
use crate::dcomp::{DCompSurfaceHost, trim_shared_graphics};
use crate::optics::{GlassRenderParams, render_liquid_glass};
use crate::pipeline::{
    WallpaperCaptureRequest, WallpaperCaptureResult, capture_wallpaper_frame,
    copy_captured_frame_strided, extract_patch_from_pipeline, has_pipeline_frame,
    load_static_wallpaper_frame, probe_wgc_borderless, release_capture_pipeline,
    set_glass_backdrop_max_dims, submit_native_frame,
};
use crate::zone_renderer::{ZoneDCompHost, ZoneRenderSpec};

pub const DP_GLASS_ABI_VERSION: u32 = 0x0001_0000;

pub const DP_GLASS_CAP_SIMD_KERNEL: u32 = 0x01;
pub const DP_GLASS_CAP_D3D11: u32 = 0x02;
pub const DP_GLASS_CAP_DCOMP: u32 = 0x04;
pub const DP_GLASS_CAP_WIN11_DWM: u32 = 0x08;
pub const DP_GLASS_CAP_WGC_BORDERLESS: u32 = 0x10;

#[unsafe(no_mangle)]
pub extern "system" fn dp_glass_get_version() -> u32 {
    DP_GLASS_ABI_VERSION
}

#[unsafe(no_mangle)]
pub extern "system" fn dp_glass_get_capabilities() -> u32 {
    let mut caps =
        DP_GLASS_CAP_SIMD_KERNEL | DP_GLASS_CAP_D3D11 | DP_GLASS_CAP_DCOMP | DP_GLASS_CAP_WIN11_DWM;
    if probe_wgc_borderless() {
        caps |= DP_GLASS_CAP_WGC_BORDERLESS;
    }
    caps
}

#[unsafe(no_mangle)]
pub extern "system" fn dp_glass_probe_wgc_borderless() -> u32 {
    if probe_wgc_borderless() { 1 } else { 0 }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn dp_glass_resize_bgra(
    src: *const u8,
    src_w: i32,
    src_h: i32,
    dst: *mut u8,
    dst_w: i32,
    dst_h: i32,
) -> i32 {
    if src.is_null() || dst.is_null() || src_w <= 0 || src_h <= 0 || dst_w <= 0 || dst_h <= 0 {
        return 0;
    }
    let s = unsafe { core::slice::from_raw_parts(src, (src_w as usize) * (src_h as usize) * 4) };
    let d = unsafe { core::slice::from_raw_parts_mut(dst, (dst_w as usize) * (dst_h as usize) * 4) };
    if resize_bgra(s, src_w as usize, src_h as usize, d, dst_w as usize, dst_h as usize) {
        1
    } else {
        0
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn dp_glass_blur_bgra_3pass(
    src: *const u8,
    dst: *mut u8,
    width: i32,
    height: i32,
    radius: i32,
) -> i32 {
    if src.is_null() || dst.is_null() || width <= 0 || height <= 0 || radius < 0 {
        return 0;
    }
    let bytes = (width as usize) * (height as usize) * 4;
    let s = unsafe { core::slice::from_raw_parts(src, bytes) };
    let d = unsafe { core::slice::from_raw_parts_mut(dst, bytes) };
    if blur_bgra_3pass(s, d, width as usize, height as usize, radius as usize) {
        1
    } else {
        0
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn dp_glass_render_refraction(
    params: *const GlassRenderParams,
    body_src: *const u8,
    edge_src: *const u8,
    out_pbgra: *mut u8,
) -> i32 {
    if params.is_null() || body_src.is_null() || edge_src.is_null() || out_pbgra.is_null() {
        return 0;
    }
    let p = unsafe { *params };
    if p.src_w <= 0 || p.src_h <= 0 || p.out_w <= 0 || p.out_h <= 0 {
        return 0;
    }
    let src_bytes = (p.src_w as usize) * (p.src_h as usize) * 4;
    let out_bytes = (p.out_w as usize) * (p.out_h as usize) * 4;
    let body = unsafe { core::slice::from_raw_parts(body_src, src_bytes) };
    let edge = unsafe { core::slice::from_raw_parts(edge_src, src_bytes) };
    let out = unsafe { core::slice::from_raw_parts_mut(out_pbgra, out_bytes) };
    if render_liquid_glass(&p, body, edge, out) { 1 } else { 0 }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn dp_glass_apply_dwm_backdrop(
    hwnd: *mut c_void,
    backdrop_type: i32,
    corner_pref: i32,
    dark_mode: i32,
    legacy_abgr_tint: u32,
) -> i32 {
    crate::dcomp::apply_dwm_backdrop_tri(
        HWND(hwnd),
        backdrop_type,
        corner_pref,
        dark_mode,
        legacy_abgr_tint,
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn dp_glass_dcomp_create_host(hwnd: *mut c_void) -> *mut c_void {
    match DCompSurfaceHost::create(HWND(hwnd)) {
        Some(h) => Box::into_raw(Box::new(h)) as *mut c_void,
        None => core::ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn dp_glass_dcomp_present_pbgra(
    host_handle: *mut c_void,
    pbgra: *const u8,
    width: i32,
    height: i32,
    corner_radius_px: f32,
) -> i32 {
    if host_handle.is_null() || pbgra.is_null() || width <= 0 || height <= 0 {
        return 0;
    }
    let host = unsafe { &mut *(host_handle as *mut DCompSurfaceHost) };
    let slice = unsafe { core::slice::from_raw_parts(pbgra, (width as usize) * (height as usize) * 4) };
    if host.present_pbgra(slice, width, height, corner_radius_px) { 1 } else { 0 }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn dp_glass_dcomp_destroy_host(host_handle: *mut c_void) {
    if !host_handle.is_null() {
        let _ = unsafe { Box::from_raw(host_handle as *mut DCompSurfaceHost) };
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn dp_glass_submit_native_frame(
    bgra: *const u8,
    width: i32,
    height: i32,
    origin_x: i32,
    origin_y: i32,
    coverage_w: i32,
    coverage_h: i32,
    bottom_up: i32,
) -> i32 {
    if bgra.is_null() || width <= 0 || height <= 0 {
        return 0;
    }
    let slice = unsafe { core::slice::from_raw_parts(bgra, (width as usize) * (height as usize) * 4) };
    if submit_native_frame(
        slice,
        width,
        height,
        origin_x,
        origin_y,
        coverage_w,
        coverage_h,
        bottom_up != 0,
    ) {
        1
    } else {
        0
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn dp_glass_capture_wallpaper_frame(
    req: *const WallpaperCaptureRequest,
    out_res: *mut WallpaperCaptureResult,
) -> i32 {
    if req.is_null() || out_res.is_null() {
        return 0;
    }
    let r = unsafe { *req };
    if let Some(res) = capture_wallpaper_frame(&r) {
        unsafe { *out_res = res };
        1
    } else {
        unsafe { *out_res = WallpaperCaptureResult::default() };
        0
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn dp_glass_load_static_wallpaper_frame(
    file_path: *const u16,
    target_screen_w: i32,
    target_screen_h: i32,
    max_width: i32,
    max_height: i32,
    blur_radius: i32,
    _allow_dark: i32,
    out_res: *mut WallpaperCaptureResult,
) -> i32 {
    if file_path.is_null() {
        return 0;
    }
    let mut len = 0usize;
    while unsafe { *file_path.add(len) } != 0 {
        len += 1;
    }
    let path = String::from_utf16_lossy(unsafe { core::slice::from_raw_parts(file_path, len) });
    if let Some(res) = load_static_wallpaper_frame(
        &path,
        target_screen_w,
        target_screen_h,
        max_width,
        max_height,
        blur_radius,
    ) {
        if !out_res.is_null() {
            unsafe { *out_res = res };
        }
        1
    } else {
        if !out_res.is_null() {
            unsafe { *out_res = WallpaperCaptureResult::default() };
        }
        0
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn dp_glass_copy_captured_frame(
    out_crisp: *mut u8,
    crisp_stride: i32,
    crisp_bytes: i32,
    out_blur: *mut u8,
    blur_stride: i32,
    blur_bytes: i32,
) -> i32 {
    let crisp_opt = if !out_crisp.is_null() && crisp_bytes > 0 {
        Some(unsafe { core::slice::from_raw_parts_mut(out_crisp, crisp_bytes as usize) })
    } else {
        None
    };
    let blur_opt = if !out_blur.is_null() && blur_bytes > 0 {
        Some(unsafe { core::slice::from_raw_parts_mut(out_blur, blur_bytes as usize) })
    } else {
        None
    };
    if copy_captured_frame_strided(crisp_opt, crisp_stride, blur_opt, blur_stride) { 1 } else { 0 }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn dp_glass_extract_patch_from_pipeline(
    req_left_px: i32,
    req_top_px: i32,
    req_w: i32,
    req_h: i32,
    out_bgra: *mut u8,
    out_bytes: i32,
) -> i32 {
    if out_bgra.is_null() || out_bytes <= 0 {
        return 0;
    }
    let out = unsafe { core::slice::from_raw_parts_mut(out_bgra, out_bytes as usize) };
    if extract_patch_from_pipeline(req_left_px, req_top_px, req_w, req_h, out) { 1 } else { 0 }
}

#[unsafe(no_mangle)]
pub extern "system" fn dp_glass_release_capture_pipeline() {
    release_capture_pipeline();
}

#[unsafe(no_mangle)]
pub extern "system" fn dp_glass_set_backdrop_max_dims(max_w: u32, max_h: u32) {
    set_glass_backdrop_max_dims(max_w, max_h);
}

#[unsafe(no_mangle)]
pub extern "system" fn dp_glass_has_pipeline_frame() -> i32 {
    if has_pipeline_frame() { 1 } else { 0 }
}

#[unsafe(no_mangle)]
pub extern "system" fn dp_glass_trim_graphics() {
    trim_shared_graphics();
}

#[unsafe(no_mangle)]
pub extern "system" fn dp_glass_zone_create_host() -> *mut c_void {
    match ZoneDCompHost::create() {
        Some(h) => Box::into_raw(Box::new(h)) as *mut c_void,
        None => core::ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn dp_glass_zone_get_hwnd(host_handle: *mut c_void) -> *mut c_void {
    if host_handle.is_null() {
        return core::ptr::null_mut();
    }
    let host = unsafe { &*(host_handle as *const ZoneDCompHost) };
    host.hwnd().0
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn dp_glass_zone_has_glass_body(host_handle: *mut c_void) -> i32 {
    if host_handle.is_null() {
        return 0;
    }
    let host = unsafe { &*(host_handle as *const ZoneDCompHost) };
    if host.has_glass_body() { 1 } else { 0 }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn dp_glass_zone_update(
    host_handle: *mut c_void,
    spec: *const ZoneRenderSpec,
    title_utf16: *const u16,
) -> i32 {
    if host_handle.is_null() || spec.is_null() {
        return 0;
    }
    let host = unsafe { &mut *(host_handle as *mut ZoneDCompHost) };
    let title = if title_utf16.is_null() {
        String::new()
    } else {
        let mut len = 0usize;
        while unsafe { *title_utf16.add(len) } != 0 {
            len += 1;
        }
        String::from_utf16_lossy(unsafe { core::slice::from_raw_parts(title_utf16, len) })
    };
    if host.update(unsafe { &*spec }, &title) { 1 } else { 0 }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn dp_glass_zone_update_position(
    host_handle: *mut c_void,
    left_px: i32,
    top_px: i32,
    refresh_glass: i32,
) -> i32 {
    if host_handle.is_null() {
        return 0;
    }
    let host = unsafe { &mut *(host_handle as *mut ZoneDCompHost) };
    if host.update_position(left_px, top_px, refresh_glass != 0) { 1 } else { 0 }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn dp_glass_zone_set_visible(
    host_handle: *mut c_void,
    visible: i32,
) -> i32 {
    if host_handle.is_null() {
        return 0;
    }
    let host = unsafe { &*(host_handle as *const ZoneDCompHost) };
    if host.set_visible(visible != 0) { 1 } else { 0 }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn dp_glass_zone_destroy_host(host_handle: *mut c_void) {
    if !host_handle.is_null() {
        let _ = unsafe { Box::from_raw(host_handle as *mut ZoneDCompHost) };
    }
}
