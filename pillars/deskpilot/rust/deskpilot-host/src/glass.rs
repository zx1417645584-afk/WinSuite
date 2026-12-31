//! Zero-FFI static bridge from pure-Rust `deskpilot-host` to pure-Rust `deskpilot-glass`.
//!
//! Eliminates `LoadLibraryW("DeskPilot.NativeGlass.dll")`, eliminates C++20 runtime dependencies,
//! and permanently eliminates Windows Loader Lock static-COM teardown deadlocks.

use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

#[link(name = "winmm")]
unsafe extern "system" {
    #[allow(dead_code)]
    fn timeBeginPeriod(uperiod: u32) -> u32;
    #[allow(dead_code)]
    fn timeEndPeriod(uperiod: u32) -> u32;
}

static ACTIVE_INTERACTION_COUNT: AtomicUsize = AtomicUsize::new(0);

/// Ref-counted on-demand 1ms Windows multimedia timer boost + active-interaction flag:
/// - Elevates OS timer resolution from 15.6ms to 1ms ONLY while Dock/TopBar/Island/Zone/Widget
///   animations or drags are active (0% extra power draw when desktop is idle).
/// - Signals background live-wallpaper glass repaints to yield so they never steal UI frames mid-drag.
#[allow(dead_code)]
pub fn begin_smooth_interaction() {
    if ACTIVE_INTERACTION_COUNT.fetch_add(1, Ordering::AcqRel) == 0 {
        unsafe {
            let _ = timeBeginPeriod(1);
        }
    }
}

#[allow(dead_code)]
pub fn end_smooth_interaction() {
    let prev = ACTIVE_INTERACTION_COUNT.try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
        Some(n.saturating_sub(1))
    });
    if prev == Ok(1) {
        unsafe {
            let _ = timeEndPeriod(1);
        }
    }
}

pub fn is_user_interacting() -> bool {
    ACTIVE_INTERACTION_COUNT.load(Ordering::Acquire) > 0
}

thread_local! {
    static OVERLAY_GLASS_SCRATCH: RefCell<(Vec<u8>, Vec<u8>)> = const { RefCell::new((Vec::new(), Vec::new())) };
    static OVERLAY_BLUR_SCRATCH: RefCell<BlurScratch> = RefCell::new(BlurScratch::default());
}

fn trim_overlay_glass_scratch() {
    OVERLAY_GLASS_SCRATCH.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut() {
            guard.0.clear();
            guard.0.shrink_to_fit();
            guard.1.clear();
            guard.1.shrink_to_fit();
        }
    });
    OVERLAY_BLUR_SCRATCH.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut() {
            *guard = BlurScratch::default();
        }
    });
}

/// Copies a captured BGRA sub-rect `(cap_l, cap_t, cap_w, cap_h)` into a requested
/// `(req_l, req_t, req_w, req_h)` buffer with edge-pixel clamping and opaque alpha (`255`).
fn blit_clamped_patch_bgra(
    cap_bgra: &[u8],
    cap_l: i32,
    cap_t: i32,
    cap_w: i32,
    cap_h: i32,
    req_l: i32,
    req_t: i32,
    req_w: i32,
    req_h: i32,
    out_bgra: &mut [u8],
) -> bool {
    if cap_w <= 0 || cap_h <= 0 || req_w <= 0 || req_h <= 0 {
        return false;
    }
    let cap_bytes = (cap_w as usize) * (cap_h as usize) * 4;
    let req_bytes = (req_w as usize) * (req_h as usize) * 4;
    if cap_bgra.len() < cap_bytes || out_bgra.len() < req_bytes {
        return false;
    }
    if cap_l == req_l && cap_t == req_t && cap_w == req_w && cap_h == req_h {
        out_bgra[..req_bytes].copy_from_slice(&cap_bgra[..req_bytes]);
        for px in out_bgra[..req_bytes].chunks_exact_mut(4) {
            px[3] = 255;
        }
        return true;
    }
    let cap_r_max = cap_l + cap_w - 1;
    let cap_b_max = cap_t + cap_h - 1;
    let cap_stride = (cap_w as usize) * 4;
    let req_stride = (req_w as usize) * 4;
    for y in 0..req_h {
        let sy = ((req_t + y).clamp(cap_t, cap_b_max) - cap_t) as usize;
        let src_row = &cap_bgra[sy * cap_stride..sy * cap_stride + cap_stride];
        let dst_row = &mut out_bgra[(y as usize) * req_stride..][..req_stride];
        for x in 0..req_w {
            let sx = ((req_l + x).clamp(cap_l, cap_r_max) - cap_l) as usize;
            let sp = &src_row[sx * 4..sx * 4 + 4];
            let dp = &mut dst_row[(x as usize) * 4..(x as usize) * 4 + 4];
            dp[0] = sp[0];
            dp[1] = sp[1];
            dp[2] = sp[2];
            dp[3] = 255;
        }
    }
    true
}

/// Captures the actual live composited desktop/application pixels at `(req_l, req_t, req_w, req_h)`
/// via GDI `BitBlt(..., SRCCOPY)` into `out_bgra` (opaque BGRA, edge-clamped to virtual screen).
/// Must be called BEFORE showing a transient topmost popup so it refracts the real window behind it.
fn capture_live_screen_patch_bgra(
    req_l: i32,
    req_t: i32,
    req_w: i32,
    req_h: i32,
    out_bgra: &mut [u8],
) -> bool {
    use windows_sys::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleDC, CreateDIBSection,
        DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, ReleaseDC, SRCCOPY, SelectObject,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
        SM_YVIRTUALSCREEN,
    };

    if req_w <= 0 || req_h <= 0 || out_bgra.len() < (req_w as usize) * (req_h as usize) * 4 {
        return false;
    }
    unsafe {
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        if vw <= 0 || vh <= 0 {
            return false;
        }
        let v_right = vx + vw;
        let v_bottom = vy + vh;
        let cap_l = req_l.clamp(vx, v_right - 1);
        let cap_t = req_t.clamp(vy, v_bottom - 1);
        let cap_r = (req_l + req_w).clamp(cap_l + 1, v_right);
        let cap_b = (req_t + req_h).clamp(cap_t + 1, v_bottom);
        let cap_w = cap_r - cap_l;
        let cap_h = cap_b - cap_t;

        let screen_dc = GetDC(core::ptr::null_mut());
        if screen_dc.is_null() {
            return false;
        }
        let mem_dc = CreateCompatibleDC(screen_dc);
        if mem_dc.is_null() {
            ReleaseDC(core::ptr::null_mut(), screen_dc);
            return false;
        }

        let mut bmi: BITMAPINFO = core::mem::zeroed();
        bmi.bmiHeader.biSize = core::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = cap_w;
        bmi.bmiHeader.biHeight = -cap_h; // top-down
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;

        let mut bits: *mut c_void = core::ptr::null_mut();
        let hbmp = CreateDIBSection(
            mem_dc,
            &bmi,
            DIB_RGB_COLORS,
            &mut bits,
            core::ptr::null_mut(),
            0,
        );
        let mut ok = false;
        if !hbmp.is_null() {
            if !bits.is_null() {
                let old = SelectObject(mem_dc, hbmp as _);
                if BitBlt(mem_dc, 0, 0, cap_w, cap_h, screen_dc, cap_l, cap_t, SRCCOPY) != 0 {
                    let cap_bytes = (cap_w as usize) * (cap_h as usize) * 4;
                    let src_slice = core::slice::from_raw_parts(bits as *const u8, cap_bytes);
                    ok = blit_clamped_patch_bgra(
                        src_slice, cap_l, cap_t, cap_w, cap_h, req_l, req_t, req_w, req_h, out_bgra,
                    );
                }
                SelectObject(mem_dc, old);
            }
            DeleteObject(hbmp as _);
        }
        DeleteDC(mem_dc);
        ReleaseDC(core::ptr::null_mut(), screen_dc);
        ok
    }
}

use deskpilot_glass::dcomp::dcomp_trim_fg_caches_all;
use deskpilot_glass::pipeline::{
    reset_live_wallpaper_source as glass_reset_live_wallpaper_source,
    trim_graphics_idle as glass_trim_pipeline_idle,
};
use deskpilot_glass::{
    BlurScratch, DCompCommitBatchGuard, DCompSurfaceHost, GlassRenderParams, LiveWindowBackdrop,
    OverlayLegibleText, OverlayPrimitive, OverlayRichText, OverlayRoundedRect, OverlayTextRun,
    PrismaticRimParams, WallpaperCaptureRequest, ZoneDCompHost, ZoneRenderSpec,
    apply_dwm_backdrop as glass_apply_dwm, balance_icon_pbgra, blur_bgra_3pass_with_scratch,
    capture_wallpaper_frame, extract_blurred_patch_border_from_pipeline,
    extract_blurred_patch_from_pipeline, extract_patch_border_from_pipeline,
    extract_patch_from_pipeline, glass_backdrop_max_dims, has_pipeline_frame,
    load_static_wallpaper_frame, paint_icon_glass_glow, passthrough_outer_skip_margin,
    passthrough_safe_extract_margin, pipeline_signature,
    poll_live_wallpaper_shm as glass_poll_live_wallpaper_shm, region_backdrop_signature,
    release_capture_pipeline, render_liquid_glass, render_liquid_glass_with_rim,
    render_passthrough_liquid_glass, render_passthrough_liquid_glass_with_rim,
    render_smoked_fresnel_plate, render_smoked_fresnel_plate_with_rim,
    set_glass_backdrop_max_dims, trim_shared_graphics,
};
use windows_sys::Win32::Foundation::HWND;

#[allow(unused_imports)]
pub use deskpilot_glass::GlassSkin;

#[allow(dead_code)]
pub const EXPECTED_GLASS_ABI: u32 = deskpilot_glass::c_abi::DP_GLASS_ABI_VERSION;

pub type DpGlassRenderParams = GlassRenderParams;
pub type DpZoneRenderSpec = ZoneRenderSpec;

#[inline]
pub(crate) fn use_passthrough_glass(is_popup: bool, skin_code: i32) -> bool {
    !is_popup && GlassSkin::from_code(skin_code) != GlassSkin::Frosted
}

pub fn encode_zone_skin_code(skin: &str) -> i32 {
    GlassSkin::from_name(skin) as i32
}

pub fn parse_hex_argb(hex: &str, default_argb: u32) -> u32 {
    let s = hex.trim().trim_start_matches('#');
    match s.len() {
        6 => u32::from_str_radix(s, 16)
            .map(|rgb| 0xFF00_0000 | rgb)
            .unwrap_or(default_argb),
        8 => u32::from_str_radix(s, 16).unwrap_or(default_argb),
        _ => default_argb,
    }
}

/// Pure-Rust static glass runtime handle (zero DLL loading, zero Loader Lock).
pub struct NativeGlassLib {
    live_wgc: Mutex<LiveWindowBackdrop>,
}

impl NativeGlassLib {
    /// Always succeeds immediately because `deskpilot-glass` is statically compiled into `deskpilot-host`.
    pub fn try_load() -> Option<Self> {
        Some(Self {
            live_wgc: Mutex::new(LiveWindowBackdrop::new(false)),
        })
    }

    #[allow(dead_code)]
    pub fn version(&self) -> u32 {
        EXPECTED_GLASS_ABI
    }

    #[allow(dead_code)]
    pub fn is_pure_rust_static(&self) -> bool {
        true
    }

    pub fn has_wallpaper_frame(&self) -> bool {
        has_pipeline_frame()
    }

    pub fn wallpaper_signature(&self) -> u64 {
        pipeline_signature()
    }

    /// Per-surface local backdrop signature backed by the 16×9 tile dirty grid.
    /// Falls back cleanly to `0` when no wallpaper frame is loaded or global signature on full-screen switches.
    pub fn region_backdrop_signature(
        &self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        bezel_only: bool,
    ) -> u64 {
        region_backdrop_signature(x, y, w, h, bezel_only)
    }

    /// RAII batch guard that coalesces multiple `DCompSurfaceHost` updates into one DWM `Commit()`.
    pub fn begin_dcomp_commit_batch() -> DCompCommitBatchGuard {
        DCompCommitBatchGuard::begin()
    }

    /// Updates `deskpilot-glass`'s backdrop max dimensions from `GlassBackdropQuality`.
    /// Returns `true` if the effective clamped dimensions changed.
    pub fn set_backdrop_max_dims(&self, max_w: u32, max_h: u32) -> bool {
        let prev = glass_backdrop_max_dims();
        set_glass_backdrop_max_dims(max_w, max_h);
        glass_backdrop_max_dims() != prev
    }

    pub fn load_static_wallpaper(&self, path: &str, screen_w: i32, screen_h: i32) -> bool {
        if path.is_empty() {
            return false;
        }
        let (max_w, max_h) = glass_backdrop_max_dims();
        load_static_wallpaper_frame(path, screen_w, screen_h, max_w as i32, max_h as i32, 3)
            .is_some()
    }

    /// Captures a live wallpaper window (`Scene` / `Video` / `Image` / `Web` / `App` / Wallpaper Engine)
    /// into the shared refraction pipeline via borderless WGC (with PrintWindow fallback).
    /// Returns `1` when a NEW frame updated the pipeline, `2` when unchanged, or `0` on failure.
    pub fn capture_live_wallpaper_frame(&self, target_hwnd: HWND, prefer_wgc: bool) -> i32 {
        if target_hwnd.is_null() {
            return 0;
        }
        let (max_w, max_h) = glass_backdrop_max_dims();
        let req = WallpaperCaptureRequest {
            target_hwnd: target_hwnd as *mut c_void,
            max_width: max_w as i32,
            max_height: max_h as i32,
            blur_radius: 3,
            last_signature: self.wallpaper_signature(),
            use_native_shared_frame: 1,
            prefer_wgc: if prefer_wgc { 1 } else { 0 },
        };
        capture_wallpaper_frame(&req)
            .map(|r| r.status)
            .unwrap_or(0)
    }

    /// Polls cross-process SHM (`Local\DeskPilot_LiveWallpaperFrame_V1`) published by
    /// `deskpilot-wallpaper.exe` (Scene / Image / Video) for zero-WGC live Liquid Glass refraction.
    /// Returns `1` (updated), `2` (active & unchanged), or `0` (no SHM publisher).
    pub fn poll_live_wallpaper_shm(&self) -> i32 {
        glass_poll_live_wallpaper_shm()
    }

    /// Refreshes the optical glass backdrop from the live desktop wallpaper (if running) or
    /// falls back cleanly to the static Windows wallpaper image.
    /// Returns `true` if a new wallpaper frame was committed into the pipeline.
    pub fn refresh_wallpaper_for_desktop(
        &self,
        screen_w: i32,
        screen_h: i32,
        prefer_live: bool,
    ) -> bool {
        if prefer_live {
            match self.poll_live_wallpaper_shm() {
                1 => return true,
                2 => return false,
                _ => {}
            }
            let live_hwnd = crate::desktop::find_live_wallpaper_hwnd();
            if !live_hwnd.is_null() {
                let status = self.capture_live_wallpaper_frame(live_hwnd, true);
                if status == 1 {
                    return true;
                }
                if status == 2 {
                    return false;
                }
            }
        }
        if let Some(wp_path) = crate::config::resolve_current_wallpaper_path() {
            return self.load_static_wallpaper(&wp_path, screen_w, screen_h);
        }
        false
    }

    #[allow(dead_code)]
    pub fn set_live_wgc_enabled(&self, enabled: bool) {
        if let Ok(mut g) = self.live_wgc.lock() {
            g.set_enabled(enabled);
        }
    }

    pub fn is_live_wgc_enabled(&self) -> bool {
        self.live_wgc
            .lock()
            .map(|g| g.is_enabled())
            .unwrap_or(false)
    }

    pub fn shutdown_live_wgc(&self) {
        if let Ok(mut g) = self.live_wgc.lock() {
            g.shutdown();
        }
    }

    /// If opt-in WGC live window backdrop is enabled, request an async capture for `screen_rect`
    /// and return any fresh captured strip matching `(w, h)`. Never blocks UI thread.
    pub fn poll_live_wgc_strip(
        &self,
        left: i32,
        top: i32,
        w: i32,
        h: i32,
    ) -> Option<Vec<u8>> {
        let mut guard = self.live_wgc.lock().ok()?;
        if !guard.is_enabled() {
            return None;
        }
        let rect = windows::Win32::Foundation::RECT {
            left,
            top,
            right: left + w,
            bottom: top + h,
        };
        guard.request_strip(rect, std::process::id());
        let strip = guard.take_latest()?;
        if strip.width == w && strip.height == h {
            Some(strip.bgra)
        } else {
            None
        }
    }

    #[allow(dead_code)]
    pub fn apply_dwm_backdrop(
        &self,
        hwnd: HWND,
        backdrop_type: i32,
        corner_pref: i32,
        dark_mode: bool,
        legacy_abgr: u32,
    ) -> bool {
        if hwnd.is_null() {
            return false;
        }
        glass_apply_dwm(
            windows::Win32::Foundation::HWND(hwnd as *mut c_void),
            backdrop_type,
            corner_pref,
            dark_mode,
            legacy_abgr,
        ) != 0
    }

    pub fn create_zone_host(&self) -> *mut c_void {
        match ZoneDCompHost::create() {
            Some(h) => Box::into_raw(Box::new(h)) as *mut c_void,
            None => core::ptr::null_mut(),
        }
    }

    pub fn zone_get_hwnd(&self, host: *mut c_void) -> HWND {
        if host.is_null() {
            return core::ptr::null_mut();
        }
        let h = unsafe { &*(host as *const ZoneDCompHost) };
        h.hwnd().0 as HWND
    }

    pub fn zone_update(&self, host: *mut c_void, spec: &DpZoneRenderSpec, title: &str) -> bool {
        if host.is_null() {
            return false;
        }
        let h = unsafe { &mut *(host as *mut ZoneDCompHost) };
        h.update(spec, title)
    }

    pub fn zone_repaint_glass_only(&self, host: *mut c_void) -> bool {
        if host.is_null() {
            return false;
        }
        let h = unsafe { &mut *(host as *mut ZoneDCompHost) };
        h.repaint_glass_only()
    }

    #[allow(dead_code)]
    pub fn zone_sync_tracked_position(&self, host: *mut c_void, left_px: i32, top_px: i32) {
        if host.is_null() {
            return;
        }
        let h = unsafe { &mut *(host as *mut ZoneDCompHost) };
        h.sync_tracked_position(left_px, top_px);
    }

    pub fn zone_update_position(
        &self,
        host: *mut c_void,
        left_px: i32,
        top_px: i32,
        refresh_glass: bool,
    ) -> bool {
        if host.is_null() {
            return false;
        }
        let h = unsafe { &mut *(host as *mut ZoneDCompHost) };
        h.update_position(left_px, top_px, refresh_glass)
    }

    pub fn zone_set_visible(&self, host: *mut c_void, visible: bool) -> bool {
        if host.is_null() {
            return false;
        }
        let h = unsafe { &*(host as *const ZoneDCompHost) };
        h.set_visible(visible)
    }

    #[allow(dead_code)]
    pub fn zone_set_spatial_visuals(
        &self,
        host: *mut c_void,
        fold_matrix: Option<windows_numerics::Matrix4x4>,
        pad_x: i32,
        pad_y: i32,
        rim: PrismaticRimParams,
    ) -> bool {
        if host.is_null() {
            return false;
        }
        let h = unsafe { &mut *(host as *mut ZoneDCompHost) };
        h.set_spatial_visuals(fold_matrix, pad_x, pad_y, rim)
    }

    pub fn destroy_zone_host(&self, host: *mut c_void) {
        if !host.is_null() {
            let _ = unsafe { Box::from_raw(host as *mut ZoneDCompHost) };
        }
    }

    pub fn create_dcomp_host(&self, hwnd: HWND) -> *mut c_void {
        if hwnd.is_null() {
            return core::ptr::null_mut();
        }
        match DCompSurfaceHost::create(windows::Win32::Foundation::HWND(hwnd as *mut c_void)) {
            Some(h) => Box::into_raw(Box::new(h)) as *mut c_void,
            None => core::ptr::null_mut(),
        }
    }

    #[allow(dead_code)]
    pub fn dcomp_present_pbgra(
        &self,
        host: *mut c_void,
        pbgra: &[u8],
        width: i32,
        height: i32,
        corner_radius_px: f32,
    ) -> bool {
        if host.is_null() {
            return false;
        }
        let h = unsafe { &mut *(host as *mut DCompSurfaceHost) };
        h.present_pbgra(pbgra, width, height, corner_radius_px)
    }

    #[allow(dead_code)]
    #[allow(clippy::too_many_arguments)]
    pub fn dcomp_present_overlay(
        &self,
        host: *mut c_void,
        backdrop_pbgra: Option<&[u8]>,
        width: i32,
        height: i32,
        corner_radius_px: f32,
        rects: &[OverlayRoundedRect],
        texts: &[OverlayTextRun],
    ) -> bool {
        if host.is_null() {
            return false;
        }
        let h = unsafe { &mut *(host as *mut DCompSurfaceHost) };
        h.present_overlay_scene(backdrop_pbgra, width, height, corner_radius_px, rects, texts)
    }

    pub fn dcomp_present_primitives(
        &self,
        host: *mut c_void,
        width: i32,
        height: i32,
        corner_radius_px: f32,
        primitives: &[OverlayPrimitive<'_>],
    ) -> bool {
        if host.is_null() {
            return false;
        }
        let h = unsafe { &mut *(host as *mut DCompSurfaceHost) };
        h.present_primitives(width, height, corner_radius_px, primitives)
    }

    #[allow(dead_code)]
    pub fn dcomp_set_visual_entrance(
        &self,
        host: *mut c_void,
        scale: f32,
        offset_y_px: f32,
        opacity: f32,
        pivot_x: f32,
        pivot_y: f32,
    ) -> bool {
        if host.is_null() {
            return false;
        }
        let h = unsafe { &mut *(host as *mut DCompSurfaceHost) };
        h.set_visual_entrance(scale, offset_y_px, opacity, pivot_x, pivot_y)
    }

    #[allow(dead_code)]
    pub fn dcomp_reset_visual_entrance(&self, host: *mut c_void) {
        if !host.is_null() {
            let h = unsafe { &mut *(host as *mut DCompSurfaceHost) };
            h.reset_visual_entrance();
        }
    }

    pub fn dcomp_set_spatial_fold_3d(
        &self,
        host: *mut c_void,
        matrix: Option<&windows_numerics::Matrix4x4>,
    ) -> bool {
        if host.is_null() {
            return false;
        }
        let h = unsafe { &mut *(host as *mut DCompSurfaceHost) };
        h.set_spatial_fold_3d(matrix)
    }

    pub fn dcomp_set_spatial_fold_3d_interactive(
        &self,
        host: *mut c_void,
        matrix: Option<&windows_numerics::Matrix4x4>,
        interactive: bool,
    ) -> bool {
        if host.is_null() {
            return false;
        }
        let h = unsafe { &mut *(host as *mut DCompSurfaceHost) };
        h.set_spatial_fold_3d_interactive(matrix, interactive)
    }

    pub fn dcomp_release_surface(&self, host: *mut c_void) {
        if !host.is_null() {
            let h = unsafe { &mut *(host as *mut DCompSurfaceHost) };
            h.release_surface();
        }
    }

    pub fn destroy_dcomp_host(&self, host: *mut c_void) {
        if !host.is_null() {
            let _ = unsafe { Box::from_raw(host as *mut DCompSurfaceHost) };
        }
    }

    pub fn extract_wallpaper_patch(
        &self,
        req_left_px: i32,
        req_top_px: i32,
        req_w: i32,
        req_h: i32,
        out_bgra: &mut [u8],
    ) -> bool {
        extract_patch_from_pipeline(req_left_px, req_top_px, req_w, req_h, out_bgra)
    }

    pub fn extract_blurred_wallpaper_patch(
        &self,
        req_left_px: i32,
        req_top_px: i32,
        req_w: i32,
        req_h: i32,
        out_bgra: &mut [u8],
    ) -> bool {
        extract_blurred_patch_from_pipeline(req_left_px, req_top_px, req_w, req_h, out_bgra)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn extract_wallpaper_patch_border(
        &self,
        req_left_px: i32,
        req_top_px: i32,
        req_w: i32,
        req_h: i32,
        outer_skip: i32,
        inner_margin: i32,
        luma_probe: Option<(i32, i32, i32)>,
        out_bgra: &mut [u8],
    ) -> bool {
        extract_patch_border_from_pipeline(
            req_left_px,
            req_top_px,
            req_w,
            req_h,
            outer_skip,
            inner_margin,
            luma_probe,
            out_bgra,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn extract_blurred_wallpaper_patch_border(
        &self,
        req_left_px: i32,
        req_top_px: i32,
        req_w: i32,
        req_h: i32,
        outer_skip: i32,
        inner_margin: i32,
        out_bgra: &mut [u8],
    ) -> bool {
        extract_blurred_patch_border_from_pipeline(
            req_left_px,
            req_top_px,
            req_w,
            req_h,
            outer_skip,
            inner_margin,
            out_bgra,
        )
    }

    pub fn blur_bgra_3pass_reusable(
        &self,
        src: &[u8],
        dst: &mut [u8],
        width: i32,
        height: i32,
        radius: i32,
        scratch: &mut BlurScratch,
    ) -> bool {
        if width <= 0 || height <= 0 || radius < 0 {
            return false;
        }
        blur_bgra_3pass_with_scratch(
            src,
            dst,
            width as usize,
            height as usize,
            radius as usize,
            scratch,
        )
    }

    pub fn render_refraction(
        &self,
        params: &DpGlassRenderParams,
        body_src: &[u8],
        edge_src: &[u8],
        out_pbgra: &mut [u8],
    ) -> bool {
        render_liquid_glass(params, body_src, edge_src, out_pbgra)
    }

    /// Option A desktop-layer refraction helper: renders true-transparent DComp hardware-passthrough
    /// interior + refractive bezel for non-popup, non-`Frosted` surfaces (e.g. Dock, TopBar capsule),
    /// while keeping popups and `GlassSkin::Frosted` on opaque `render_liquid_glass`.
    pub fn render_passthrough_refraction(
        &self,
        params: &DpGlassRenderParams,
        body_src: &[u8],
        edge_src: &[u8],
        out_pbgra: &mut [u8],
    ) -> bool {
        if use_passthrough_glass(params.is_popup_surface != 0, params.skin_code) {
            render_passthrough_liquid_glass(params, body_src, edge_src, out_pbgra)
        } else {
            render_liquid_glass(params, body_src, edge_src, out_pbgra)
        }
    }

    #[allow(dead_code)]
    #[allow(clippy::too_many_arguments)]
    pub fn render_fresnel_fallback(
        &self,
        out_pbgra: &mut [u8],
        out_w: usize,
        out_h: usize,
        card_x: usize,
        card_y: usize,
        card_w: usize,
        card_h: usize,
        corner_radius: f32,
        skin_code: i32,
        opacity: f32,
    ) {
        render_smoked_fresnel_plate(
            out_pbgra,
            out_w,
            out_h,
            card_x,
            card_y,
            card_w,
            card_h,
            corner_radius,
            GlassSkin::from_code(skin_code),
            opacity,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_fresnel_fallback_with_rim(
        &self,
        out_pbgra: &mut [u8],
        out_w: usize,
        out_h: usize,
        card_x: usize,
        card_y: usize,
        card_w: usize,
        card_h: usize,
        corner_radius: f32,
        skin_code: i32,
        opacity: f32,
        rim: &PrismaticRimParams,
    ) {
        render_smoked_fresnel_plate_with_rim(
            out_pbgra,
            out_w,
            out_h,
            card_x,
            card_y,
            card_w,
            card_h,
            corner_radius,
            GlassSkin::from_code(skin_code),
            opacity,
            rim,
        );
    }

    /// Unified optical glass helper for all resident overlays (Island, Topbar Capsule, Clipboard, QuickSearch).
    /// Renders full dual-source refraction when wallpaper pipeline is warm, or 3D Fresnel smoked glass otherwise.
    #[allow(clippy::too_many_arguments)]
    pub fn render_overlay_glass_plate(
        &self,
        screen_left: i32,
        screen_top: i32,
        w: i32,
        h: i32,
        corner_radius: f32,
        skin_code: i32,
        is_popup: bool,
        out_pbgra: &mut [u8],
    ) -> bool {
        let disabled = PrismaticRimParams::disabled();
        self.render_overlay_glass_plate_with_rim(
            screen_left,
            screen_top,
            w,
            h,
            corner_radius,
            skin_code,
            is_popup,
            &disabled,
            out_pbgra,
        )
    }

    /// Optical glass helper with live 3D spatial Prismatic Rim dispersion.
    #[allow(clippy::too_many_arguments)]
    pub fn render_overlay_glass_plate_with_rim(
        &self,
        screen_left: i32,
        screen_top: i32,
        w: i32,
        h: i32,
        corner_radius: f32,
        skin_code: i32,
        is_popup: bool,
        rim: &PrismaticRimParams,
        out_pbgra: &mut [u8],
    ) -> bool {
        if w <= 0 || h <= 0 || out_pbgra.len() < (w as usize * h as usize * 4) {
            return false;
        }
        // Overlay cards fill (0..w, 0..h) 1:1 matching every caller's D2D controls, resize grip,
        // and hit-test rects with zero double-border inset (Dock keeps its own outer shadow padding).
        let (s_l, s_t, s_r, s_b) = (0i32, 0i32, 0i32, 0i32);
        let card_w = (w - s_l - s_r).max(16);
        let card_h = (h - s_t - s_b).max(16);
        let eff_radius = corner_radius.min((card_w.min(card_h) as f32) * 0.5);
        let pad = 22;
        let src_w = card_w + pad * 2;
        let src_h = card_h + pad * 2;
        let src_bytes = (src_w as usize) * (src_h as usize) * 4;
        if has_pipeline_frame() {
            let rendered = OVERLAY_GLASS_SCRATCH.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return false;
                };
                let (crisp, blur) = &mut *guard;
                if crisp.len() < src_bytes {
                    crisp.resize(src_bytes, 0);
                }
                if blur.len() < src_bytes {
                    blur.resize(src_bytes, 0);
                }
                let crisp_slice = &mut crisp[..src_bytes];
                let blur_slice = &mut blur[..src_bytes];
                let is_passthrough = use_passthrough_glass(is_popup, skin_code);
                let extracted = if is_passthrough {
                    let outer_skip = passthrough_outer_skip_margin(pad);
                    let inner_margin = passthrough_safe_extract_margin(
                        pad,
                        card_w,
                        card_h,
                        eff_radius,
                        skin_code,
                        is_popup,
                    );
                    extract_patch_border_from_pipeline(
                        screen_left + s_l - pad,
                        screen_top + s_t - pad,
                        src_w,
                        src_h,
                        outer_skip,
                        inner_margin,
                        Some((pad, card_w, card_h)),
                        crisp_slice,
                    )
                } else {
                    extract_patch_from_pipeline(
                        screen_left + s_l - pad,
                        screen_top + s_t - pad,
                        src_w,
                        src_h,
                        crisp_slice,
                    )
                };
                if extracted {
                    let got_blur = if is_passthrough {
                        let outer_skip = passthrough_outer_skip_margin(pad);
                        let inner_margin = passthrough_safe_extract_margin(
                            pad,
                            card_w,
                            card_h,
                            eff_radius,
                            skin_code,
                            is_popup,
                        );
                        extract_blurred_patch_border_from_pipeline(
                            screen_left + s_l - pad,
                            screen_top + s_t - pad,
                            src_w,
                            src_h,
                            outer_skip,
                            inner_margin,
                            blur_slice,
                        )
                    } else {
                        extract_blurred_patch_from_pipeline(
                            screen_left + s_l - pad,
                            screen_top + s_t - pad,
                            src_w,
                            src_h,
                            blur_slice,
                        )
                    };
                    let body: &[u8] = if got_blur {
                        blur_slice
                    } else {
                        crisp_slice
                    };
                    let params = DpGlassRenderParams {
                        src_w,
                        src_h,
                        pad,
                        card_w,
                        card_h,
                        s_l,
                        s_t,
                        out_w: w,
                        out_h: h,
                        corner_radius: eff_radius,
                        is_popup_surface: if is_popup { 1 } else { 0 },
                        skin_code,
                    };
                    return if is_passthrough {
                        render_passthrough_liquid_glass_with_rim(
                            &params,
                            body,
                            crisp_slice,
                            out_pbgra,
                            rim,
                        )
                    } else {
                        render_liquid_glass_with_rim(&params, body, crisp_slice, out_pbgra, rim)
                    };
                }
                false
            });
            if rendered {
                return true;
            }
        }
        render_smoked_fresnel_plate_with_rim(
            out_pbgra,
            w as usize,
            h as usize,
            s_l as usize,
            s_t as usize,
            card_w as usize,
            card_h as usize,
            eff_radius,
            GlassSkin::from_code(skin_code),
            if is_popup { 0.62 } else { 0.44 },
            rim,
        );
        true
    }
}

/// Translates every `OverlayPrimitive` in-place by `(dx, dy)` so card-local `(0..w, 0..h)`
/// scenes sit cleanly inside a spatial-fold padded DComp canvas `(0..w+2*pad_x, 0..h+2*pad_y)`.
pub fn offset_overlay_primitives(prims: &mut [OverlayPrimitive<'_>], dx: f32, dy: f32) {
    if dx == 0.0 && dy == 0.0 {
        return;
    }
    for p in prims.iter_mut() {
        match p {
            OverlayPrimitive::Bitmap(b) => {
                b.dst_left += dx;
                b.dst_top += dy;
                b.dst_right += dx;
                b.dst_bottom += dy;
            }
            OverlayPrimitive::RoundedRect(r) => {
                r.left += dx;
                r.top += dy;
                r.right += dx;
                r.bottom += dy;
            }
            OverlayPrimitive::Ellipse(e) => {
                e.cx += dx;
                e.cy += dy;
            }
            OverlayPrimitive::Line(l) => {
                l.x1 += dx;
                l.y1 += dy;
                l.x2 += dx;
                l.y2 += dy;
            }
            OverlayPrimitive::Triangle(t) => {
                t.x0 += dx;
                t.y0 += dy;
                t.x1 += dx;
                t.y1 += dy;
                t.x2 += dx;
                t.y2 += dy;
            }
            OverlayPrimitive::Text(t) => {
                t.left += dx;
                t.top += dy;
                t.right += dx;
                t.bottom += dy;
            }
            OverlayPrimitive::LegibleText(lt) => {
                lt.text.left += dx;
                lt.text.top += dy;
                lt.text.right += dx;
                lt.text.bottom += dy;
            }
            OverlayPrimitive::PrismaticRim(r) => {
                r.x += dx;
                r.y += dy;
            }
            OverlayPrimitive::RadialGlow { cx, cy, .. } => {
                *cx += dx;
                *cy += dy;
            }
            OverlayPrimitive::PushClip {
                left,
                top,
                right,
                bottom,
            } => {
                *left += dx;
                *top += dy;
                *right += dx;
                *bottom += dy;
            }
            OverlayPrimitive::PopClip => {}
        }
    }
}

/// Fast ~32-sample perimeter/interior luminance probe (`0.0..=1.0`, fallback `0.38`) over a
/// premultiplied BGRA backdrop buffer so the 2× Direct2D analytic vector Prismatic Rim couples
/// naturally to the real live wallpaper brightness underneath the card.
pub fn estimate_backdrop_luma_norm(pbgra: &[u8], w: i32, h: i32) -> f32 {
    if w <= 2 || h <= 2 || pbgra.len() < (w as usize) * (h as usize) * 4 {
        return 0.38;
    }
    let wf = w as f32;
    let hf = h as f32;
    let mut sum_straight = 0.0f32;
    let mut straight_count = 0u32;
    let mut sum_premul = 0.0f32;
    let mut sum_alpha = 0.0f32;
    let mut total_count = 0u32;

    let mut sample_at = |fx: f32, fy: f32| {
        let px = (fx.clamp(0.0, wf - 1.0)) as usize;
        let py = (fy.clamp(0.0, hf - 1.0)) as usize;
        let idx = (py * w as usize + px) * 4;
        if idx + 3 < pbgra.len() {
            let a = pbgra[idx + 3];
            let a_norm = a as f32 * (1.0 / 255.0);
            let b_pm = pbgra[idx] as f32 * (1.0 / 255.0);
            let g_pm = pbgra[idx + 1] as f32 * (1.0 / 255.0);
            let r_pm = pbgra[idx + 2] as f32 * (1.0 / 255.0);
            sum_premul += 0.2126 * r_pm + 0.7152 * g_pm + 0.0722 * b_pm;
            sum_alpha += a_norm;
            total_count += 1;
            if a > 24 {
                let inv_a = 1.0 / (a as f32);
                let b = (pbgra[idx] as f32 * inv_a).clamp(0.0, 1.0);
                let g = (pbgra[idx + 1] as f32 * inv_a).clamp(0.0, 1.0);
                let r = (pbgra[idx + 2] as f32 * inv_a).clamp(0.0, 1.0);
                sum_straight += 0.2126 * r + 0.7152 * g + 0.0722 * b;
                straight_count += 1;
            }
        }
    };

    // 24 samples near perimeter (6 per edge, inset 8% so we stay inside rounded corners)
    let inset_x = (wf * 0.08).clamp(2.0, (wf - 2.0) * 0.45);
    let inset_y = (hf * 0.08).clamp(2.0, (hf - 2.0) * 0.45);
    for i in 0..6 {
        let t = (i as f32 + 0.5) / 6.0;
        let x = inset_x + t * (wf - inset_x * 2.0);
        let y = inset_y + t * (hf - inset_y * 2.0);
        sample_at(x, inset_y);
        sample_at(x, hf - 1.0 - inset_y);
        sample_at(inset_x, y);
        sample_at(wf - 1.0 - inset_x, y);
    }
    // 8 interior samples (4×2 grid)
    for row in 0..2 {
        let y = hf * (0.33 + 0.34 * row as f32);
        for col in 0..4 {
            let x = wf * (0.20 + 0.20 * col as f32);
            sample_at(x, y);
        }
    }

    if total_count == 0 {
        return 0.38;
    }
    let avg_alpha = (sum_alpha / total_count as f32).clamp(0.0, 1.0);
    if avg_alpha <= 1e-4 {
        return 0.38;
    }
    let avg_premul = (sum_premul / total_count as f32).clamp(0.0, 1.0);
    if avg_alpha < 0.80 {
        let wp_luma = if has_pipeline_frame() {
            let pw = w.min(192);
            let ph = h.min(192);
            OVERLAY_GLASS_SCRATCH
                .with(|cell| {
                    let Ok(mut guard) = cell.try_borrow_mut() else {
                        return None;
                    };
                    let (crisp, _) = &mut *guard;
                    let needed = (pw as usize) * (ph as usize) * 4;
                    if crisp.len() < needed {
                        crisp.resize(needed, 0);
                    }
                    if extract_patch_from_pipeline(0, 0, pw, ph, &mut crisp[..needed]) {
                        Some(sample_backdrop_region_luma(
                            &crisp[..needed],
                            pw,
                            ph,
                            0,
                            0,
                            pw,
                            ph,
                        ))
                    } else {
                        None
                    }
                })
                .unwrap_or(0.25)
        } else {
            0.25
        };
        return (avg_premul + wp_luma * (1.0 - avg_alpha)).clamp(0.0, 1.0);
    }

    if straight_count == 0 {
        0.38
    } else {
        (sum_straight / straight_count as f32).clamp(0.0, 1.0)
    }
}

/// Captured live-screen backdrop patch (crisp + pre-blurred BGRA) for transient topmost overlays
/// (e.g. Dynamic Island Alert capsule) so glass refracts the real application window behind it
/// across all morph animation frames with zero per-frame BitBlt or blur recomputation.
#[allow(dead_code)]
pub struct LiveScreenBackdropPatch {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
    pub crisp_bgra: Vec<u8>,
    pub blur_bgra: Vec<u8>,
}

/// Estimates average perceived luminance `[0.0, 255.0]` of the interior of a PBGRA glass plate
/// using a fast subsampled grid (<0.01ms) for adaptive dark/light foreground ink contrast.
#[allow(dead_code)]
pub fn estimate_backdrop_luma(pbgra: &[u8], w: i32, h: i32) -> f32 {
    if w <= 4 || h <= 4 || pbgra.len() < (w as usize * h as usize * 4) {
        return 64.0;
    }
    let x0 = (w / 6).max(1);
    let x1 = (w - x0).max(x0 + 1);
    let y0 = (h / 5).max(1);
    let y1 = (h - y0).max(y0 + 1);
    let step_x = ((x1 - x0) / 12).max(1);
    let step_y = ((y1 - y0) / 6).max(1);
    let mut sum = 0.0f64;
    let mut count = 0u32;
    let mut y = y0;
    while y < y1 {
        let row = (y as usize) * (w as usize) * 4;
        let mut x = x0;
        while x < x1 {
            let idx = row + (x as usize) * 4;
            let a = pbgra[idx + 3] as f32;
            if a > 32.0 {
                // Un-premultiply approximate channel intensity
                let inv_a = 255.0 / a;
                let b = (pbgra[idx] as f32 * inv_a).min(255.0);
                let g = (pbgra[idx + 1] as f32 * inv_a).min(255.0);
                let r = (pbgra[idx + 2] as f32 * inv_a).min(255.0);
                sum += (0.299 * r + 0.587 * g + 0.114 * b) as f64;
                count += 1;
            }
            x += step_x;
        }
        y += step_y;
    }
    if count == 0 {
        64.0
    } else {
        (sum / count as f64) as f32
    }
}

/// Samples Rec.709 perceived luminance (`0.0..=1.0`, fallback `0.25`) inside `[rx..rx+rw, ry..ry+rh]`
/// of a premultiplied BGRA buffer using a fast 2–4px strided grid (<0.01ms).
pub fn sample_backdrop_region_luma(
    pbgra: &[u8],
    buf_w: i32,
    buf_h: i32,
    rx: i32,
    ry: i32,
    rw: i32,
    rh: i32,
) -> f32 {
    if buf_w <= 0
        || buf_h <= 0
        || rw <= 0
        || rh <= 0
        || pbgra.len() < (buf_w as usize).saturating_mul(buf_h as usize).saturating_mul(4)
    {
        return 0.25;
    }
    let x0 = rx.clamp(0, buf_w);
    let y0 = ry.clamp(0, buf_h);
    let x1 = rx.saturating_add(rw).clamp(x0, buf_w);
    let y1 = ry.saturating_add(rh).clamp(y0, buf_h);
    let reg_w = x1 - x0;
    let reg_h = y1 - y0;
    if reg_w <= 0 || reg_h <= 0 {
        return 0.25;
    }
    let step_x = if reg_w <= 4 { 1 } else { (reg_w / 16).clamp(2, 4) };
    let step_y = if reg_h <= 4 { 1 } else { (reg_h / 16).clamp(2, 4) };
    let mut sum = 0.0f64;
    let mut count = 0u32;
    let mut y = y0;
    while y < y1 {
        let row = (y as usize) * (buf_w as usize) * 4;
        let mut x = x0;
        while x < x1 {
            let idx = row + (x as usize) * 4;
            let a = pbgra[idx + 3];
            if a > 16 {
                let inv_a = 1.0 / (a as f32);
                let b = (pbgra[idx] as f32 * inv_a).clamp(0.0, 1.0);
                let g = (pbgra[idx + 1] as f32 * inv_a).clamp(0.0, 1.0);
                let r = (pbgra[idx + 2] as f32 * inv_a).clamp(0.0, 1.0);
                sum += (0.2126 * r + 0.7152 * g + 0.0722 * b) as f64;
                count += 1;
            }
            x += step_x;
        }
        y += step_y;
    }
    if count == 0 {
        0.25
    } else {
        (sum / count as f64).clamp(0.0, 1.0) as f32
    }
}

/// Samples the physically composited perceived luminance (`0.0..=1.0`) for an overlay glass plate:
/// - For opaque glass (`alpha >= 0.80`, e.g. Frosted / Popup / Control Center / Alert), samples
///   `pbgra` directly via [`sample_backdrop_region_luma`].
/// - For transparent passthrough glass (`alpha < 0.80`, e.g. Liquid / Crystal / Aurora / Obsidian),
///   composites `glass_premul_luma + wallpaper_luma * (1.0 - glass_alpha)` against the live wallpaper
///   pipeline patch so transparent crystal/liquid cards adapt accurately to both dark and bright wallpapers.
#[allow(dead_code, clippy::too_many_arguments)]
pub fn sample_effective_surface_luma(
    pbgra: &[u8],
    buf_w: i32,
    buf_h: i32,
    screen_x: i32,
    screen_y: i32,
    rx: i32,
    ry: i32,
    rw: i32,
    rh: i32,
) -> f32 {
    if buf_w <= 0
        || buf_h <= 0
        || rw <= 0
        || rh <= 0
        || pbgra.len() < (buf_w as usize).saturating_mul(buf_h as usize).saturating_mul(4)
    {
        return 0.25;
    }
    let x0 = rx.clamp(0, buf_w);
    let y0 = ry.clamp(0, buf_h);
    let x1 = rx.saturating_add(rw).clamp(x0, buf_w);
    let y1 = ry.saturating_add(rh).clamp(y0, buf_h);
    let reg_w = x1 - x0;
    let reg_h = y1 - y0;
    if reg_w <= 0 || reg_h <= 0 {
        return 0.25;
    }
    let step_x = if reg_w <= 4 { 1 } else { (reg_w / 16).clamp(2, 4) };
    let step_y = if reg_h <= 4 { 1 } else { (reg_h / 16).clamp(2, 4) };
    let mut sum_premul = 0.0f64;
    let mut sum_alpha = 0.0f64;
    let mut count = 0u32;
    let mut y = y0;
    while y < y1 {
        let row = (y as usize) * (buf_w as usize) * 4;
        let mut x = x0;
        while x < x1 {
            let idx = row + (x as usize) * 4;
            let a = pbgra[idx + 3] as f32 * (1.0 / 255.0);
            let b = pbgra[idx] as f32 * (1.0 / 255.0);
            let g = pbgra[idx + 1] as f32 * (1.0 / 255.0);
            let r = pbgra[idx + 2] as f32 * (1.0 / 255.0);
            sum_premul += (0.2126 * r + 0.7152 * g + 0.0722 * b) as f64;
            sum_alpha += a as f64;
            count += 1;
            x += step_x;
        }
        y += step_y;
    }
    if count == 0 {
        return 0.25;
    }
    let avg_alpha = (sum_alpha / count as f64).clamp(0.0, 1.0) as f32;
    let avg_premul = (sum_premul / count as f64).clamp(0.0, 1.0) as f32;
    if avg_alpha >= 0.80 || !has_pipeline_frame() {
        return sample_backdrop_region_luma(pbgra, buf_w, buf_h, rx, ry, rw, rh);
    }

    // Sample centered wallpaper patch behind the transparent glass region (capped to <=192×192)
    let pw = reg_w.min(192);
    let ph = reg_h.min(192);
    let px = screen_x + x0 + (reg_w - pw) / 2;
    let py = screen_y + y0 + (reg_h - ph) / 2;
    let wp_luma = OVERLAY_GLASS_SCRATCH.with(|cell| {
        let Ok(mut guard) = cell.try_borrow_mut() else {
            return None;
        };
        let (crisp, _) = &mut *guard;
        let needed = (pw as usize) * (ph as usize) * 4;
        if crisp.len() < needed {
            crisp.resize(needed, 0);
        }
        if extract_patch_from_pipeline(px, py, pw, ph, &mut crisp[..needed]) {
            Some(sample_backdrop_region_luma(&crisp[..needed], pw, ph, 0, 0, pw, ph))
        } else {
            None
        }
    });
    if let Some(wp) = wp_luma {
        (avg_premul + wp * (1.0 - avg_alpha)).clamp(0.0, 1.0)
    } else {
        sample_backdrop_region_luma(pbgra, buf_w, buf_h, rx, ry, rw, rh)
    }
}

/// Adaptive foreground text palette paired with a crisp contrast shadow/halo derived from the
/// real rendered glass + wallpaper luminance underneath.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdaptiveTextPalette {
    pub primary: u32,
    pub secondary: u32,
    pub muted: u32,
    pub shadow: u32,
    pub is_light_bg: bool,
}

#[allow(dead_code)]
impl AdaptiveTextPalette {
    #[inline]
    pub fn subtle_pill_fill(self) -> u32 {
        if self.is_light_bg {
            0x180F_172A
        } else {
            0x22FF_FFFF
        }
    }

    #[inline]
    pub fn subtle_pill_hover_fill(self) -> u32 {
        if self.is_light_bg {
            0x2C0F_172A
        } else {
            0x38FF_FFFF
        }
    }

    #[inline]
    pub fn subtle_pill_border(self) -> u32 {
        if self.is_light_bg {
            0x320F_172A
        } else {
            0x2AFF_FFFF
        }
    }

    #[inline]
    pub fn accent_sub_text(self) -> u32 {
        if self.is_light_bg {
            0xFF1D_4ED8
        } else {
            0xFFDB_EAFE
        }
    }
}

/// Selects high-contrast foreground text + shadow/halo colors for a given local luminance `[0, 1]`.
/// - Bright backgrounds (`luma >= 0.56`): deep charcoal ink + soft white halo
/// - Dark / mixed backgrounds (`luma < 0.56`): crisp pure white ink + dark contrast drop shadow
#[allow(dead_code)]
pub fn adaptive_text_palette_for_luma(luma: f32) -> AdaptiveTextPalette {
    let clean = if luma.is_finite() {
        luma.clamp(0.0, 1.0)
    } else {
        0.25
    };
    if clean >= 0.56 {
        AdaptiveTextPalette {
            primary: 0xFA0B_1220,
            secondary: 0xE01E_293B,
            muted: 0xC433_4155,
            shadow: 0xCCFF_FFFF,
            is_light_bg: true,
        }
    } else {
        AdaptiveTextPalette {
            primary: 0xFCFF_FFFF,
            secondary: 0xE8F1_F5F9,
            muted: 0xC8D8_E4F2,
            shadow: 0xCC04_0812,
            is_light_bg: false,
        }
    }
}

/// Unified high-contrast white ink + soft GPU shadow tokens for transparent desktop glass layers.
#[allow(dead_code)]
pub const DESKTOP_TEXT_PRIMARY: u32 = 0xFCFF_FFFF;
#[allow(dead_code)]
pub const DESKTOP_TEXT_SECONDARY: u32 = 0xEBEE_F4FC;
#[allow(dead_code)]
pub const DESKTOP_TEXT_MUTED: u32 = 0xCFD8_E4F2;
#[allow(dead_code)]
pub const DESKTOP_TEXT_SHADOW: u32 = 0xE202_0612;

/// Pushes crisp typography backed by a single true-GPU Gaussian shadow primitive (eliminating
/// multi-offset text cloning ghosting) when `shadow_argb` is non-transparent.
pub fn push_legible_text<'a>(
    prims: &mut Vec<OverlayPrimitive<'a>>,
    text: OverlayRichText,
    shadow_argb: u32,
    dpi: f32,
) {
    if (shadow_argb >> 24) == 0 || text.text.is_empty() {
        prims.push(OverlayPrimitive::Text(text));
        return;
    }
    let safe_dpi = if dpi.is_finite() { dpi.max(0.75) } else { 1.0 };
    prims.push(OverlayPrimitive::LegibleText(OverlayLegibleText {
        text,
        shadow_argb,
        shadow_blur_px: 1.65 * safe_dpi,
        shadow_offset_y: 0.65 * safe_dpi,
    }));
}

/// Convenience helper for desktop transparent glass layers using the unified crisp-white +
/// GPU Gaussian drop-shadow token (`DESKTOP_TEXT_SHADOW`).
#[allow(dead_code)]
pub fn push_desktop_glass_text<'a>(
    prims: &mut Vec<OverlayPrimitive<'a>>,
    text: OverlayRichText,
    dpi: f32,
) {
    push_legible_text(prims, text, DESKTOP_TEXT_SHADOW, dpi);
}

/// Resolves the unified desktop outer corner radius in physical pixels.
/// Strictly returns `0.0` when `cfg_radius <= 0` so square-corner mode stays razor-sharp.
#[allow(dead_code)]
#[inline]
pub fn resolve_unified_outer_radius_px(
    cfg_radius: i32,
    dpi: f32,
    width: f32,
    height: f32,
) -> f32 {
    if cfg_radius <= 0 {
        return 0.0;
    }
    let safe_dpi = if dpi.is_finite() && dpi > 0.0 { dpi } else { 1.0 };
    let max_r = (width.min(height) * 0.5).max(0.0);
    (cfg_radius as f32 * safe_dpi).min(max_r)
}

/// Resolves concentric inner corner radius (`outer - inset`) for nested cards, pills, and tiles.
/// Strictly returns `0.0` when `outer_radius_px <= 0.01`.
#[allow(dead_code)]
#[inline]
pub fn resolve_concentric_inner_radius_px(
    outer_radius_px: f32,
    inset_px: f32,
    inner_w: f32,
    inner_h: f32,
) -> f32 {
    if !outer_radius_px.is_finite() || outer_radius_px <= 0.01 {
        return 0.0;
    }
    let max_r = (inner_w.min(inner_h) * 0.5).max(0.0);
    (outer_radius_px - inset_px).max(2.0).min(max_r)
}

/// Adapts ring-gauge primitives appended by `providers::append_ring_gauge_primitives` starting at
/// `start_idx` so labels, percentages, and ring tracks stay crisp on both light and dark glass.
pub fn adapt_ring_gauge_texts(
    prims: &mut Vec<OverlayPrimitive<'_>>,
    start_idx: usize,
    palette: AdaptiveTextPalette,
    dpi: f32,
) {
    if start_idx >= prims.len() {
        return;
    }
    let tail: Vec<OverlayPrimitive<'_>> = prims.drain(start_idx..).collect();
    for prim in tail {
        match prim {
            OverlayPrimitive::Text(mut t) => {
                if t.color_argb == 0xFFFF_FFFF {
                    t.color_argb = palette.primary;
                } else if t.color_argb == 0xCDE2_E8F0 {
                    t.color_argb = palette.secondary;
                }
                push_legible_text(prims, t, palette.shadow, dpi);
            }
            OverlayPrimitive::Ellipse(mut e) => {
                if palette.is_light_bg && e.border_argb == 0x22FF_FFFF {
                    e.border_argb = 0x2A0F_172A;
                }
                prims.push(OverlayPrimitive::Ellipse(e));
            }
            other => prims.push(other),
        }
    }
}

/// Captures the **actual live screen pixels** (including active application windows) directly
/// behind a transient topmost popup BEFORE it is shown, then runs 3-pass SIMD blur + dual-source
/// Snell's Law Liquid Glass refraction into `out_pbgra`.
#[allow(dead_code, clippy::too_many_arguments)]
impl NativeGlassLib {
    /// Captures a live composited screen patch `(left, top, width, height)` while excluding
    /// `exclude_hwnd` via `WDA_EXCLUDEFROMCAPTURE` + `DwmFlush()` so the overlay never captures
    /// itself (even when already visible on desktop or replacing an active topmost alert).
    pub fn capture_live_screen_backdrop(
        &self,
        exclude_hwnd: HWND,
        left: i32,
        top: i32,
        width: i32,
        height: i32,
        frost_radius: i32,
    ) -> Option<LiveScreenBackdropPatch> {
        use windows_sys::Win32::Graphics::Dwm::DwmFlush;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            IsWindowVisible, SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WDA_NONE,
        };

        if width <= 0 || height <= 0 {
            return None;
        }
        let bytes = (width as usize).checked_mul(height as usize)?.checked_mul(4)?;
        let mut crisp_bgra = vec![0u8; bytes];

        let mut excluded = false;
        unsafe {
            if !exclude_hwnd.is_null() && IsWindowVisible(exclude_hwnd) != 0 {
                if SetWindowDisplayAffinity(exclude_hwnd, WDA_EXCLUDEFROMCAPTURE) != 0 {
                    excluded = true;
                    let _ = DwmFlush();
                }
            }
        }
        let captured = capture_live_screen_patch_bgra(left, top, width, height, &mut crisp_bgra);
        if excluded {
            unsafe {
                let _ = SetWindowDisplayAffinity(exclude_hwnd, WDA_NONE);
            }
        }
        if !captured {
            return None;
        }

        let mut blur_bgra = vec![0u8; bytes];
        let blurred_ok = OVERLAY_BLUR_SCRATCH.with(|bcell| {
            let Ok(mut bscratch) = bcell.try_borrow_mut() else {
                return false;
            };
            blur_bgra_3pass_with_scratch(
                &crisp_bgra,
                &mut blur_bgra,
                width as usize,
                height as usize,
                frost_radius.max(0) as usize,
                &mut bscratch,
            )
        });
        if !blurred_ok {
            blur_bgra.copy_from_slice(&crisp_bgra);
        }

        Some(LiveScreenBackdropPatch {
            left,
            top,
            width,
            height,
            crisp_bgra,
            blur_bgra,
        })
    }

    /// Renders a Liquid Glass plate at `(screen_left, screen_top, w, h)` from a pre-captured
    /// `LiveScreenBackdropPatch` (zero BitBlt and zero blur during morph animation frames).
    #[allow(clippy::too_many_arguments)]
    pub fn render_glass_from_backdrop_patch(
        &self,
        patch: &LiveScreenBackdropPatch,
        screen_left: i32,
        screen_top: i32,
        w: i32,
        h: i32,
        corner_radius: f32,
        skin_code: i32,
        is_popup: bool,
        out_pbgra: &mut [u8],
    ) -> bool {
        if w <= 0 || h <= 0 || out_pbgra.len() < (w as usize * h as usize * 4) {
            return false;
        }
        let card_w = w.max(16);
        let card_h = h.max(16);
        let eff_radius = corner_radius.clamp(0.0, (card_w.min(card_h) as f32) * 0.5);
        let pad = 22;
        let src_w = card_w + pad * 2;
        let src_h = card_h + pad * 2;
        let src_bytes = (src_w as usize) * (src_h as usize) * 4;
        OVERLAY_GLASS_SCRATCH.with(|cell| {
            let Ok(mut guard) = cell.try_borrow_mut() else {
                return false;
            };
            let (crisp, blur) = &mut *guard;
            if crisp.len() < src_bytes {
                crisp.resize(src_bytes, 0);
            }
            if blur.len() < src_bytes {
                blur.resize(src_bytes, 0);
            }
            let crisp_slice = &mut crisp[..src_bytes];
            let blur_slice = &mut blur[..src_bytes];
            let req_l = screen_left - pad;
            let req_t = screen_top - pad;
            if !blit_clamped_patch_bgra(
                &patch.crisp_bgra,
                patch.left,
                patch.top,
                patch.width,
                patch.height,
                req_l,
                req_t,
                src_w,
                src_h,
                crisp_slice,
            ) {
                return false;
            }
            let got_blur = blit_clamped_patch_bgra(
                &patch.blur_bgra,
                patch.left,
                patch.top,
                patch.width,
                patch.height,
                req_l,
                req_t,
                src_w,
                src_h,
                blur_slice,
            );
            let body: &[u8] = if got_blur { blur_slice } else { crisp_slice };
            let params = DpGlassRenderParams {
                src_w,
                src_h,
                pad,
                card_w,
                card_h,
                s_l: 0,
                s_t: 0,
                out_w: w,
                out_h: h,
                corner_radius: eff_radius,
                is_popup_surface: if is_popup { 1 } else { 0 },
                skin_code,
            };
            if use_passthrough_glass(is_popup, skin_code) {
                render_passthrough_liquid_glass(&params, body, crisp_slice, out_pbgra)
            } else {
                render_liquid_glass(&params, body, crisp_slice, out_pbgra)
            }
        })
    }
}

impl NativeGlassLib {
    /// Captures the **actual live screen pixels** (including active application windows) directly
    /// behind a transient topmost popup BEFORE it is shown, then runs 3-pass SIMD blur + dual-source
    /// Snell's Law Liquid Glass refraction into `out_pbgra`.
    #[allow(clippy::too_many_arguments)]
    pub fn render_live_screen_glass_plate(
        &self,
        win_left: i32,
        win_top: i32,
        out_w: i32,
        out_h: i32,
        s_l: i32,
        s_t: i32,
        card_w: i32,
        card_h: i32,
        corner_radius: f32,
        frost_radius: i32,
        skin_code: i32,
        is_popup: bool,
        out_pbgra: &mut [u8],
    ) -> bool {
        if out_w <= 0
            || out_h <= 0
            || card_w < 16
            || card_h < 16
            || s_l < 0
            || s_t < 0
            || s_l + card_w > out_w
            || s_t + card_h > out_h
            || out_pbgra.len() < (out_w as usize * out_h as usize * 4)
        {
            return false;
        }
        let pad = 24;
        let src_w = card_w + pad * 2;
        let src_h = card_h + pad * 2;
        let src_bytes = (src_w as usize) * (src_h as usize) * 4;
        let eff_radius = corner_radius.clamp(0.0, (card_w.min(card_h) as f32) * 0.5);
        OVERLAY_GLASS_SCRATCH.with(|cell| {
            let Ok(mut guard) = cell.try_borrow_mut() else {
                return false;
            };
            let (crisp, blur) = &mut *guard;
            if crisp.len() < src_bytes {
                crisp.resize(src_bytes, 0);
            }
            if blur.len() < src_bytes {
                blur.resize(src_bytes, 0);
            }
            let crisp_slice = &mut crisp[..src_bytes];
            let blur_slice = &mut blur[..src_bytes];
            if !capture_live_screen_patch_bgra(
                win_left + s_l - pad,
                win_top + s_t - pad,
                src_w,
                src_h,
                crisp_slice,
            ) {
                return false;
            }
            let blurred_ok = OVERLAY_BLUR_SCRATCH.with(|bcell| {
                let Ok(mut bscratch) = bcell.try_borrow_mut() else {
                    return false;
                };
                blur_bgra_3pass_with_scratch(
                    crisp_slice,
                    blur_slice,
                    src_w as usize,
                    src_h as usize,
                    frost_radius.max(0) as usize,
                    &mut bscratch,
                )
            });
            let body: &[u8] = if blurred_ok { blur_slice } else { crisp_slice };
            let params = DpGlassRenderParams {
                src_w,
                src_h,
                pad,
                card_w,
                card_h,
                s_l,
                s_t,
                out_w,
                out_h,
                corner_radius: eff_radius,
                is_popup_surface: if is_popup { 1 } else { 0 },
                skin_code,
            };
            if use_passthrough_glass(is_popup, skin_code) {
                render_passthrough_liquid_glass(&params, body, crisp_slice, out_pbgra)
            } else {
                render_liquid_glass(&params, body, crisp_slice, out_pbgra)
            }
        })
    }

    #[allow(dead_code)]
    pub fn balance_icon(&self, pbgra: &[u8], w: usize, h: usize) -> (Vec<u8>, [u8; 3]) {
        balance_icon_pbgra(pbgra, w, h)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn paint_icon_glow(
        &self,
        canvas: &mut [u8],
        cw: usize,
        ch: usize,
        center_x: f32,
        glass_bottom_y: f32,
        rx: f32,
        ry: f32,
        glow_bgr: [u8; 3],
        strength: f32,
    ) {
        paint_icon_glass_glow(canvas, cw, ch, center_x, glass_bottom_y, rx, ry, glow_bgr, strength);
    }

    pub fn release_and_trim(&self) {
        self.shutdown_live_wgc();
        release_capture_pipeline();
        trim_overlay_glass_scratch();
        dcomp_trim_fg_caches_all();
        trim_shared_graphics();
    }

    /// Clears live wallpaper submission metadata (`NATIVE_SUBMITTED`) and cached SHM state
    /// (`CACHED_LIVE_WP_SHM`, `LAST_SHM_SEQ`, `LAST_SHM_PID`) so stale live frames cannot
    /// overwrite or freeze glass after stopping a live wallpaper.
    pub fn reset_live_wallpaper_source(&self) {
        glass_reset_live_wallpaper_source();
    }

    /// Flush D2D/D3D11, trim rebuildable pipeline scratch buffers (`local_buf`/`down_scratch`/
    /// `blur_scratch` without touching `crisp_bgra`/`blur_bgra`), and invoke `IDXGIDevice3::Trim()`.
    pub fn trim_graphics_idle(&self) {
        trim_overlay_glass_scratch();
        glass_trim_pipeline_idle();
        trim_shared_graphics();
    }

    /// Safely releases all idle offscreen DComp foreground caches (`fg_cache_bmp`) without
    /// touching any presented `self.surface` (zero white flash, zero latency).
    pub fn trim_dcomp_fg_caches_all(&self) {
        dcomp_trim_fg_caches_all();
    }

    /// Paint unified pure-Rust Liquid Glass backdrop directly onto a Win32 HDC
    /// (with true dual-source optical refraction when wallpaper is warm, or 3D Fresnel smoked glass).
    #[allow(dead_code)]
    #[allow(clippy::too_many_arguments)]
    pub fn paint_glass_backdrop_to_hdc(
        &self,
        hdc: windows_sys::Win32::Graphics::Gdi::HDC,
        screen_left: i32,
        screen_top: i32,
        w: i32,
        h: i32,
        corner_radius: f32,
        skin_code: i32,
        is_popup: bool,
    ) -> bool {
        if hdc.is_null() || w <= 0 || h <= 0 {
            return false;
        }
        let mut pbgra = vec![0u8; (w as usize) * (h as usize) * 4];
        if !self.render_overlay_glass_plate(
            screen_left,
            screen_top,
            w,
            h,
            corner_radius,
            skin_code,
            is_popup,
            &mut pbgra,
        ) {
            return false;
        }
        let bmi = windows_sys::Win32::Graphics::Gdi::BITMAPINFO {
            bmiHeader: windows_sys::Win32::Graphics::Gdi::BITMAPINFOHEADER {
                biSize: core::mem::size_of::<windows_sys::Win32::Graphics::Gdi::BITMAPINFOHEADER>()
                    as u32,
                biWidth: w,
                biHeight: -h, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: windows_sys::Win32::Graphics::Gdi::BI_RGB,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            bmiColors: [windows_sys::Win32::Graphics::Gdi::RGBQUAD {
                rgbBlue: 0,
                rgbGreen: 0,
                rgbRed: 0,
                rgbReserved: 0,
            }],
        };
        unsafe {
            windows_sys::Win32::Graphics::Gdi::SetDIBitsToDevice(
                hdc,
                0,
                0,
                w as u32,
                h as u32,
                0,
                0,
                0,
                h as u32,
                pbgra.as_ptr() as *const _,
                &bmi,
                windows_sys::Win32::Graphics::Gdi::DIB_RGB_COLORS,
            ) > 0
        }
    }
}

impl Drop for NativeGlassLib {
    fn drop(&mut self) {
        self.shutdown_live_wgc();
        dcomp_trim_fg_caches_all();
        trim_shared_graphics();
    }
}

/// Hardware-composited popup entrance animation helper driven by DirectComposition visual
/// transforms (`cubic_ease_out`: `1.0 - (1.0 - t)^3`) with zero per-frame pixel redraws
/// and automatic identity/effect detachment on completion for 0% idle overhead.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy)]
pub struct PopupEntranceAnim {
    initial_scale: f32,
    initial_offset_y: f32,
    duration_ms: u32,
    start_ms: u64,
    active: bool,
}

#[allow(dead_code)]
impl PopupEntranceAnim {
    pub fn new(initial_scale: f32, initial_offset_y: f32, duration_ms: u32) -> Self {
        Self {
            initial_scale,
            initial_offset_y,
            duration_ms,
            start_ms: 0,
            active: false,
        }
    }

    pub fn popup_default() -> Self {
        Self::new(0.955, 8.0, 140)
    }

    pub fn begin(&mut self, now_ms: u64) {
        self.start_ms = now_ms;
        self.active = self.duration_ms > 0;
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Samples `(scale, offset_y, opacity, still_running)` at `now_ms`.
    /// When finished or inactive, sets `active = false` and returns `(1.0, 0.0, 1.0, false)`.
    pub fn sample(&mut self, now_ms: u64) -> (f32, f32, f32, bool) {
        if !self.active {
            return (1.0, 0.0, 1.0, false);
        }
        let elapsed = now_ms.saturating_sub(self.start_ms);
        if self.duration_ms == 0 || elapsed >= self.duration_ms as u64 {
            self.active = false;
            return (1.0, 0.0, 1.0, false);
        }
        let t = (elapsed as f32 / self.duration_ms as f32).clamp(0.0, 1.0);
        let ease = 1.0 - (1.0 - t).powi(3);
        let scale = self.initial_scale + (1.0 - self.initial_scale) * ease;
        let offset_y = self.initial_offset_y * (1.0 - ease);
        let opacity = ease;
        (scale, offset_y, opacity, true)
    }

    /// Pushes the initial entrance state before `ShowWindow` to eliminate any 1-frame flash.
    pub fn apply_start(&self, host: &mut DCompSurfaceHost, pivot_x: f32, pivot_y: f32) {
        let _ = host.set_visual_entrance(
            self.initial_scale,
            self.initial_offset_y,
            0.0,
            pivot_x,
            pivot_y,
        );
    }

    /// Steps the DirectComposition visual transform at `now_ms`.
    /// Returns `true` while running; guarantees identity reset and returns `false` on completion
    /// so the owning popup can stop its timer (0% idle CPU).
    pub fn step_host(
        &mut self,
        host: &mut DCompSurfaceHost,
        now_ms: u64,
        pivot_x: f32,
        pivot_y: f32,
    ) -> bool {
        if !self.active {
            return false;
        }
        let (scale, offset_y, opacity, running) = self.sample(now_ms);
        if running {
            let _ = host.set_visual_entrance(scale, offset_y, opacity, pivot_x, pivot_y);
            true
        } else {
            host.reset_visual_entrance();
            false
        }
    }

    /// Cancels the animation and immediately restores the DirectComposition visual to identity.
    pub fn cancel(&mut self, host: &mut DCompSurfaceHost) {
        self.active = false;
        host.reset_visual_entrance();
    }

    /// Convenience wrapper for popups holding an opaque `dcomp_host: *mut c_void`.
    pub fn apply_start_raw(&self, host: *mut c_void, pivot_x: f32, pivot_y: f32) {
        if !host.is_null() {
            let h = unsafe { &mut *(host as *mut DCompSurfaceHost) };
            self.apply_start(h, pivot_x, pivot_y);
        }
    }

    /// Convenience wrapper for popups holding an opaque `dcomp_host: *mut c_void`.
    pub fn step_host_raw(
        &mut self,
        host: *mut c_void,
        now_ms: u64,
        pivot_x: f32,
        pivot_y: f32,
    ) -> bool {
        if host.is_null() {
            self.active = false;
            return false;
        }
        let h = unsafe { &mut *(host as *mut DCompSurfaceHost) };
        self.step_host(h, now_ms, pivot_x, pivot_y)
    }

    /// Convenience wrapper for popups holding an opaque `dcomp_host: *mut c_void`.
    pub fn cancel_raw(&mut self, host: *mut c_void) {
        self.active = false;
        if !host.is_null() {
            let h = unsafe { &mut *(host as *mut DCompSurfaceHost) };
            h.reset_visual_entrance();
        }
    }
}

/// Captured live foreground screen pixels (`BGRA`, opaque alpha) + perceived luminance
/// for transient topmost popups so optical glass refracts the real window behind them.
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct LivePopupBackdrop {
    pub bgra: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub luma: u8,
}

/// Captures the live composited screen rect `(screen_x, screen_y, width, height)` and computes
/// its perceived luminance `[0, 255]`. Must be called BEFORE `ShowWindow` so the popup is not
/// yet visible and never captures itself.
#[allow(dead_code)]
pub fn capture_popup_backdrop(
    screen_x: i32,
    screen_y: i32,
    width: u32,
    height: u32,
) -> Option<LivePopupBackdrop> {
    if width == 0 || height == 0 {
        return None;
    }
    let w = i32::try_from(width).ok()?;
    let h = i32::try_from(height).ok()?;
    let bytes = (width as usize).checked_mul(height as usize)?.checked_mul(4)?;
    let mut bgra = vec![0u8; bytes];
    if !capture_live_screen_patch_bgra(screen_x, screen_y, w, h, &mut bgra) {
        return None;
    }
    let luma = estimate_backdrop_luma(&bgra, w, h)
        .round()
        .clamp(0.0, 255.0) as u8;
    Some(LivePopupBackdrop {
        bgra,
        width,
        height,
        luma,
    })
}

/// Renders a popup optical Liquid Glass plate `(width x height)` with optional outer `shadow_pad`.
/// - When `live` is `Some`, blurs with 3-pass SIMD (`frost_radius = 5`, matching Island Alert)
///   and runs 1:1 Snell's Law refraction + chromatic dispersion + dual-layer soft outer drop shadow
///   directly over the captured foreground screen pixels.
/// - When `live` is `None` (or invalid), seamlessly falls back to the cached wallpaper pipeline,
///   and finally to 3D smoked Fresnel glass if the wallpaper pipeline is cold.
#[allow(dead_code, clippy::too_many_arguments)]
pub fn render_popup_glass_plate_with_live(
    skin: GlassSkin,
    screen_x: i32,
    screen_y: i32,
    width: u32,
    height: u32,
    radius_px: f32,
    shadow_pad: u32,
    live: Option<&LivePopupBackdrop>,
) -> Option<Vec<u8>> {
    if width == 0 || height == 0 {
        return None;
    }
    let out_w = i32::try_from(width).ok()?;
    let out_h = i32::try_from(height).ok()?;
    let out_bytes = (width as usize).checked_mul(height as usize)?.checked_mul(4)?;
    let mut out_pbgra = vec![0u8; out_bytes];

    let max_pad = ((out_w.min(out_h) - 16).max(0)) / 2;
    let s_pad = i32::try_from(shadow_pad).unwrap_or(max_pad).clamp(0, max_pad);
    let card_w = (out_w - s_pad * 2).max(1);
    let card_h = (out_h - s_pad * 2).max(1);
    let eff_radius = radius_px.clamp(0.0, (card_w.min(card_h) as f32) * 0.5);
    let pad = 22i32;
    let src_w = card_w + pad * 2;
    let src_h = card_h + pad * 2;
    let src_bytes = (src_w as usize).checked_mul(src_h as usize)?.checked_mul(4)?;
    let skin_code = skin as i32;

    let params = DpGlassRenderParams {
        src_w,
        src_h,
        pad,
        card_w,
        card_h,
        s_l: s_pad,
        s_t: s_pad,
        out_w,
        out_h,
        corner_radius: eff_radius,
        is_popup_surface: 1,
        skin_code,
    };

    if let Some(backdrop) = live {
        if let (Ok(bw), Ok(bh)) = (i32::try_from(backdrop.width), i32::try_from(backdrop.height)) {
            let rendered = OVERLAY_GLASS_SCRATCH.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return false;
                };
                let (crisp, blur) = &mut *guard;
                if crisp.len() < src_bytes {
                    crisp.resize(src_bytes, 0);
                }
                if blur.len() < src_bytes {
                    blur.resize(src_bytes, 0);
                }
                let crisp_slice = &mut crisp[..src_bytes];
                let blur_slice = &mut blur[..src_bytes];
                let cap_l = -((bw - out_w) / 2);
                let cap_t = -((bh - out_h) / 2);
                if !blit_clamped_patch_bgra(
                    &backdrop.bgra,
                    cap_l,
                    cap_t,
                    bw,
                    bh,
                    s_pad - pad,
                    s_pad - pad,
                    src_w,
                    src_h,
                    crisp_slice,
                ) {
                    return false;
                }
                let blurred_ok = OVERLAY_BLUR_SCRATCH.with(|bcell| {
                    let Ok(mut bscratch) = bcell.try_borrow_mut() else {
                        return false;
                    };
                    blur_bgra_3pass_with_scratch(
                        crisp_slice,
                        blur_slice,
                        src_w as usize,
                        src_h as usize,
                        5,
                        &mut bscratch,
                    )
                });
                let body: &[u8] = if blurred_ok { blur_slice } else { crisp_slice };
                render_liquid_glass(&params, body, crisp_slice, &mut out_pbgra)
            });
            if rendered {
                return Some(out_pbgra);
            }
        }
    }

    if has_pipeline_frame() {
        let rendered = OVERLAY_GLASS_SCRATCH.with(|cell| {
            let Ok(mut guard) = cell.try_borrow_mut() else {
                return false;
            };
            let (crisp, blur) = &mut *guard;
            if crisp.len() < src_bytes {
                crisp.resize(src_bytes, 0);
            }
            if blur.len() < src_bytes {
                blur.resize(src_bytes, 0);
            }
            let crisp_slice = &mut crisp[..src_bytes];
            let blur_slice = &mut blur[..src_bytes];
            let req_x = screen_x + s_pad - pad;
            let req_y = screen_y + s_pad - pad;
            if !extract_patch_from_pipeline(req_x, req_y, src_w, src_h, crisp_slice) {
                return false;
            }
            let body: &[u8] =
                if extract_blurred_patch_from_pipeline(req_x, req_y, src_w, src_h, blur_slice) {
                    blur_slice
                } else {
                    crisp_slice
                };
            render_liquid_glass(&params, body, crisp_slice, &mut out_pbgra)
        });
        if rendered {
            return Some(out_pbgra);
        }
    }

    render_smoked_fresnel_plate(
        &mut out_pbgra,
        out_w as usize,
        out_h as usize,
        s_pad as usize,
        s_pad as usize,
        card_w as usize,
        card_h as usize,
        eff_radius,
        skin,
        0.62,
    );
    Some(out_pbgra)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blit_clamped_patch_replicates_edges_and_sets_opaque_alpha() {
        // 2x2 captured patch at (0, 0) with alpha=0 to verify forced alpha=255
        let cap = [
            10u8, 20, 30, 0,   40, 50, 60, 0,
            70, 80, 90, 0,    100, 110, 120, 0,
        ];
        // Request 4x4 starting at (-1, -1): outer border must clamp to nearest captured pixel
        let mut out = vec![0u8; 4 * 4 * 4];
        assert!(blit_clamped_patch_bgra(&cap, 0, 0, 2, 2, -1, -1, 4, 4, &mut out));
        let px = |x: usize, y: usize| &out[(y * 4 + x) * 4..(y * 4 + x) * 4 + 4];
        assert_eq!(px(0, 0), &[10, 20, 30, 255]); // clamped top-left
        assert_eq!(px(1, 1), &[10, 20, 30, 255]); // exact (0, 0)
        assert_eq!(px(2, 1), &[40, 50, 60, 255]); // exact (1, 0)
        assert_eq!(px(3, 0), &[40, 50, 60, 255]); // clamped top-right
        assert_eq!(px(0, 3), &[70, 80, 90, 255]); // clamped bottom-left
        assert_eq!(px(3, 3), &[100, 110, 120, 255]); // clamped bottom-right
    }

    #[test]
    fn use_passthrough_glass_policy_matches_option_a_rules() {
        for skin in [
            GlassSkin::Crystal,
            GlassSkin::Liquid,
            GlassSkin::Aurora,
            GlassSkin::Obsidian,
        ] {
            assert!(use_passthrough_glass(false, skin as i32));
            assert!(!use_passthrough_glass(true, skin as i32));
        }
        assert!(!use_passthrough_glass(false, GlassSkin::Frosted as i32));
        assert!(!use_passthrough_glass(true, GlassSkin::Frosted as i32));
    }

    #[test]
    fn render_passthrough_refraction_routes_desktop_vs_popup_and_preserves_shadow() {
        let glass = NativeGlassLib::try_load().expect("static glass runtime");
        let (card_w, card_h, pad, s_l, s_t, s_r, s_b) = (96, 64, 22, 12, 10, 12, 16);
        let (src_w, src_h) = (card_w + pad * 2, card_h + pad * 2);
        let (out_w, out_h) = (card_w + s_l + s_r, card_h + s_t + s_b);
        let src = vec![90u8; (src_w * src_h * 4) as usize];
        let mut out = vec![0u8; (out_w * out_h * 4) as usize];

        let mk_params = |skin: GlassSkin, is_popup: i32| DpGlassRenderParams {
            src_w,
            src_h,
            pad,
            card_w,
            card_h,
            s_l,
            s_t,
            out_w,
            out_h,
            corner_radius: 18.0,
            is_popup_surface: is_popup,
            skin_code: skin as i32,
        };
        let center_off = (((s_t + card_h / 2) * out_w + (s_l + card_w / 2)) * 4) as usize;

        // Desktop Crystal -> true-transparent premultiplied center + outer drop shadow preserved
        assert!(glass.render_passthrough_refraction(
            &mk_params(GlassSkin::Crystal, 0),
            &src,
            &src,
            &mut out,
        ));
        let ca = out[center_off + 3];
        assert!((20..=45).contains(&ca), "desktop Crystal center alpha={ca}");
        assert!(out[center_off] <= ca && out[center_off + 1] <= ca && out[center_off + 2] <= ca);
        let shadow_y = (s_t + card_h + 3) as usize;
        let shadow_x = (s_l + card_w / 2) as usize;
        assert!(out[(shadow_y * out_w as usize + shadow_x) * 4 + 3] > 0, "outer drop shadow must remain visible");

        // Desktop Frosted -> stays opaque
        out.fill(0);
        assert!(glass.render_passthrough_refraction(
            &mk_params(GlassSkin::Frosted, 0),
            &src,
            &src,
            &mut out,
        ));
        assert_eq!(out[center_off + 3], 255);

        // Popup Crystal -> stays opaque for high legibility
        out.fill(0);
        assert!(glass.render_passthrough_refraction(
            &mk_params(GlassSkin::Crystal, 1),
            &src,
            &src,
            &mut out,
        ));
        assert_eq!(out[center_off + 3], 255);
    }

    #[test]
    fn popup_entrance_anim_curve_monotonic_and_settles_exact() {
        let mut anim = PopupEntranceAnim::popup_default();
        assert!(!anim.is_active());
        assert_eq!(anim.sample(500), (1.0, 0.0, 1.0, false));

        anim.begin(1000);
        assert!(anim.is_active());

        // t = 0: exact initial state
        let (s0, y0, o0, r0) = anim.sample(1000);
        assert!(r0);
        assert!((s0 - 0.955).abs() < 1e-6);
        assert!((y0 - 8.0).abs() < 1e-6);
        assert!(o0.abs() < 1e-6);

        // Monotonicity across intermediate samples
        let mut prev_s = s0;
        let mut prev_y = y0;
        let mut prev_o = o0;
        for ts in [1016u64, 1035, 1070, 1105, 1120] {
            let (s, y, o, r) = anim.sample(ts);
            assert!(r, "must still run at ts={ts}");
            assert!(s > prev_s && s < 1.0, "scale not strictly increasing at ts={ts}: {s} vs {prev_s}");
            assert!(y < prev_y && y > 0.0, "offset_y not strictly decreasing at ts={ts}: {y} vs {prev_y}");
            assert!(o > prev_o && o < 1.0, "opacity not strictly increasing at ts={ts}: {o} vs {prev_o}");
            if ts == 1070 {
                // Midpoint t = 0.5 -> cubic_ease_out = 1 - 0.5^3 = 0.875
                assert!((o - 0.875).abs() < 1e-5, "midpoint ease={o}");
                assert!((s - (0.955 + 0.045 * 0.875)).abs() < 1e-5);
                assert!((y - 8.0 * 0.125).abs() < 1e-5);
            }
            prev_s = s;
            prev_y = y;
            prev_o = o;
        }
        // Near-end frame remains running and monotonically bounded in [prev, target]
        let (s_near, y_near, o_near, r_near) = anim.sample(1139);
        assert!(r_near);
        assert!(s_near >= prev_s && s_near <= 1.0);
        assert!(y_near <= prev_y && y_near >= 0.0);
        assert!(o_near >= prev_o && o_near <= 1.0);

        // t == duration: exact settled identity and active cleared
        let (sf, yf, of, rf) = anim.sample(1140);
        assert!(!rf);
        assert!(!anim.is_active());
        assert_eq!((sf, yf, of), (1.0, 0.0, 1.0));

        // t > duration remains settled
        assert_eq!(anim.sample(2000), (1.0, 0.0, 1.0, false));
        assert!(!anim.is_active());

        // Zero-duration edge case settles immediately
        let mut zero_anim = PopupEntranceAnim::new(0.92, 6.0, 0);
        zero_anim.begin(100);
        assert!(!zero_anim.is_active());
        assert_eq!(zero_anim.sample(100), (1.0, 0.0, 1.0, false));
    }

    #[test]
    fn render_popup_glass_plate_with_live_refracts_and_falls_back() {
        let (w, h, shadow_pad) = (128u32, 96u32, 10u32);
        let bytes = (w as usize) * (h as usize) * 4;
        let bright = LivePopupBackdrop {
            bgra: vec![235u8; bytes],
            width: w,
            height: h,
            luma: 235,
        };
        let dark = LivePopupBackdrop {
            bgra: vec![20u8; bytes],
            width: w,
            height: h,
            luma: 20,
        };

        let bright_plate = render_popup_glass_plate_with_live(
            GlassSkin::Liquid,
            200,
            150,
            w,
            h,
            16.0,
            shadow_pad,
            Some(&bright),
        )
        .expect("bright live plate");
        let dark_plate = render_popup_glass_plate_with_live(
            GlassSkin::Liquid,
            200,
            150,
            w,
            h,
            16.0,
            shadow_pad,
            Some(&dark),
        )
        .expect("dark live plate");

        assert_eq!(bright_plate.len(), bytes);
        assert_eq!(dark_plate.len(), bytes);
        let luma_bright = estimate_backdrop_luma(&bright_plate, w as i32, h as i32);
        let luma_dark = estimate_backdrop_luma(&dark_plate, w as i32, h as i32);
        assert!(
            luma_bright > luma_dark + 60.0,
            "live backdrop refraction must reflect bright ({luma_bright}) vs dark ({luma_dark}) screen pixels"
        );
        // Outer drop shadow inside shadow_pad below the card must be non-zero
        let shadow_y = (h - shadow_pad + 2) as usize;
        let shadow_x = (w / 2) as usize;
        assert!(
            bright_plate[(shadow_y * w as usize + shadow_x) * 4 + 3] > 0,
            "outer soft drop shadow must be rendered inside shadow_pad"
        );

        // Fallback when live is None still produces a valid plate
        let fallback_plate = render_popup_glass_plate_with_live(
            GlassSkin::Frosted,
            200,
            150,
            w,
            h,
            16.0,
            shadow_pad,
            None,
        )
        .expect("fallback plate");
        assert_eq!(fallback_plate.len(), bytes);
        assert!(render_popup_glass_plate_with_live(GlassSkin::Liquid, 0, 0, 0, 10, 8.0, 0, None).is_none());
    }

    #[test]
    fn sample_backdrop_region_luma_and_adaptive_text_palette_work() {
        // Empty / invalid buffers safely fall back to 0.25 (dark palette)
        assert!((sample_backdrop_region_luma(&[], 16, 16, 0, 0, 16, 16) - 0.25).abs() < 1e-4);
        assert!((sample_backdrop_region_luma(&[0u8; 64], 0, 4, 0, 0, 4, 4) - 0.25).abs() < 1e-4);

        // Build a 32×16 PBGRA buffer: left half dark charcoal, right half bright white
        let (w, h) = (32i32, 16i32);
        let mut buf = vec![0u8; (w * h * 4) as usize];
        for y in 0..h as usize {
            for x in 0..w as usize {
                let o = (y * w as usize + x) * 4;
                if x < 16 {
                    // Dark navy premultiplied (alpha = 255)
                    buf[o..o + 4].copy_from_slice(&[28, 22, 18, 255]);
                } else {
                    // Bright light-gray / white premultiplied at 50% alpha (B=120,G=120,R=120,A=128 => straight ~239)
                    buf[o..o + 4].copy_from_slice(&[120, 120, 120, 128]);
                }
            }
        }
        let dark_luma = sample_backdrop_region_luma(&buf, w, h, 0, 0, 16, 16);
        let light_luma = sample_backdrop_region_luma(&buf, w, h, 16, 0, 16, 16);
        let mid_luma = sample_backdrop_region_luma(&buf, w, h, 0, 0, 32, 16);

        assert!(dark_luma < 0.15, "expected dark luma < 0.15, got {dark_luma}");
        assert!(light_luma > 0.85, "expected un-premultiplied light luma > 0.85, got {light_luma}");
        assert!(
            (0.40..=0.60).contains(&mid_luma),
            "expected split buffer mid luma around ~0.50, got {mid_luma}"
        );

        let dark_pal = adaptive_text_palette_for_luma(dark_luma);
        assert!(!dark_pal.is_light_bg);
        assert_eq!(dark_pal.primary, 0xFCFF_FFFF);
        assert_eq!(dark_pal.shadow, 0xCC04_0812);

        let light_pal = adaptive_text_palette_for_luma(light_luma);
        assert!(light_pal.is_light_bg);
        assert_eq!(light_pal.primary, 0xFA0B_1220);
        assert_eq!(light_pal.shadow, 0xCCFF_FFFF);

        let nan_pal = adaptive_text_palette_for_luma(f32::NAN);
        assert!(!nan_pal.is_light_bg);

        let mut prims = Vec::new();
        push_legible_text(
            &mut prims,
            OverlayRichText {
                text: "DeskPilot".to_string(),
                left: 0.0,
                top: 10.0,
                right: 100.0,
                bottom: 30.0,
                font_size: 12.0,
                bold: true,
                color_argb: dark_pal.primary,
                align: deskpilot_glass::OverlayTextAlign::Leading,
                valign_top: false,
                wrap: false,
                ellipsis: false,
            },
            dark_pal.shadow,
            1.0,
        );
        assert_eq!(
            prims.len(),
            1,
            "push_legible_text must emit a single GPU LegibleText primitive"
        );
        match &prims[0] {
            OverlayPrimitive::LegibleText(lt) => {
                assert_eq!(lt.shadow_argb, dark_pal.shadow);
                assert!((lt.shadow_blur_px - 1.65).abs() < 1e-4);
                assert!((lt.shadow_offset_y - 0.65).abs() < 1e-4);
            }
            other => panic!(
                "expected OverlayPrimitive::LegibleText, got {:?}",
                std::mem::discriminant(other)
            ),
        }

        offset_overlay_primitives(&mut prims, 12.0, -4.0);
        if let OverlayPrimitive::LegibleText(lt) = &prims[0] {
            assert!((lt.text.left - 12.0).abs() < 1e-4);
            assert!((lt.text.top - 6.0).abs() < 1e-4);
            assert!((lt.text.right - 112.0).abs() < 1e-4);
            assert!((lt.text.bottom - 26.0).abs() < 1e-4);
        }

        let mut plain_prims = Vec::new();
        push_legible_text(
            &mut plain_prims,
            OverlayRichText {
                text: "Plain".to_string(),
                left: 0.0,
                top: 0.0,
                right: 40.0,
                bottom: 20.0,
                font_size: 11.0,
                bold: false,
                color_argb: DESKTOP_TEXT_PRIMARY,
                align: deskpilot_glass::OverlayTextAlign::Leading,
                valign_top: false,
                wrap: false,
                ellipsis: false,
            },
            0x0000_0000,
            1.5,
        );
        assert_eq!(plain_prims.len(), 1);
        assert!(matches!(plain_prims[0], OverlayPrimitive::Text(_)));

        let mut desktop_prims = Vec::new();
        push_desktop_glass_text(
            &mut desktop_prims,
            OverlayRichText {
                text: "Glass".to_string(),
                left: 0.0,
                top: 0.0,
                right: 60.0,
                bottom: 20.0,
                font_size: 12.0,
                bold: false,
                color_argb: DESKTOP_TEXT_SECONDARY,
                align: deskpilot_glass::OverlayTextAlign::Leading,
                valign_top: false,
                wrap: false,
                ellipsis: false,
            },
            0.5,
        );
        assert_eq!(desktop_prims.len(), 1);
        match &desktop_prims[0] {
            OverlayPrimitive::LegibleText(lt) => {
                assert_eq!(lt.shadow_argb, DESKTOP_TEXT_SHADOW);
                assert!((lt.shadow_blur_px - 1.65 * 0.75).abs() < 1e-4);
                assert!((lt.shadow_offset_y - 0.65 * 0.75).abs() < 1e-4);
                assert_eq!(DESKTOP_TEXT_MUTED, 0xCFD8_E4F2);
            }
            _ => panic!("expected LegibleText from push_desktop_glass_text"),
        }
    }

    #[test]
    fn unified_concentric_radii_respect_zero_and_bounds() {
        assert_eq!(resolve_unified_outer_radius_px(0, 1.5, 200.0, 100.0), 0.0);
        assert_eq!(resolve_unified_outer_radius_px(-8, 1.0, 200.0, 100.0), 0.0);
        assert!((resolve_unified_outer_radius_px(16, 1.5, 200.0, 100.0) - 24.0).abs() < 1e-4);
        assert!((resolve_unified_outer_radius_px(80, 1.5, 200.0, 60.0) - 30.0).abs() < 1e-4);

        assert_eq!(resolve_concentric_inner_radius_px(0.0, 6.0, 100.0, 40.0), 0.0);
        assert_eq!(resolve_concentric_inner_radius_px(0.01, 6.0, 100.0, 40.0), 0.0);
        assert!((resolve_concentric_inner_radius_px(18.0, 6.0, 100.0, 40.0) - 12.0).abs() < 1e-4);
        assert!((resolve_concentric_inner_radius_px(6.0, 10.0, 100.0, 40.0) - 2.0).abs() < 1e-4);
        assert!((resolve_concentric_inner_radius_px(24.0, 4.0, 30.0, 16.0) - 8.0).abs() < 1e-4);
    }

    #[test]
    fn estimate_backdrop_luma_norm_composites_low_alpha_passthrough_glass() {
        let (w, h) = (32i32, 32i32);
        let mut passthrough = vec![0u8; (w * h * 4) as usize];
        for px in passthrough.chunks_exact_mut(4) {
            px.copy_from_slice(&[40, 40, 40, 40]);
        }
        let luma = estimate_backdrop_luma_norm(&passthrough, w, h);
        let a = 40.0 / 255.0;
        let expected = a + 0.25 * (1.0 - a);
        assert!(
            (luma - expected).abs() < 0.02,
            "low-alpha passthrough glass luma should composite to ~{expected:.3}, got {luma:.3}"
        );
        assert!(luma < 0.50, "must not misclassify low-alpha glass as pure white: {luma}");

        let mut opaque_bright = vec![0u8; (w * h * 4) as usize];
        for px in opaque_bright.chunks_exact_mut(4) {
            px.copy_from_slice(&[230, 230, 230, 255]);
        }
        let bright_luma = estimate_backdrop_luma_norm(&opaque_bright, w, h);
        assert!(
            bright_luma > 0.85,
            "opaque bright backdrop should stay > 0.85, got {bright_luma}"
        );
    }
}
