//! Pure-Rust Direct3D11 + DirectComposition + Direct2D1 + DirectWrite shared hardware hub.
//!
//! Improvements over legacy C++ `NativeGlass`:
//! - Zero DLL Loader Lock risk: statically linked into `deskpilot-host` with explicit Drop lifecycle.
//! - Automatic `DXGI_ERROR_DEVICE_REMOVED / DXGI_ERROR_DEVICE_RESET` recovery.
//! - Explicit `IDXGIDevice3::Trim()` on idle/standby for ultra-lean VRAM/RAM footprint.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Arc, Mutex, Weak};

use windows::Win32::Foundation::{HMODULE, HWND, POINT, RECT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_END_CLOSED, D2D1_FILL_MODE_WINDING, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT,
    D2D_RECT_F, D2D_SIZE_U,
};
use windows_numerics::{Matrix3x2, Matrix4x4, Vector2};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
    D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
    D2D1_DRAW_TEXT_OPTIONS, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT, D2D1_DRAW_TEXT_OPTIONS_NO_SNAP, D2D1_ELLIPSE,
    D2D1_EXTEND_MODE_CLAMP, D2D1_FACTORY_OPTIONS, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_GAMMA_2_2, D2D1_INTERPOLATION_MODE, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
    D2D1_INTERPOLATION_MODE_LINEAR, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES,
    D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES, D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
    D2D1_UNIT_MODE_PIXELS, ID2D1Bitmap1, ID2D1Device, ID2D1DeviceContext, ID2D1Factory1,
    ID2D1RenderTarget, ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_10_0,
    D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_SINGLETHREADED,
    D3D11_SDK_VERSION, ID3D11Device, ID3D11DeviceContext, ID3D11Resource, ID3D11Texture2D,
};
use windows::Win32::Graphics::DirectComposition::{
    DCOMPOSITION_BITMAP_INTERPOLATION_MODE_LINEAR, DCOMPOSITION_BORDER_MODE_SOFT,
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionEffectGroup,
    IDCompositionMatrixTransform3D, IDCompositionRectangleClip, IDCompositionSurface,
    IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL,
    DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_REGULAR,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_METRICS, DWRITE_TRIMMING,
    DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
    DWRITE_WORD_WRAPPING_WRAP, IDWriteFactory, IDWriteTextFormat,
};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWINDOWATTRIBUTE};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIDevice3, IDXGISurface, DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::core::{Interface, PCSTR, PCWSTR, w};

use crate::perspective_shader::{
    PerspectiveProjectionPipeline, TightCardBounds, compute_relative_fold_delta_matrix,
    compute_tight_card_bounds, is_non_identity_invertible_fold,
};
use crate::spatial_fold::{PrismaticRimParams, eval_prismatic_rim, scale_4x4, supersampled_fold_matrix};

const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
const DWMWA_SYSTEMBACKDROP_TYPE: u32 = 38;

#[repr(C)]
struct AccentPolicy {
    accent_state: i32,
    accent_flags: i32,
    gradient_color: u32,
    animation_id: i32,
}

#[repr(C)]
struct WindowCompositionAttributeData {
    attribute: i32,
    data: *mut c_void,
    size_of_data: i32,
}

type SetWindowCompositionAttributeFn =
    unsafe extern "system" fn(HWND, *mut WindowCompositionAttributeData) -> i32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct TextFormatKey {
    size_tenths: u16,
    weight_code: u8, // 0=Regular, 1=Medium, 2=SemiBold
    align: u8,       // 0=Leading, 1=Center, 2=Trailing
    valign_top: bool,
    wrap: bool,
    ellipsis: bool,
}

/// Shared Direct3D11 / DirectComposition / Direct2D1 / DirectWrite device bundle.
pub struct SharedGfxDevices {
    pub d3d_device: ID3D11Device,
    pub d3d_context: ID3D11DeviceContext,
    pub dxgi_device: IDXGIDevice,
    pub dcomp_device: IDCompositionDevice,
    pub d2d_factory: ID2D1Factory1,
    pub d2d_device: ID2D1Device,
    pub d2d_context: ID2D1DeviceContext,
    pub dwrite_factory: IDWriteFactory,
    pub generation: u64,
    solid_brush_cache: RefCell<Option<ID2D1SolidColorBrush>>,
    text_format_cache: RefCell<HashMap<TextFormatKey, IDWriteTextFormat>>,
    commit_batch_depth: RefCell<u32>,
    commit_pending: RefCell<bool>,
    pub(crate) perspective_pipeline: RefCell<Option<PerspectiveProjectionPipeline>>,
}

impl SharedGfxDevices {
    /// Executes `IDCompositionDevice::Commit()` immediately unless inside a commit batch, in which
    /// case it records a pending commit to be flushed once when the outermost batch closes.
    pub(crate) fn commit_or_defer(&self) -> Result<(), windows::core::Error> {
        if *self.commit_batch_depth.borrow() > 0 {
            *self.commit_pending.borrow_mut() = true;
            return Ok(());
        }
        unsafe { self.dcomp_device.Commit() }
    }
    /// Returns a reusable `ID2D1SolidColorBrush` updated in-place via `SetColor`,
    /// eliminating dozens of per-frame COM brush allocations on every overlay redraw.
    pub fn solid_brush(&self, color: &D2D1_COLOR_F) -> Option<ID2D1SolidColorBrush> {
        let mut slot = self.solid_brush_cache.borrow_mut();
        if let Some(br) = slot.as_ref() {
            unsafe { br.SetColor(color) };
            return Some(br.clone());
        }
        let br = unsafe { self.d2d_context.CreateSolidColorBrush(color, None).ok()? };
        *slot = Some(br.clone());
        Some(br)
    }

    /// Returns a cached `IDWriteTextFormat` keyed by `(font_size, weight, alignment, wrap, ellipsis)`.
    pub fn cached_text_format(
        &self,
        font_size: f32,
        weight_code: u8,
        align: OverlayTextAlign,
        valign_top: bool,
        wrap: bool,
        ellipsis: bool,
    ) -> Option<IDWriteTextFormat> {
        let clamped_sz = font_size.clamp(7.5, 48.0);
        let key = TextFormatKey {
            size_tenths: (clamped_sz * 10.0).round() as u16,
            weight_code,
            align: match align {
                OverlayTextAlign::Leading => 0,
                OverlayTextAlign::Center => 1,
                OverlayTextAlign::Trailing => 2,
            },
            valign_top,
            wrap,
            ellipsis,
        };
        let mut cache = self.text_format_cache.borrow_mut();
        if let Some(existing) = cache.get(&key) {
            return Some(existing.clone());
        }
        if cache.len() >= 64 {
            cache.clear();
        }
        let weight = match weight_code {
            2 => DWRITE_FONT_WEIGHT_SEMI_BOLD,
            1 => DWRITE_FONT_WEIGHT_MEDIUM,
            _ => DWRITE_FONT_WEIGHT_REGULAR,
        };
        let fmt = unsafe {
            self.dwrite_factory
                .CreateTextFormat(
                    w!("Microsoft YaHei UI"),
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    (key.size_tenths as f32) * 0.1,
                    PCWSTR(w!("zh-CN").as_ptr()),
                )
                .ok()?
        };
        unsafe {
            let _ = fmt.SetTextAlignment(match align {
                OverlayTextAlign::Leading => DWRITE_TEXT_ALIGNMENT_LEADING,
                OverlayTextAlign::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                OverlayTextAlign::Trailing => DWRITE_TEXT_ALIGNMENT_TRAILING,
            });
            let _ = fmt.SetParagraphAlignment(if valign_top {
                DWRITE_PARAGRAPH_ALIGNMENT_NEAR
            } else {
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER
            });
            let _ = fmt.SetWordWrapping(if wrap {
                DWRITE_WORD_WRAPPING_WRAP
            } else {
                DWRITE_WORD_WRAPPING_NO_WRAP
            });
            if ellipsis {
                if let Ok(sign) = self.dwrite_factory.CreateEllipsisTrimmingSign(&fmt) {
                    let trim = DWRITE_TRIMMING {
                        granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                        delimiter: 0,
                        delimiterCount: 0,
                    };
                    let _ = fmt.SetTrimming(&trim, &sign);
                }
            }
        }
        cache.insert(key, fmt.clone());
        Some(fmt)
    }
}

// Safety: Always accessed while holding `SHARED_GFX` mutex.
unsafe impl Send for SharedGfxDevices {}

struct SharedGfxState {
    devices: Option<SharedGfxDevices>,
    generation: u64,
}

static SHARED_GFX: Mutex<SharedGfxState> = Mutex::new(SharedGfxState {
    devices: None,
    generation: 0,
});

/// Returns whether `deskpilot-glass` should prefer `D3D_DRIVER_TYPE_WARP` for its shared
/// DirectComposition + Direct2D + DirectWrite hub.
///
/// Defaults to `true` (WARP) because optical glass pixels are computed on CPU (`optics.rs`/`blur.rs`):
/// WARP avoids loading discrete GPU user-mode drivers (`nvwgf2umx.dll` / `nvgpucomp64.dll`), cutting
/// ~45 MB Commit, ~9 driver threads, and 100% dedicated VRAM while presenting 960x120 frames faster.
/// Set `DESKPILOT_GLASS_WARP=0` (or `false` / `off`) to fall back to hardware D3D11 first.
fn should_prefer_warp(env_val: Option<&str>) -> bool {
    match env_val.map(str::trim) {
        Some(v) if v == "0" || v.eq_ignore_ascii_case("false") || v.eq_ignore_ascii_case("off") => {
            false
        }
        _ => true,
    }
}

fn create_devices_unlocked(gen_num: u64) -> Option<SharedGfxDevices> {
    let levels: [D3D_FEATURE_LEVEL; 4] = [
        D3D_FEATURE_LEVEL_11_1,
        D3D_FEATURE_LEVEL_11_0,
        D3D_FEATURE_LEVEL_10_1,
        D3D_FEATURE_LEVEL_10_0,
    ];
    let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_SINGLETHREADED;

    let mut d3d_device: Option<ID3D11Device> = None;
    let mut d3d_context: Option<ID3D11DeviceContext> = None;

    let env_val = std::env::var("DESKPILOT_GLASS_WARP").ok();
    let prefer_warp = should_prefer_warp(env_val.as_deref());
    let (primary_driver, fallback_driver) = if prefer_warp {
        (D3D_DRIVER_TYPE_WARP, D3D_DRIVER_TYPE_HARDWARE)
    } else {
        (D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP)
    };

    let mut hr = unsafe {
        D3D11CreateDevice(
            None,
            primary_driver,
            HMODULE::default(),
            flags,
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&mut d3d_device),
            None,
            Some(&mut d3d_context),
        )
    };
    if hr.is_err() {
        hr = unsafe {
            D3D11CreateDevice(
                None,
                fallback_driver,
                HMODULE::default(),
                flags,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut d3d_device),
                None,
                Some(&mut d3d_context),
            )
        };
    }
    if hr.is_err() {
        return None;
    }

    let d3d_device = d3d_device?;
    let d3d_context = d3d_context?;
    let dxgi_device: IDXGIDevice = d3d_device.cast().ok()?;
    let dcomp_device: IDCompositionDevice = unsafe { DCompositionCreateDevice(&dxgi_device).ok()? };
    let d2d_opts = D2D1_FACTORY_OPTIONS::default();
    let d2d_factory: ID2D1Factory1 =
        unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, Some(&d2d_opts)).ok()? };
    let d2d_device = unsafe { d2d_factory.CreateDevice(&dxgi_device).ok()? };
    let d2d_context = unsafe {
        d2d_device
            .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
            .ok()?
    };
    let dwrite_factory: IDWriteFactory =
        unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).ok()? };

    Some(SharedGfxDevices {
        d3d_device,
        d3d_context,
        dxgi_device,
        dcomp_device,
        d2d_factory,
        d2d_device,
        d2d_context,
        dwrite_factory,
        generation: gen_num,
        solid_brush_cache: RefCell::new(None),
        text_format_cache: RefCell::new(HashMap::with_capacity(24)),
        commit_batch_depth: RefCell::new(0),
        commit_pending: RefCell::new(false),
        perspective_pipeline: RefCell::new(None),
    })
}

/// Run a closure with the shared D3D11/DComp/D2D1 graphics devices, auto-initializing
/// and auto-recovering if the GPU device was removed/reset.
pub fn with_shared_gfx<R, F: FnOnce(&SharedGfxDevices) -> R>(f: F) -> Option<R> {
    let mut guard = SHARED_GFX.lock().ok()?;
    let need_rebuild = match &guard.devices {
        None => true,
        Some(dev) => unsafe { dev.d3d_device.GetDeviceRemovedReason().is_err() },
    };
    if need_rebuild {
        guard.devices = None;
        guard.generation = guard.generation.wrapping_add(1);
        guard.devices = create_devices_unlocked(guard.generation);
    }
    let dev = guard.devices.as_ref()?;
    Some(f(dev))
}

/// Begin deferring `IDCompositionDevice::Commit()` calls on the shared DComp hub (depth-counted).
/// Pair with `end_dcomp_commit_batch()` or use `DCompCommitBatchGuard::begin()`.
pub fn begin_dcomp_commit_batch() {
    if let Ok(guard) = SHARED_GFX.lock() {
        if let Some(dev) = guard.devices.as_ref() {
            let mut depth = dev.commit_batch_depth.borrow_mut();
            *depth = depth.saturating_add(1);
        }
    }
}

/// Close one level of commit batching; when depth reaches 0 and any DComp update was queued,
/// issues a single atomic `IDCompositionDevice::Commit()`.
pub fn end_dcomp_commit_batch() {
    if let Ok(guard) = SHARED_GFX.lock() {
        if let Some(dev) = guard.devices.as_ref() {
            let should_commit = {
                let mut depth = dev.commit_batch_depth.borrow_mut();
                if *depth > 0 {
                    *depth -= 1;
                }
                if *depth == 0 {
                    let mut pending = dev.commit_pending.borrow_mut();
                    let was = *pending;
                    *pending = false;
                    was
                } else {
                    false
                }
            };
            if should_commit {
                unsafe {
                    let _ = dev.dcomp_device.Commit();
                }
            }
        }
    }
}

/// RAII guard for coalescing multiple DComp surface/visual updates into one atomic `Commit()`.
pub struct DCompCommitBatchGuard {
    _private: (),
}

impl DCompCommitBatchGuard {
    pub fn begin() -> Self {
        begin_dcomp_commit_batch();
        Self { _private: () }
    }
}

impl Drop for DCompCommitBatchGuard {
    fn drop(&mut self) {
        end_dcomp_commit_batch();
    }
}

/// Explicitly flush & trim DXGI GPU working set to minimize VRAM/RAM while idle or in standby.
/// Intentionally preserves active offscreen DComp foreground caches (`fg_cache`) so live-wallpaper
/// idle trims do not trigger repeated foreground cache rebuilds; callers should invoke
/// `dcomp_trim_fg_caches_all()` selectively when no live wallpaper is active, suspended, or occluded.
pub fn trim_shared_graphics() {
    if let Ok(guard) = SHARED_GFX.lock() {
        if let Some(dev) = guard.devices.as_ref() {
            if let Some(pipe) = dev.perspective_pipeline.borrow_mut().as_mut() {
                pipe.trim_scratch();
            }
            unsafe {
                dev.d2d_context.SetTarget(None);
                let _ = dev.d2d_context.Flush(None, None);
                let _ = dev.dcomp_device.Commit();
                dev.d3d_context.ClearState();
                dev.d3d_context.Flush();
                if let Ok(dxgi3) = dev.dxgi_device.cast::<IDXGIDevice3>() {
                    dxgi3.Trim();
                }
            }
        }
    }
}

/// Check if an HRESULT indicates a D3D11 device-lost event requiring surface recreation.
#[inline]
pub fn is_device_lost_hr(code: windows::core::HRESULT) -> bool {
    code == DXGI_ERROR_DEVICE_REMOVED || code == DXGI_ERROR_DEVICE_RESET
}

/// Force-invalidate the shared graphics devices on detected device-lost so the next call rebuilds.
pub fn invalidate_shared_graphics() {
    if let Ok(mut guard) = SHARED_GFX.lock() {
        guard.devices = None;
    }
}

/// Rounded vector rectangle drawn on top of a DComp glass surface.
#[derive(Clone, Debug)]
pub struct OverlayRoundedRect {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub radius: f32,
    pub fill_argb: u32,
    pub border_argb: u32,
    pub border_width: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayTextAlign {
    Leading,
    Center,
    Trailing,
}

/// Anti-aliased DirectWrite text run drawn on top of a DComp glass surface.
#[derive(Clone, Debug)]
pub struct OverlayTextRun {
    pub text: String,
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub font_size: f32,
    pub bold: bool,
    pub color_argb: u32,
    pub align: OverlayTextAlign,
    pub ellipsis: bool,
}

/// Positioned PBGRA bitmap slice for rich D2D/DComp scene composition.
#[derive(Clone, Copy)]
pub struct OverlayBitmapLayer<'a> {
    pub pbgra: &'a [u8],
    pub src_w: u32,
    pub src_h: u32,
    pub src_rect: Option<(f32, f32, f32, f32)>,
    pub dst_left: f32,
    pub dst_top: f32,
    pub dst_right: f32,
    pub dst_bottom: f32,
    pub opacity: f32,
}

/// Anti-aliased vector ellipse for handles, knobs, rings, and badges.
#[derive(Clone, Copy, Debug)]
pub struct OverlayEllipse {
    pub cx: f32,
    pub cy: f32,
    pub rx: f32,
    pub ry: f32,
    pub fill_argb: u32,
    pub border_argb: u32,
    pub border_width: f32,
}

/// Anti-aliased vector line segment for dividers and crisp glyphs.
#[derive(Clone, Copy, Debug)]
pub struct OverlayLine {
    pub x1: f32,
    pub y1: f32,
    pub x2: f32,
    pub y2: f32,
    pub color_argb: u32,
    pub stroke_width: f32,
}

/// Anti-aliased filled vector triangle for crisp 2×-SSAA chevrons and directional indicators.
#[derive(Clone, Copy, Debug)]
pub struct OverlayTriangle {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub x2: f32,
    pub y2: f32,
    pub fill_argb: u32,
}

/// Rich DirectWrite text primitive supporting single-line or wrapped paragraphs & top/center alignment.
#[derive(Clone, Debug)]
pub struct OverlayRichText {
    pub text: String,
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub font_size: f32,
    pub bold: bool,
    pub color_argb: u32,
    pub align: OverlayTextAlign,
    pub valign_top: bool,
    pub wrap: bool,
    pub ellipsis: bool,
}

/// Rich DirectWrite text primitive paired with a GPU Gaussian-blurred soft drop shadow
/// for crisp legibility over arbitrary bright, dark, or high-contrast glass backdrops.
#[derive(Clone, Debug)]
pub struct OverlayLegibleText {
    pub text: OverlayRichText,
    pub shadow_argb: u32,
    pub shadow_blur_px: f32,
    pub shadow_offset_y: f32,
}

/// Analytic 2×-SSAA Direct2D vector optical Prismatic Rim stroke drawn natively on the GPU
/// so shallow 2°–8° 3D-tilted card borders achieve razor-smooth subpixel continuity with zero
/// 1× CPU stair-stepping.
#[derive(Clone, Copy, Debug)]
pub struct OverlayPrismaticRim {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub radius: f32,
    pub stroke_width: f32,
    pub halo_width: f32,
    pub bg_luma: f32,
    pub rim: PrismaticRimParams,
}

/// Ordered GPU Direct2D draw list for full flagship pure-Rust overlays.
pub enum OverlayPrimitive<'a> {
    Bitmap(OverlayBitmapLayer<'a>),
    RoundedRect(OverlayRoundedRect),
    Ellipse(OverlayEllipse),
    RadialGlow {
        cx: f32,
        cy: f32,
        rx: f32,
        ry: f32,
        inner_argb: u32,
        mid_argb: u32,
        outer_argb: u32,
    },
    Line(OverlayLine),
    Triangle(OverlayTriangle),
    Text(OverlayRichText),
    LegibleText(OverlayLegibleText),
    PrismaticRim(OverlayPrismaticRim),
    PushClip { left: f32, top: f32, right: f32, bottom: f32 },
    PopClip,
}

/// Renders a 3-stop radial gradient glow/soft-shadow ellipse on the GPU.
/// Both `ID2D1GradientStopCollection` and `ID2D1RadialGradientBrush` are RAII COM wrappers
/// dropped deterministically at function exit (including early/error paths) for zero COM leaks.
unsafe fn draw_overlay_radial_glow(
    d2d: &ID2D1DeviceContext,
    ox: f32,
    oy: f32,
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    inner_argb: u32,
    mid_argb: u32,
    outer_argb: u32,
) {
    if !cx.is_finite()
        || !cy.is_finite()
        || !rx.is_finite()
        || !ry.is_finite()
        || rx <= 0.5
        || ry <= 0.5
    {
        return;
    }
    if (inner_argb >> 24) == 0 && (mid_argb >> 24) == 0 && (outer_argb >> 24) == 0 {
        return;
    }
    let stops = [
        D2D1_GRADIENT_STOP {
            position: 0.0,
            color: argb_to_d2d_color(inner_argb),
        },
        D2D1_GRADIENT_STOP {
            position: 0.45,
            color: argb_to_d2d_color(mid_argb),
        },
        D2D1_GRADIENT_STOP {
            position: 1.0,
            color: argb_to_d2d_color(outer_argb),
        },
    ];
    let center = Vector2 {
        X: ox + cx,
        Y: oy + cy,
    };
    let props = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
        center,
        gradientOriginOffset: Vector2 { X: 0.0, Y: 0.0 },
        radiusX: rx,
        radiusY: ry,
    };
    let ellipse = D2D1_ELLIPSE {
        point: center,
        radiusX: rx,
        radiusY: ry,
    };
    unsafe {
        if let Ok(gsc) = ID2D1RenderTarget::CreateGradientStopCollection(
            d2d,
            &stops,
            D2D1_GAMMA_2_2,
            D2D1_EXTEND_MODE_CLAMP,
        ) {
            if let Ok(br) = d2d.CreateRadialGradientBrush(&props, None, &gsc) {
                d2d.FillEllipse(&ellipse, &br);
                drop(br);
            }
            drop(gsc);
        }
    }
}

#[inline]
pub(crate) fn prismatic_rim_outer_inset(stroke_width: f32, is_tilted: bool) -> f32 {
    let stroke_w = stroke_width.clamp(0.75, 4.0);
    if is_tilted {
        // Strictly inside the opaque AA region on 3D-tilted edges so vector stroke never pokes out.
        (stroke_w * 0.5 + 0.45).max(1.15)
    } else {
        // Crisp 0° flat edge alignment without blurring.
        0.85
    }
}

#[inline]
pub(crate) fn prismatic_rim_opacity_scale(card_opacity: f32) -> f32 {
    let op = if card_opacity.is_finite() {
        card_opacity.clamp(0.0, 1.0)
    } else {
        1.0
    };
    0.65 + 0.35 * op
}

#[inline]
pub(crate) fn resolve_card_opacity(primitives: &[OverlayPrimitive<'_>]) -> f32 {
    for item in primitives {
        if let OverlayPrimitive::Bitmap(b) = item {
            return if b.opacity.is_finite() {
                b.opacity.clamp(0.0, 1.0)
            } else {
                1.0
            };
        }
    }
    1.0
}

pub(crate) fn build_prismatic_outer_stops(
    spec: &OverlayPrismaticRim,
    bg_luma: f32,
    card_opacity: f32,
    samples: &[(f32, f32, f32, f32, f32); 6],
) -> [D2D1_GRADIENT_STOP; 6] {
    const COOL_SLATE_R: f32 = 68.0 / 255.0;
    const COOL_SLATE_G: f32 = 82.0 / 255.0;
    const COOL_SLATE_B: f32 = 102.0 / 255.0;
    const SILVER_R: f32 = 244.0 / 255.0;
    const SILVER_G: f32 = 248.0 / 255.0;
    const SILVER_B: f32 = 1.0;

    let bright_t = ((bg_luma - 0.65) / 0.35).clamp(0.0, 1.0);
    let bright_s = bright_t * bright_t * (3.0 - 2.0 * bright_t);
    let slate_mix = bright_s * 0.85;
    let sr = SILVER_R + (COOL_SLATE_R - SILVER_R) * slate_mix;
    let sg = SILVER_G + (COOL_SLATE_G - SILVER_G) * slate_mix;
    let sb = SILVER_B + (COOL_SLATE_B - SILVER_B) * slate_mix;
    let opacity_scale = prismatic_rim_opacity_scale(card_opacity);

    let mut out = [D2D1_GRADIENT_STOP::default(); 6];
    for (i, &(pos, nx, ny, ux, uy)) in samples.iter().enumerate() {
        let perim_t = (0.5 + 0.28 * ux + 0.22 * uy).clamp(0.0, 1.0);
        let arc_dot = nx * 0.72 + ny * 0.69;
        let key_arc = (-arc_dot).max(0.0);
        let opp_arc = arc_dot.max(0.0);
        let mercury = (0.34 + 0.52 * key_arc * key_arc + 0.30 * opp_arc * opp_arc).clamp(0.28, 0.92);

        if spec.rim.intensity > 0.01 {
            let s = eval_prismatic_rim(nx, ny, perim_t, bg_luma, &spec.rim);
            let chroma_a = (s.chroma_weight * 0.94).clamp(0.0, 0.96);
            let neutral_a = (s.neutral_weight * mercury * 0.58).clamp(0.14, 0.64);
            let a = ((chroma_a + neutral_a * (1.0 - chroma_a * 0.65)).clamp(0.16, 0.96)
                * opacity_scale)
                .clamp(0.0, 0.96);
            let t_chroma = (chroma_a / (chroma_a + neutral_a * 0.45 + 1e-4)).clamp(0.0, 1.0);
            // Minimal 5% crystal white lift on dark/mid scenes; smoothly replaced by cool-slate
            // subtractive contrast deepening on bright/white wallpapers so borders never wash out.
            let white_lift = 0.05 * (1.0 - bright_s);
            let raw_pr = (s.tint_r * (1.0 - white_lift) + 255.0 * white_lift) / 255.0;
            let raw_pg = (s.tint_g * (1.0 - white_lift) + 255.0 * white_lift) / 255.0;
            let raw_pb = (s.tint_b * (1.0 - white_lift) + 255.0 * white_lift) / 255.0;
            let sub_w = (s.subtractive_tint * 0.55 + bright_s * 0.25).clamp(0.0, 0.58);
            let pr = raw_pr * (1.0 - sub_w) + (raw_pr * COOL_SLATE_R * 1.45).min(raw_pr) * sub_w;
            let pg = raw_pg * (1.0 - sub_w) + (raw_pg * COOL_SLATE_G * 1.45).min(raw_pg) * sub_w;
            let pb = raw_pb * (1.0 - sub_w) + (raw_pb * COOL_SLATE_B * 1.45).min(raw_pb) * sub_w;
            out[i] = D2D1_GRADIENT_STOP {
                position: pos,
                color: D2D1_COLOR_F {
                    r: (sr + (pr - sr) * t_chroma).clamp(0.0, 1.0),
                    g: (sg + (pg - sg) * t_chroma).clamp(0.0, 1.0),
                    b: (sb + (pb - sb) * t_chroma).clamp(0.0, 1.0),
                    a,
                },
            };
        } else {
            // Silver-white crystal rim on dark/mid scenes, softly anchored toward cool slate
            // rgb(68, 82, 102) on bright/pure-white wallpapers for crisp contour without grime.
            let base_a = (mercury * 0.56).clamp(0.18, 0.58) * (1.0 - 0.14 * bright_s);
            out[i] = D2D1_GRADIENT_STOP {
                position: pos,
                color: D2D1_COLOR_F {
                    r: sr.clamp(0.0, 1.0),
                    g: sg.clamp(0.0, 1.0),
                    b: sb.clamp(0.0, 1.0),
                    a: (base_a * opacity_scale).clamp(0.0, 0.58),
                },
            };
        }
    }
    out
}

/// Renders an analytic Direct2D vector optical Prismatic Rim (inner soft dispersion halo +
/// outer razor-clean crystal rim crest) using 6-stop per-edge disjoint clipped linear gradients
/// sampled directly from `eval_prismatic_rim`.
unsafe fn draw_overlay_prismatic_rim(
    d2d: &ID2D1DeviceContext,
    ox: f32,
    oy: f32,
    spec: &OverlayPrismaticRim,
    fold_active: bool,
    card_opacity: f32,
) {
    if spec.w < 16.0 || spec.h < 16.0 {
        return;
    }
    let rx0 = ox + spec.x;
    let ry0 = oy + spec.y;
    let fw = spec.w;
    let fh = spec.h;
    let sharp = !spec.radius.is_finite() || spec.radius <= 0.01;
    let r = if sharp {
        0.0
    } else {
        spec.radius.clamp(1.0, fw.min(fh) * 0.5)
    };
    let stroke_w = spec.stroke_width.clamp(0.75, 4.0);
    let halo_w = spec.halo_width.clamp(0.0, 10.0);
    let bg_luma = if spec.bg_luma.is_finite() {
        spec.bg_luma.clamp(0.0, 1.0)
    } else {
        0.42
    };
    let is_tilted =
        fold_active || spec.rim.yaw_deg.abs() > 0.05 || spec.rim.pitch_deg.abs() > 0.05;
    let opacity_scale = prismatic_rim_opacity_scale(card_opacity);

    // Stratified inset: strictly inside AA contour when 3D-tilted, sharp 0.85px on 0° flat plane.
    let outer_inset = prismatic_rim_outer_inset(stroke_w, is_tilted);
    let outer_r = if sharp { 0.0 } else { (r - outer_inset).max(1.0) };
    let outer_rr = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: rx0 + outer_inset,
            top: ry0 + outer_inset,
            right: rx0 + fw - outer_inset,
            bottom: ry0 + fh - outer_inset,
        },
        radiusX: outer_r,
        radiusY: outer_r,
    };

    // Soft inner dispersion glow halo cushioning the glass edge
    let inner_inset = (halo_w * 0.55).max(outer_inset + 0.35).max(1.25);
    let has_halo = halo_w > 0.25 && spec.rim.intensity > 0.01 && fw > inner_inset * 4.0 && fh > inner_inset * 4.0;
    let inner_r = if sharp { 0.0 } else { (r - inner_inset).max(1.0) };
    let inner_rr = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: rx0 + inner_inset,
            top: ry0 + inner_inset,
            right: rx0 + fw - inner_inset,
            bottom: ry0 + fh - inner_inset,
        },
        radiusX: inner_r,
        radiusY: inner_r,
    };

    let build_outer_stops = |samples: &[(f32, f32, f32, f32, f32); 6]| -> [D2D1_GRADIENT_STOP; 6] {
        build_prismatic_outer_stops(spec, bg_luma, card_opacity, samples)
    };

    let build_halo_stops = |samples: &[(f32, f32, f32, f32, f32); 6]| -> [D2D1_GRADIENT_STOP; 6] {
        let mut out = [D2D1_GRADIENT_STOP::default(); 6];
        for (i, &(pos, nx, ny, ux, uy)) in samples.iter().enumerate() {
            let perim_t = (0.5 + 0.28 * ux + 0.22 * uy).clamp(0.0, 1.0);
            let s = eval_prismatic_rim(nx, ny, perim_t, bg_luma, &spec.rim);
            let a = ((s.chroma_weight * 0.21).clamp(0.0, 0.24) * opacity_scale).clamp(0.0, 0.24);
            let sub_atten = 1.0 - (s.subtractive_tint * 0.35).clamp(0.0, 0.25);
            out[i] = D2D1_GRADIENT_STOP {
                position: pos,
                color: D2D1_COLOR_F {
                    r: ((s.tint_r / 255.0) * sub_atten).clamp(0.0, 1.0),
                    g: ((s.tint_g / 255.0) * sub_atten).clamp(0.0, 1.0),
                    b: ((s.tint_b / 255.0) * sub_atten).clamp(0.0, 1.0),
                    a,
                },
            };
        }
        out
    };

    let d45 = core::f32::consts::FRAC_1_SQRT_2;
    let min_band = (outer_inset + stroke_w + 1.0).max(inner_inset + halo_w);
    let edge_band = r.max(min_band).min(fw * 0.48).min(fh * 0.48);
    let edges: [(D2D_RECT_F, Vector2, Vector2, [(f32, f32, f32, f32, f32); 6]); 4] = [
        // Top edge (6 stops across left-top corner -> mid-top -> right-top corner)
        (
            D2D_RECT_F { left: rx0, top: ry0, right: rx0 + fw, bottom: ry0 + edge_band },
            Vector2 { X: rx0, Y: ry0 },
            Vector2 { X: rx0 + fw, Y: ry0 },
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
            D2D_RECT_F { left: rx0, top: ry0 + fh - edge_band, right: rx0 + fw, bottom: ry0 + fh },
            Vector2 { X: rx0, Y: ry0 + fh },
            Vector2 { X: rx0 + fw, Y: ry0 + fh },
            [
                (0.00, -d45, d45, -1.0, 1.0),
                (0.20, -0.34, 0.940, -0.6, 1.0),
                (0.40, -0.09, 0.996, -0.2, 1.0),
                (0.60, 0.09, 0.996, 0.2, 1.0),
                (0.80, 0.34, 0.940, 0.6, 1.0),
                (1.00, d45, d45, 1.0, 1.0),
            ],
        ),
        // Left edge (disjoint vertical clip strictly between top & bottom bands -> zero overlap!)
        (
            D2D_RECT_F { left: rx0, top: ry0 + edge_band, right: rx0 + edge_band, bottom: ry0 + fh - edge_band },
            Vector2 { X: rx0, Y: ry0 },
            Vector2 { X: rx0, Y: ry0 + fh },
            [
                (0.00, -d45, -d45, -1.0, -1.0),
                (0.20, -0.940, -0.34, -1.0, -0.6),
                (0.40, -0.996, -0.09, -1.0, -0.2),
                (0.60, -0.996, 0.09, -1.0, 0.2),
                (0.80, -0.940, 0.34, -1.0, 0.6),
                (1.00, -d45, d45, -1.0, 1.0),
            ],
        ),
        // Right edge (disjoint vertical clip strictly between top & bottom bands -> zero overlap!)
        (
            D2D_RECT_F { left: rx0 + fw - edge_band, top: ry0 + edge_band, right: rx0 + fw, bottom: ry0 + fh - edge_band },
            Vector2 { X: rx0 + fw, Y: ry0 },
            Vector2 { X: rx0 + fw, Y: ry0 + fh },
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
        unsafe {
            d2d.PushAxisAlignedClip(clip_rc, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            if has_halo {
                let halo_stops = build_halo_stops(samples);
                let max_ha = halo_stops.iter().fold(0.0f32, |acc, s| acc.max(s.color.a));
                if max_ha > 0.005 {
                    if let Ok(gsc) = ID2D1RenderTarget::CreateGradientStopCollection(
                        d2d,
                        &halo_stops,
                        D2D1_GAMMA_2_2,
                        D2D1_EXTEND_MODE_CLAMP,
                    ) {
                        if let Ok(br) = d2d.CreateLinearGradientBrush(
                            &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: *sp, endPoint: *ep },
                            None,
                            &gsc,
                        ) {
                            if sharp {
                                d2d.DrawRectangle(&inner_rr.rect, &br, halo_w, None);
                            } else {
                                d2d.DrawRoundedRectangle(&inner_rr, &br, halo_w, None);
                            }
                        }
                    }
                }
            }
            let outer_stops = build_outer_stops(samples);
            if let Ok(gsc) = ID2D1RenderTarget::CreateGradientStopCollection(
                d2d,
                &outer_stops,
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            ) {
                if let Ok(br) = d2d.CreateLinearGradientBrush(
                    &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: *sp, endPoint: *ep },
                    None,
                    &gsc,
                ) {
                    if sharp {
                        d2d.DrawRectangle(&outer_rr.rect, &br, stroke_w, None);
                    } else {
                        d2d.DrawRoundedRectangle(&outer_rr, &br, stroke_w, None);
                    }
                }
            }
            d2d.PopAxisAlignedClip();
        }
    }
}

/// Measure text width/height accurately via DirectWrite `IDWriteTextLayout`.
pub fn measure_text_size(text: &str, font_size: f32, bold: bool, max_w: f32, wrap: bool) -> (f32, f32) {
    if text.is_empty() {
        return (0.0, font_size.max(8.0));
    }
    let measured = with_shared_gfx(|dev| -> Option<(f32, f32)> {
        let weight_code = if bold { 2 } else { 0 };
        let fmt = dev.cached_text_format(
            font_size,
            weight_code,
            OverlayTextAlign::Leading,
            true,
            wrap,
            false,
        )?;
        let wide: Vec<u16> = text.encode_utf16().collect();
        let layout = unsafe {
            dev.dwrite_factory
                .CreateTextLayout(&wide, &fmt, max_w.max(8.0), 8000.0)
                .ok()?
        };
        let mut metrics = DWRITE_TEXT_METRICS::default();
        unsafe {
            layout.GetMetrics(&mut metrics).ok()?;
        }
        Some((metrics.widthIncludingTrailingWhitespace, metrics.height))
    })
    .flatten();
    measured.unwrap_or_else(|| {
        let approx_w = text.chars().count() as f32 * font_size * 0.72;
        if wrap && max_w > 16.0 && approx_w > max_w {
            let lines = (approx_w / max_w).ceil().max(1.0);
            (max_w, lines * font_size * 1.35)
        } else {
            (approx_w, font_size * 1.3)
        }
    })
}

#[inline]
fn argb_to_d2d_color(argb: u32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((argb >> 16) & 0xFF) as f32 / 255.0,
        g: ((argb >> 8) & 0xFF) as f32 / 255.0,
        b: (argb & 0xFF) as f32 / 255.0,
        a: ((argb >> 24) & 0xFF) as f32 / 255.0,
    }
}

unsafe fn draw_rich_text_raw(
    dev: &SharedGfxDevices,
    tr: &OverlayRichText,
    ox: f32,
    oy: f32,
    color_argb: u32,
    text_opts: D2D1_DRAW_TEXT_OPTIONS,
) {
    if tr.text.is_empty() || tr.right <= tr.left || tr.bottom <= tr.top {
        return;
    }
    let weight_code = if tr.bold { 2 } else { 0 };
    if let Some(fmt) = dev.cached_text_format(
        tr.font_size,
        weight_code,
        tr.align,
        tr.valign_top,
        tr.wrap,
        tr.ellipsis,
    ) {
        let col = argb_to_d2d_color(color_argb);
        if let Some(br) = dev.solid_brush(&col) {
            let wide: Vec<u16> = tr.text.encode_utf16().collect();
            let rc = D2D_RECT_F {
                left: ox + tr.left,
                top: oy + tr.top,
                right: ox + tr.right,
                bottom: oy + tr.bottom,
            };
            unsafe {
                dev.d2d_context.DrawText(
                    &wide,
                    &fmt,
                    &rc,
                    &br,
                    text_opts,
                    DWRITE_MEASURING_MODE_NATURAL,
                );
            }
        }
    }
}

unsafe fn draw_legible_text_with_shadow(
    dev: &SharedGfxDevices,
    ox: f32,
    oy: f32,
    lt: &OverlayLegibleText,
    text_opts: D2D1_DRAW_TEXT_OPTIONS,
) {
    let tr = &lt.text;
    if tr.text.is_empty() || tr.right <= tr.left || tr.bottom <= tr.top {
        return;
    }

    let weight_code = if tr.bold { 2 } else { 0 };
    let Some(fmt) = dev.cached_text_format(
        tr.font_size,
        weight_code,
        tr.align,
        tr.valign_top,
        tr.wrap,
        tr.ellipsis,
    ) else {
        return;
    };

    let wide: Vec<u16> = tr.text.encode_utf16().collect();
    let max_w = (tr.right - tr.left).max(0.0);
    let max_h = (tr.bottom - tr.top).max(0.0);
    let Ok(layout) = (unsafe { dev.dwrite_factory.CreateTextLayout(&wide, &fmt, max_w, max_h) }) else {
        return;
    };

    let fg_col = argb_to_d2d_color(tr.color_argb);
    let Some(br) = dev.solid_brush(&fg_col) else {
        return;
    };

    let base_x = ox + tr.left;
    let base_y = oy + tr.top;
    let has_shadow = (lt.shadow_argb >> 24) > 0 && lt.shadow_blur_px > 0.05;
    if has_shadow {
        let shadow_opts =
            D2D1_DRAW_TEXT_OPTIONS(text_opts.0 & !D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT.0);
        let s = lt.shadow_blur_px.clamp(0.6, 3.6) / 1.65;
        let dy = lt.shadow_offset_y.clamp(-4.0, 6.0);
        let base_a = ((lt.shadow_argb >> 24) & 0xFF) as f32 / 255.0;
        let mut sh_col = argb_to_d2d_color(lt.shadow_argb);

        // Outer soft halo: 4 tight diagonal taps in logical pixels (draw_xf already carries SSAA).
        sh_col.a = (base_a * 0.16).clamp(0.0, 1.0);
        let rx = 0.95 * s;
        let ry = 0.85 * s;
        let outer_taps = [
            (-rx, dy * 1.10 - ry * 0.45),
            (rx, dy * 1.10 - ry * 0.45),
            (-rx * 0.85, dy * 1.10 + ry * 0.95),
            (rx * 0.85, dy * 1.10 + ry * 0.95),
        ];
        unsafe {
            br.SetColor(&sh_col);
            for (tx, ty) in outer_taps {
                dev.d2d_context.DrawTextLayout(
                    Vector2 { X: base_x + tx, Y: base_y + ty },
                    &layout,
                    &br,
                    shadow_opts,
                );
            }

            // Tight contact core: 1 tap anchoring glyph edges on pure #FFFFFF.
            sh_col.a = (base_a * 0.48).clamp(0.0, 1.0);
            br.SetColor(&sh_col);
            dev.d2d_context.DrawTextLayout(
                Vector2 { X: base_x, Y: base_y + dy },
                &layout,
                &br,
                shadow_opts,
            );

            br.SetColor(&fg_col);
        }
    }

    unsafe {
        dev.d2d_context.DrawTextLayout(
            Vector2 { X: base_x, Y: base_y },
            &layout,
            &br,
            text_opts,
        );
    }
}

/// Compute the row-major 2D affine matrix `[M11, M12, M21, M22, M31, M32]` that scales uniformly
/// around `(pivot_x, pivot_y)` by `scale` and adds a vertical translation of `offset_y_px`.
///
/// Using Direct2D / DirectComposition row-vector convention:
/// `x' = x * M11 + y * M21 + M31`, `y' = x * M12 + y * M22 + M32`.
/// The pivot `(pivot_x, pivot_y)` maps exactly to `(pivot_x, pivot_y + offset_y_px)`.
#[inline]
pub fn compute_entrance_matrix_3x2(
    scale: f32,
    offset_y_px: f32,
    pivot_x: f32,
    pivot_y: f32,
) -> [f32; 6] {
    let inv = 1.0 - scale;
    [
        scale,
        0.0,
        0.0,
        scale,
        pivot_x * inv,
        pivot_y * inv + offset_y_px,
    ]
}

#[inline]
pub(crate) fn matrix4x4_approx_eq(a: &Matrix4x4, b: &Matrix4x4, eps: f32) -> bool {
    (a.M11 - b.M11).abs() <= eps
        && (a.M12 - b.M12).abs() <= eps
        && (a.M13 - b.M13).abs() <= eps
        && (a.M14 - b.M14).abs() <= eps
        && (a.M21 - b.M21).abs() <= eps
        && (a.M22 - b.M22).abs() <= eps
        && (a.M23 - b.M23).abs() <= eps
        && (a.M24 - b.M24).abs() <= eps
        && (a.M31 - b.M31).abs() <= eps
        && (a.M32 - b.M32).abs() <= eps
        && (a.M33 - b.M33).abs() <= eps
        && (a.M34 - b.M34).abs() <= eps
        && (a.M41 - b.M41).abs() <= eps
        && (a.M42 - b.M42).abs() <= eps
        && (a.M43 - b.M43).abs() <= eps
        && (a.M44 - b.M44).abs() <= eps
}

#[inline]
pub(crate) fn compute_desired_visual_fold_matrix(
    baked_fold_matrix: Option<&Matrix4x4>,
    target_fold_matrix: Option<&Matrix4x4>,
) -> Option<Matrix4x4> {
    match (baked_fold_matrix, target_fold_matrix) {
        (Some(baked), Some(target)) => {
            if matrix4x4_approx_eq(baked, target, 1e-5) {
                None
            } else {
                compute_relative_fold_delta_matrix(baked, Some(target)).or(Some(*target))
            }
        }
        (Some(baked), None) => compute_relative_fold_delta_matrix(baked, None),
        (None, Some(target)) => Some(*target),
        (None, None) => None,
    }
}

#[inline]
pub(crate) fn should_skip_visual_fold_update(
    applied_visual_fold_matrix: Option<&Matrix4x4>,
    desired_visual_fold_matrix: Option<&Matrix4x4>,
    has_effect_and_transform: bool,
    last_applied_scale: f32,
    current_scale: f32,
    last_applied_opacity: f32,
    current_opacity: f32,
) -> bool {
    match (applied_visual_fold_matrix, desired_visual_fold_matrix) {
        (None, None) => current_scale <= 1.01,
        (Some(prev), Some(next)) => {
            has_effect_and_transform
                && (last_applied_scale - current_scale).abs() <= 1e-5
                && (last_applied_opacity - current_opacity).abs() <= 1e-5
                && matrix4x4_approx_eq(prev, next, 1e-5)
        }
        _ => false,
    }
}

#[inline]
pub(crate) fn evaluate_bake_plan(
    fold_active: bool,
    interactive_fold_active: bool,
    corner_radius_px: f32,
    last_fold_matrix: Option<&Matrix4x4>,
    primitives: &[OverlayPrimitive<'_>],
) -> Option<(Matrix4x4, TightCardBounds)> {
    if !fold_active || interactive_fold_active || corner_radius_px > 0.5 {
        return None;
    }
    let fold_mat = last_fold_matrix.copied()?;
    if !is_non_identity_invertible_fold(&fold_mat) {
        return None;
    }
    let bounds = compute_tight_card_bounds(primitives)?;
    Some((fold_mat, bounds))
}

#[cfg(test)]
#[inline]
pub(crate) fn should_skip_spatial_fold_3d_update(
    fold_active: bool,
    has_effect_and_transform: bool,
    last_fold_matrix: Option<&Matrix4x4>,
    new_matrix: &Matrix4x4,
    last_applied_scale: f32,
    current_scale: f32,
    last_applied_opacity: f32,
    current_opacity: f32,
) -> bool {
    fold_active
        && has_effect_and_transform
        && (last_applied_scale - current_scale).abs() <= 1e-5
        && (last_applied_opacity - current_opacity).abs() <= 1e-5
        && last_fold_matrix.is_some_and(|prev| matrix4x4_approx_eq(prev, new_matrix, 1e-5))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FgCacheKey {
    pub surf_w: i32,
    pub surf_h: i32,
    pub scale_bits: u32,
    pub fold_active: bool,
    pub primitives_hash: u64,
}

#[inline]
fn fnv_mix_u64(hash: &mut u64, v: u64) {
    *hash = (*hash ^ v).wrapping_mul(1099511628211);
}

#[inline]
fn fnv_mix_f32(hash: &mut u64, v: f32) {
    // Normalize -0.0 to +0.0 so bit hashes are deterministic across signed zeros.
    let bits = if v == 0.0 { 0u32 } else { v.to_bits() };
    fnv_mix_u64(hash, bits as u64);
}

fn fnv_mix_bytes_fast(hash: &mut u64, bytes: &[u8]) {
    fnv_mix_u64(hash, bytes.len() as u64);
    let len = bytes.len();
    if len == 0 {
        return;
    }
    // Hash every 8-byte word for typical icons/strings (<= 64 KiB); stride 4 words for huge bitmaps.
    let word_stride = if len <= 65_536 { 8 } else { 32 };
    let mut off = 0usize;
    while off + 8 <= len {
        let w = u64::from_le_bytes([
            bytes[off],
            bytes[off + 1],
            bytes[off + 2],
            bytes[off + 3],
            bytes[off + 4],
            bytes[off + 5],
            bytes[off + 6],
            bytes[off + 7],
        ]);
        fnv_mix_u64(hash, w);
        off += word_stride;
    }
    let tail_start = len.saturating_sub(8);
    for &b in &bytes[tail_start..] {
        fnv_mix_u64(hash, b as u64);
    }
}

/// Computes a deterministic 64-bit fingerprint over an ordered slice of foreground `OverlayPrimitive`s.
/// Returns `None` if `PushClip`/`PopClip` is unbalanced so clip state can never leak across cached layers.
pub(crate) fn compute_foreground_primitives_hash(primitives: &[OverlayPrimitive<'_>]) -> Option<u64> {
    let mut hash: u64 = 14695981039346656037;
    fnv_mix_u64(&mut hash, primitives.len() as u64);
    let mut clip_depth: i32 = 0;

    for item in primitives {
        match item {
            OverlayPrimitive::Bitmap(b) => {
                fnv_mix_u64(&mut hash, 1);
                fnv_mix_u64(&mut hash, ((b.src_w as u64) << 32) | (b.src_h as u64));
                if let Some((l, t, r, bot)) = b.src_rect {
                    fnv_mix_u64(&mut hash, 1);
                    fnv_mix_f32(&mut hash, l);
                    fnv_mix_f32(&mut hash, t);
                    fnv_mix_f32(&mut hash, r);
                    fnv_mix_f32(&mut hash, bot);
                } else {
                    fnv_mix_u64(&mut hash, 0);
                }
                fnv_mix_f32(&mut hash, b.dst_left);
                fnv_mix_f32(&mut hash, b.dst_top);
                fnv_mix_f32(&mut hash, b.dst_right);
                fnv_mix_f32(&mut hash, b.dst_bottom);
                fnv_mix_f32(&mut hash, b.opacity);
                fnv_mix_bytes_fast(&mut hash, b.pbgra);
            }
            OverlayPrimitive::RoundedRect(r) => {
                fnv_mix_u64(&mut hash, 2);
                fnv_mix_f32(&mut hash, r.left);
                fnv_mix_f32(&mut hash, r.top);
                fnv_mix_f32(&mut hash, r.right);
                fnv_mix_f32(&mut hash, r.bottom);
                fnv_mix_f32(&mut hash, r.radius);
                fnv_mix_u64(&mut hash, ((r.fill_argb as u64) << 32) | (r.border_argb as u64));
                fnv_mix_f32(&mut hash, r.border_width);
            }
            OverlayPrimitive::Ellipse(e) => {
                fnv_mix_u64(&mut hash, 3);
                fnv_mix_f32(&mut hash, e.cx);
                fnv_mix_f32(&mut hash, e.cy);
                fnv_mix_f32(&mut hash, e.rx);
                fnv_mix_f32(&mut hash, e.ry);
                fnv_mix_u64(&mut hash, ((e.fill_argb as u64) << 32) | (e.border_argb as u64));
                fnv_mix_f32(&mut hash, e.border_width);
            }
            OverlayPrimitive::RadialGlow {
                cx,
                cy,
                rx,
                ry,
                inner_argb,
                mid_argb,
                outer_argb,
            } => {
                fnv_mix_u64(&mut hash, 4);
                fnv_mix_f32(&mut hash, *cx);
                fnv_mix_f32(&mut hash, *cy);
                fnv_mix_f32(&mut hash, *rx);
                fnv_mix_f32(&mut hash, *ry);
                fnv_mix_u64(&mut hash, ((*inner_argb as u64) << 32) | (*mid_argb as u64));
                fnv_mix_u64(&mut hash, *outer_argb as u64);
            }
            OverlayPrimitive::Line(l) => {
                fnv_mix_u64(&mut hash, 5);
                fnv_mix_f32(&mut hash, l.x1);
                fnv_mix_f32(&mut hash, l.y1);
                fnv_mix_f32(&mut hash, l.x2);
                fnv_mix_f32(&mut hash, l.y2);
                fnv_mix_u64(&mut hash, l.color_argb as u64);
                fnv_mix_f32(&mut hash, l.stroke_width);
            }
            OverlayPrimitive::Triangle(t) => {
                fnv_mix_u64(&mut hash, 6);
                fnv_mix_f32(&mut hash, t.x0);
                fnv_mix_f32(&mut hash, t.y0);
                fnv_mix_f32(&mut hash, t.x1);
                fnv_mix_f32(&mut hash, t.y1);
                fnv_mix_f32(&mut hash, t.x2);
                fnv_mix_f32(&mut hash, t.y2);
                fnv_mix_u64(&mut hash, t.fill_argb as u64);
            }
            OverlayPrimitive::Text(tr) => {
                fnv_mix_u64(&mut hash, 7);
                fnv_mix_bytes_fast(&mut hash, tr.text.as_bytes());
                fnv_mix_f32(&mut hash, tr.left);
                fnv_mix_f32(&mut hash, tr.top);
                fnv_mix_f32(&mut hash, tr.right);
                fnv_mix_f32(&mut hash, tr.bottom);
                fnv_mix_f32(&mut hash, tr.font_size);
                fnv_mix_u64(&mut hash, tr.color_argb as u64);
                let flags = (tr.bold as u64)
                    | ((tr.valign_top as u64) << 1)
                    | ((tr.wrap as u64) << 2)
                    | ((tr.ellipsis as u64) << 3)
                    | ((match tr.align {
                        OverlayTextAlign::Leading => 0u64,
                        OverlayTextAlign::Center => 1u64,
                        OverlayTextAlign::Trailing => 2u64,
                    }) << 4);
                fnv_mix_u64(&mut hash, flags);
            }
            OverlayPrimitive::LegibleText(lt) => {
                fnv_mix_u64(&mut hash, 8);
                let tr = &lt.text;
                fnv_mix_bytes_fast(&mut hash, tr.text.as_bytes());
                fnv_mix_f32(&mut hash, tr.left);
                fnv_mix_f32(&mut hash, tr.top);
                fnv_mix_f32(&mut hash, tr.right);
                fnv_mix_f32(&mut hash, tr.bottom);
                fnv_mix_f32(&mut hash, tr.font_size);
                fnv_mix_u64(&mut hash, ((tr.color_argb as u64) << 32) | (lt.shadow_argb as u64));
                fnv_mix_f32(&mut hash, lt.shadow_blur_px);
                fnv_mix_f32(&mut hash, lt.shadow_offset_y);
                let flags = (tr.bold as u64)
                    | ((tr.valign_top as u64) << 1)
                    | ((tr.wrap as u64) << 2)
                    | ((tr.ellipsis as u64) << 3)
                    | ((match tr.align {
                        OverlayTextAlign::Leading => 0u64,
                        OverlayTextAlign::Center => 1u64,
                        OverlayTextAlign::Trailing => 2u64,
                    }) << 4);
                fnv_mix_u64(&mut hash, flags);
            }
            OverlayPrimitive::PrismaticRim(pr) => {
                fnv_mix_u64(&mut hash, 9);
                fnv_mix_f32(&mut hash, pr.x);
                fnv_mix_f32(&mut hash, pr.y);
                fnv_mix_f32(&mut hash, pr.w);
                fnv_mix_f32(&mut hash, pr.h);
                fnv_mix_f32(&mut hash, pr.radius);
                fnv_mix_f32(&mut hash, pr.stroke_width);
                fnv_mix_f32(&mut hash, pr.halo_width);
                fnv_mix_f32(&mut hash, pr.bg_luma);
                fnv_mix_f32(&mut hash, pr.rim.intensity);
                fnv_mix_f32(&mut hash, pr.rim.hover_boost);
                fnv_mix_f32(&mut hash, pr.rim.yaw_deg);
                fnv_mix_f32(&mut hash, pr.rim.pitch_deg);
                fnv_mix_f32(&mut hash, pr.rim.norm_x);
                fnv_mix_f32(&mut hash, pr.rim.norm_y);
                fnv_mix_u64(&mut hash, pr.rim.vector_rim_mode as u64);
            }
            OverlayPrimitive::PushClip {
                left,
                top,
                right,
                bottom,
            } => {
                clip_depth += 1;
                fnv_mix_u64(&mut hash, 10);
                fnv_mix_f32(&mut hash, *left);
                fnv_mix_f32(&mut hash, *top);
                fnv_mix_f32(&mut hash, *right);
                fnv_mix_f32(&mut hash, *bottom);
            }
            OverlayPrimitive::PopClip => {
                clip_depth -= 1;
                if clip_depth < 0 {
                    return None;
                }
                fnv_mix_u64(&mut hash, 11);
            }
        }
    }

    if clip_depth != 0 {
        return None;
    }
    Some(if hash == 0 { 1 } else { hash })
}

/// Selects Direct2D bitmap interpolation mode strictly from surface supersampling scale.
/// At 1× native resolution (`surface_scale <= 1.01`), `LINEAR` is used even when 3D spatial
/// fold is active because DComp applies the 3D transform on hardware and 16-tap bicubic
/// resampling on 1:1 bitmaps (especially on WARP / D2D software fallback) wastes CPU.
#[inline]
pub(crate) fn fg_bitmap_interpolation_mode(surface_scale: f32) -> D2D1_INTERPOLATION_MODE {
    if surface_scale > 1.01 {
        D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC
    } else {
        D2D1_INTERPOLATION_MODE_LINEAR
    }
}

/// Shared Direct2D primitive rasterizer used identically for both direct target draws and the
/// cached transparent offscreen foreground layer.
pub(crate) unsafe fn draw_overlay_primitive_slice(
    dev: &SharedGfxDevices,
    primitives: &[OverlayPrimitive<'_>],
    bmp_interp: D2D1_INTERPOLATION_MODE,
    text_opts: D2D1_DRAW_TEXT_OPTIONS,
    fold_active: bool,
    card_opacity: f32,
) {
    let ox = 0.0f32;
    let oy = 0.0f32;
    let mut clip_depth: usize = 0;

    for item in primitives {
        match item {
            OverlayPrimitive::PushClip {
                left,
                top,
                right,
                bottom,
            } => {
                let rc = D2D_RECT_F {
                    left: ox + *left,
                    top: oy + *top,
                    right: ox + *right,
                    bottom: oy + *bottom,
                };
                unsafe {
                    dev.d2d_context
                        .PushAxisAlignedClip(&rc, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                }
                clip_depth += 1;
            }
            OverlayPrimitive::PopClip => {
                if clip_depth > 0 {
                    unsafe {
                        dev.d2d_context.PopAxisAlignedClip();
                    }
                    clip_depth -= 1;
                }
            }
            OverlayPrimitive::Bitmap(b) => {
                if let Some(src_bmp) = create_d2d_bitmap_from_pbgra(
                    &dev.d2d_context,
                    b.pbgra,
                    b.src_w,
                    b.src_h,
                ) {
                    let dst_rc = D2D_RECT_F {
                        left: ox + b.dst_left,
                        top: oy + b.dst_top,
                        right: ox + b.dst_right,
                        bottom: oy + b.dst_bottom,
                    };
                    let src_rc = b.src_rect.map(|(l, t, r, bot)| D2D_RECT_F {
                        left: l,
                        top: t,
                        right: r,
                        bottom: bot,
                    });
                    unsafe {
                        dev.d2d_context.DrawBitmap(
                            &src_bmp,
                            Some(&dst_rc),
                            b.opacity.clamp(0.0, 1.0),
                            bmp_interp,
                            src_rc.as_ref().map(|r| r as *const D2D_RECT_F),
                            None,
                        );
                    }
                }
            }
            OverlayPrimitive::RoundedRect(r) => {
                let rect = D2D_RECT_F {
                    left: ox + r.left,
                    top: oy + r.top,
                    right: ox + r.right,
                    bottom: oy + r.bottom,
                };
                let sharp = !r.radius.is_finite() || r.radius <= 0.01;
                let rr = D2D1_ROUNDED_RECT {
                    rect,
                    radiusX: if sharp { 0.0 } else { r.radius },
                    radiusY: if sharp { 0.0 } else { r.radius },
                };
                if (r.fill_argb >> 24) > 0 {
                    let fc = argb_to_d2d_color(r.fill_argb);
                    if let Some(br) = dev.solid_brush(&fc) {
                        unsafe {
                            if sharp {
                                dev.d2d_context.FillRectangle(&rect, &br);
                            } else {
                                dev.d2d_context.FillRoundedRectangle(&rr, &br);
                            }
                        }
                    }
                }
                if r.border_width > 0.05 && (r.border_argb >> 24) > 0 {
                    let bc = argb_to_d2d_color(r.border_argb);
                    if let Some(br) = dev.solid_brush(&bc) {
                        unsafe {
                            if sharp {
                                dev.d2d_context.DrawRectangle(&rect, &br, r.border_width, None);
                            } else {
                                dev.d2d_context
                                    .DrawRoundedRectangle(&rr, &br, r.border_width, None);
                            }
                        }
                    }
                }
            }
            OverlayPrimitive::Ellipse(e) => {
                let el = D2D1_ELLIPSE {
                    point: Vector2 {
                        X: ox + e.cx,
                        Y: oy + e.cy,
                    },
                    radiusX: e.rx,
                    radiusY: e.ry,
                };
                if (e.fill_argb >> 24) > 0 {
                    let fc = argb_to_d2d_color(e.fill_argb);
                    if let Some(br) = dev.solid_brush(&fc) {
                        unsafe {
                            dev.d2d_context.FillEllipse(&el, &br);
                        }
                    }
                }
                if e.border_width > 0.05 && (e.border_argb >> 24) > 0 {
                    let bc = argb_to_d2d_color(e.border_argb);
                    if let Some(br) = dev.solid_brush(&bc) {
                        unsafe {
                            dev.d2d_context.DrawEllipse(&el, &br, e.border_width, None);
                        }
                    }
                }
            }
            OverlayPrimitive::RadialGlow {
                cx,
                cy,
                rx,
                ry,
                inner_argb,
                mid_argb,
                outer_argb,
            } => unsafe {
                draw_overlay_radial_glow(
                    &dev.d2d_context,
                    ox,
                    oy,
                    *cx,
                    *cy,
                    *rx,
                    *ry,
                    *inner_argb,
                    *mid_argb,
                    *outer_argb,
                );
            },
            OverlayPrimitive::Line(l) => {
                if l.stroke_width > 0.05 && (l.color_argb >> 24) > 0 {
                    let lc = argb_to_d2d_color(l.color_argb);
                    if let Some(br) = dev.solid_brush(&lc) {
                        unsafe {
                            dev.d2d_context.DrawLine(
                                Vector2 {
                                    X: ox + l.x1,
                                    Y: oy + l.y1,
                                },
                                Vector2 {
                                    X: ox + l.x2,
                                    Y: oy + l.y2,
                                },
                                &br,
                                l.stroke_width,
                                None,
                            );
                        }
                    }
                }
            }
            OverlayPrimitive::Triangle(t) => {
                if (t.fill_argb >> 24) > 0 {
                    unsafe {
                        if let Ok(path) = dev.d2d_factory.CreatePathGeometry() {
                            if let Ok(sink) = path.Open() {
                                sink.SetFillMode(D2D1_FILL_MODE_WINDING);
                                sink.BeginFigure(
                                    Vector2 {
                                        X: ox + t.x0,
                                        Y: oy + t.y0,
                                    },
                                    D2D1_FIGURE_BEGIN_FILLED,
                                );
                                sink.AddLines(&[
                                    Vector2 {
                                        X: ox + t.x1,
                                        Y: oy + t.y1,
                                    },
                                    Vector2 {
                                        X: ox + t.x2,
                                        Y: oy + t.y2,
                                    },
                                ]);
                                sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                                if sink.Close().is_ok() {
                                    let fc = argb_to_d2d_color(t.fill_argb);
                                    if let Some(br) = dev.solid_brush(&fc) {
                                        dev.d2d_context.FillGeometry(&path, &br, None);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            OverlayPrimitive::PrismaticRim(pr) => unsafe {
                draw_overlay_prismatic_rim(&dev.d2d_context, ox, oy, pr, fold_active, card_opacity);
            },
            OverlayPrimitive::Text(tr) => unsafe {
                draw_rich_text_raw(dev, tr, ox, oy, tr.color_argb, text_opts);
            },
            OverlayPrimitive::LegibleText(lt) => unsafe {
                draw_legible_text_with_shadow(dev, ox, oy, lt, text_opts);
            },
        }
    }

    while clip_depth > 0 {
        unsafe {
            dev.d2d_context.PopAxisAlignedClip();
        }
        clip_depth -= 1;
    }
}

#[derive(Default)]
struct FgCacheSlot {
    bmp: Option<ID2D1Bitmap1>,
    w: i32,
    h: i32,
    key: Option<FgCacheKey>,
    pending_key: Option<FgCacheKey>,
}

// Safety: `ID2D1Bitmap1` is only mutated/dropped while holding `SHARED_GFX` or `FgCacheSlot` lock.
unsafe impl Send for FgCacheSlot {}

impl FgCacheSlot {
    fn clear(&mut self) {
        self.bmp = None;
        self.w = 0;
        self.h = 0;
        self.key = None;
        self.pending_key = None;
    }
}

static FG_CACHE_REGISTRY: Mutex<Vec<Weak<Mutex<FgCacheSlot>>>> = Mutex::new(Vec::new());

fn new_registered_fg_cache() -> Arc<Mutex<FgCacheSlot>> {
    let slot = Arc::new(Mutex::new(FgCacheSlot::default()));
    if let Ok(mut reg) = FG_CACHE_REGISTRY.lock() {
        reg.retain(|w| w.strong_count() > 0);
        reg.push(Arc::downgrade(&slot));
    }
    slot
}

/// Safely releases all idle offscreen foreground caches (`fg_cache_bmp`, `fg_cache_key`,
/// `fg_pending_key`) across all registered `DCompSurfaceHost` instances without ever touching
/// `self.surface` (zero white flash, zero latency, safe to call repeatedly during full-screen
/// occlusion, lock screen, or sleep).
pub fn dcomp_trim_fg_caches_all() {
    let active_slots: Vec<Arc<Mutex<FgCacheSlot>>> = match FG_CACHE_REGISTRY.lock() {
        Ok(mut reg) => {
            let mut live = Vec::with_capacity(reg.len());
            reg.retain(|w| match w.upgrade() {
                Some(arc) => {
                    live.push(arc);
                    true
                }
                None => false,
            });
            live
        }
        Err(_) => return,
    };
    if active_slots.is_empty() {
        return;
    }
    // Serialize COM `ID2D1Bitmap1` drops with single-threaded D2D1/D3D11 device access.
    let _gfx_guard = SHARED_GFX.lock();
    for slot in active_slots {
        if let Ok(mut fg) = slot.lock() {
            fg.clear();
        }
    }
}

/// Hardware DirectComposition PBGRA surface presenter bound to a single HWND (`WS_EX_NOREDIRECTIONBITMAP`).
pub struct DCompSurfaceHost {
    hwnd: HWND,
    generation: u64,
    target: Option<IDCompositionTarget>,
    visual: Option<IDCompositionVisual>,
    clip: Option<IDCompositionRectangleClip>,
    effect_group: Option<IDCompositionEffectGroup>,
    fold_transform3d: Option<IDCompositionMatrixTransform3D>,
    last_fold_matrix: Option<Matrix4x4>,
    baked_fold_matrix: Option<Matrix4x4>,
    applied_visual_fold_matrix: Option<Matrix4x4>,
    interactive_fold_active: bool,
    last_applied_fold_scale: f32,
    last_applied_fold_opacity: f32,
    surface: Option<IDCompositionSurface>,
    surf_w: i32,
    surf_h: i32,
    surface_scale: f32,
    has_committed_once: bool,
    entrance_active: bool,
    fold_active: bool,
    entrance_opacity: f32,
    fg_cache: Arc<Mutex<FgCacheSlot>>,
}

// Safety: Owned per-window on UI thread or guarded by mutex.
unsafe impl Send for DCompSurfaceHost {}

impl DCompSurfaceHost {
    pub fn create(hwnd: HWND) -> Option<Self> {
        if hwnd.0.is_null() {
            return None;
        }
        let mut host = Self {
            hwnd,
            generation: 0,
            target: None,
            visual: None,
            clip: None,
            effect_group: None,
            fold_transform3d: None,
            last_fold_matrix: None,
            baked_fold_matrix: None,
            applied_visual_fold_matrix: None,
            interactive_fold_active: false,
            last_applied_fold_scale: 0.0,
            last_applied_fold_opacity: -1.0,
            surface: None,
            surf_w: 0,
            surf_h: 0,
            surface_scale: 1.0,
            has_committed_once: false,
            entrance_active: false,
            fold_active: false,
            entrance_opacity: 1.0,
            fg_cache: new_registered_fg_cache(),
        };
        if host.ensure_bound() {
            Some(host)
        } else {
            None
        }
    }

    #[inline]
    fn desired_surface_scale(&self, _logical_w: i32, _logical_h: i32) -> f32 {
        // Native 1× surface scale eliminates 2:1 bilinear point-skipping aliasing under
        // DirectComposition 3D perspective transforms and saves 75% surface & fg_cache RAM.
        1.0
    }

    fn reset_device_state(&mut self) {
        self.generation = 0;
        self.surface = None;
        self.fold_transform3d = None;
        self.last_fold_matrix = None;
        self.baked_fold_matrix = None;
        self.applied_visual_fold_matrix = None;
        self.interactive_fold_active = false;
        self.last_applied_fold_scale = 0.0;
        self.last_applied_fold_opacity = -1.0;
        self.effect_group = None;
        self.clip = None;
        self.visual = None;
        self.target = None;
        self.surf_w = 0;
        self.surf_h = 0;
        self.surface_scale = 1.0;
        self.has_committed_once = false;
        self.entrance_active = false;
        self.fold_active = false;
        self.entrance_opacity = 1.0;
        if let Ok(mut fg) = self.fg_cache.lock() {
            fg.clear();
        }
    }

    /// Synchronizes `IDCompositionMatrixTransform3D` and `IDCompositionEffectGroup` on `self.visual`
    /// to match `visual_mat` right before `Commit()`, deduplicating against `applied_visual_fold_matrix`
    /// and preserving `effect_group` whenever entrance opacity is active (`< 0.999` or `entrance_active`).
    fn apply_visual_fold_matrix_unlocked(
        &mut self,
        dev: &SharedGfxDevices,
        visual_mat: Option<&Matrix4x4>,
    ) -> Result<(), windows::core::Error> {
        let Some(visual) = self.visual.as_ref() else {
            return Ok(());
        };
        if should_skip_visual_fold_update(
            self.applied_visual_fold_matrix.as_ref(),
            visual_mat,
            self.effect_group.is_some() && self.fold_transform3d.is_some(),
            self.last_applied_fold_scale,
            self.surface_scale,
            self.last_applied_fold_opacity,
            self.entrance_opacity,
        ) {
            return Ok(());
        }

        if let Some(base_mat) = visual_mat {
            if self.effect_group.is_none() {
                let eg = unsafe { dev.dcomp_device.CreateEffectGroup()? };
                self.effect_group = Some(eg);
            }
            if self.fold_transform3d.is_none() {
                let t3d = unsafe { dev.dcomp_device.CreateMatrixTransform3D()? };
                self.fold_transform3d = Some(t3d);
            }
            let effective = supersampled_fold_matrix(self.surface_scale, base_mat);
            let eg = self.effect_group.as_ref().unwrap();
            let t3d = self.fold_transform3d.as_ref().unwrap();
            unsafe {
                t3d.SetMatrix(&effective as *const Matrix4x4)?;
                eg.SetOpacity2(self.entrance_opacity)?;
                eg.SetTransform3D(t3d)?;
                visual.SetEffect(eg)?;
            }
            self.applied_visual_fold_matrix = Some(*base_mat);
            self.last_applied_fold_scale = self.surface_scale;
            self.last_applied_fold_opacity = self.entrance_opacity;
        } else if self.surface_scale > 1.01 {
            if self.effect_group.is_none() {
                let eg = unsafe { dev.dcomp_device.CreateEffectGroup()? };
                self.effect_group = Some(eg);
            }
            if self.fold_transform3d.is_none() {
                let t3d = unsafe { dev.dcomp_device.CreateMatrixTransform3D()? };
                self.fold_transform3d = Some(t3d);
            }
            let inv = 1.0 / self.surface_scale;
            let s_mat = scale_4x4(inv, inv, 1.0);
            let eg = self.effect_group.as_ref().unwrap();
            let t3d = self.fold_transform3d.as_ref().unwrap();
            unsafe {
                t3d.SetMatrix(&s_mat as *const Matrix4x4)?;
                eg.SetOpacity2(self.entrance_opacity)?;
                eg.SetTransform3D(t3d)?;
                visual.SetEffect(eg)?;
            }
            self.applied_visual_fold_matrix = None;
            self.last_applied_fold_scale = self.surface_scale;
            self.last_applied_fold_opacity = self.entrance_opacity;
        } else {
            unsafe {
                if let Some(eg) = self.effect_group.as_ref() {
                    eg.SetTransform3D(None)?;
                    if self.entrance_active || self.entrance_opacity < 0.999 {
                        eg.SetOpacity2(self.entrance_opacity)?;
                        visual.SetEffect(eg)?;
                    } else {
                        visual.SetEffect(None)?;
                    }
                } else if !self.entrance_active && self.entrance_opacity >= 0.999 {
                    visual.SetEffect(None)?;
                }
            }
            self.applied_visual_fold_matrix = None;
            self.last_applied_fold_scale = 0.0;
            self.last_applied_fold_opacity = self.entrance_opacity;
        }
        Ok(())
    }

    fn ensure_bound(&mut self) -> bool {
        with_shared_gfx(|dev| {
            if self.generation == dev.generation && self.target.is_some() && self.visual.is_some() {
                return true;
            }
            self.reset_device_state();

            // Disable DWM open/close transition animations on `WS_EX_NOREDIRECTIONBITMAP` overlays:
            // DWM's default popup fade/scale animation briefly composites an uninitialized black
            // backing frame when a DComp overlay first becomes visible.
            let disable_transitions: i32 = 1;
            unsafe {
                let _ = DwmSetWindowAttribute(
                    self.hwnd,
                    DWMWINDOWATTRIBUTE(3), // DWMWA_TRANSITIONS_FORCEDISABLED
                    &disable_transitions as *const i32 as *const c_void,
                    core::mem::size_of::<i32>() as u32,
                );
            }

            let target = match unsafe { dev.dcomp_device.CreateTargetForHwnd(self.hwnd, true) } {
                Ok(t) => t,
                Err(_) => return false,
            };
            let visual = match unsafe { dev.dcomp_device.CreateVisual() } {
                Ok(v) => v,
                Err(_) => return false,
            };
            // Always enable bilinear filtering & soft anti-aliased edges so 3D perspective folds
            // render silky-smooth diagonal borders and crisp text without nearest-neighbor stairs.
            unsafe {
                let _ = visual.SetBitmapInterpolationMode(DCOMPOSITION_BITMAP_INTERPOLATION_MODE_LINEAR);
                let _ = visual.SetBorderMode(DCOMPOSITION_BORDER_MODE_SOFT);
            }
            let clip = unsafe { dev.dcomp_device.CreateRectangleClip().ok() };
            if unsafe { target.SetRoot(&visual) }.is_err() {
                return false;
            }
            self.generation = dev.generation;
            self.target = Some(target);
            self.visual = Some(visual);
            self.clip = clip;
            true
        })
        .unwrap_or(false)
    }

    /// Upload premultiplied BGRA8 pixels directly into the DComp hardware surface & commit.
    pub fn present_pbgra(
        &mut self,
        pbgra: &[u8],
        width: i32,
        height: i32,
        corner_radius_px: f32,
    ) -> bool {
        if width <= 0 || height <= 0 {
            return false;
        }
        let needed = (width as usize).saturating_mul(height as usize).saturating_mul(4);
        if pbgra.len() < needed {
            return false;
        }
        if !self.ensure_bound() {
            return false;
        }

        let res = with_shared_gfx(|dev| -> Result<(), windows::core::Error> {
            let visual = self
                .visual
                .as_ref()
                .ok_or_else(|| windows::core::Error::from_hresult(DXGI_ERROR_DEVICE_RESET))?;

            if self.surface.is_none() || self.surf_w != width || self.surf_h != height {
                let surf = unsafe {
                    dev.dcomp_device.CreateSurface(
                        width as u32,
                        height as u32,
                        DXGI_FORMAT_B8G8R8A8_UNORM,
                        DXGI_ALPHA_MODE_PREMULTIPLIED,
                    )?
                };
                unsafe { visual.SetContent(&surf)? };
                self.surface = Some(surf);
                self.surf_w = width;
                self.surf_h = height;
            }

            if corner_radius_px > 0.5 {
                if let Some(clip) = self.clip.as_ref() {
                    unsafe {
                        let _ = clip.SetLeft2(0.0);
                        let _ = clip.SetTop2(0.0);
                        let _ = clip.SetRight2(width as f32);
                        let _ = clip.SetBottom2(height as f32);
                        let _ = clip.SetTopLeftRadiusX2(corner_radius_px);
                        let _ = clip.SetTopLeftRadiusY2(corner_radius_px);
                        let _ = clip.SetTopRightRadiusX2(corner_radius_px);
                        let _ = clip.SetTopRightRadiusY2(corner_radius_px);
                        let _ = clip.SetBottomLeftRadiusX2(corner_radius_px);
                        let _ = clip.SetBottomLeftRadiusY2(corner_radius_px);
                        let _ = clip.SetBottomRightRadiusX2(corner_radius_px);
                        let _ = clip.SetBottomRightRadiusY2(corner_radius_px);
                        let _ = visual.SetClip(clip);
                    }
                }
            } else {
                unsafe {
                    let _ = visual.SetClip(None);
                }
            }

            let surf = self.surface.as_ref().unwrap();
            let mut offset = POINT::default();
            let dxgi_surf: IDXGISurface = unsafe { surf.BeginDraw(None, &mut offset)? };
            let upload_res: Result<(), windows::core::Error> = (|| {
                let tex: ID3D11Texture2D = dxgi_surf.cast()?;
                let dst_res: ID3D11Resource = tex.cast()?;

                let dst_box = windows::Win32::Graphics::Direct3D11::D3D11_BOX {
                    left: offset.x.max(0) as u32,
                    top: offset.y.max(0) as u32,
                    front: 0,
                    right: (offset.x.max(0) + width) as u32,
                    bottom: (offset.y.max(0) + height) as u32,
                    back: 1,
                };
                unsafe {
                    dev.d3d_context.UpdateSubresource(
                        &dst_res,
                        0,
                        Some(&dst_box),
                        pbgra.as_ptr() as *const c_void,
                        (width * 4) as u32,
                        0,
                    );
                }
                Ok(())
            })();
            drop(dxgi_surf);
            let end_res = unsafe { surf.EndDraw() };
            upload_res?;
            end_res?;
            self.baked_fold_matrix = None;
            self.surface_scale = 1.0;
            let desired_visual = self.last_fold_matrix;
            self.apply_visual_fold_matrix_unlocked(dev, desired_visual.as_ref())?;
            if !self.has_committed_once {
                unsafe {
                    dev.dcomp_device.Commit()?;
                    let _ = dev.dcomp_device.WaitForCommitCompletion();
                }
                self.has_committed_once = true;
            } else {
                dev.commit_or_defer()?;
            }
            Ok(())
        });

        match res {
            Some(Ok(())) => true,
            Some(Err(e)) if is_device_lost_hr(e.code()) => {
                invalidate_shared_graphics();
                self.reset_device_state();
                false
            }
            _ => false,
        }
    }

    /// Composite a premultiplied-BGRA glass backdrop plus vector rounded rects and DirectWrite text
    /// directly onto a transparent DirectComposition surface (zero GDI black corners!).
    #[allow(clippy::too_many_arguments)]
    pub fn present_overlay_scene(
        &mut self,
        backdrop_pbgra: Option<&[u8]>,
        width: i32,
        height: i32,
        corner_radius_px: f32,
        rects: &[OverlayRoundedRect],
        texts: &[OverlayTextRun],
    ) -> bool {
        if width <= 0 || height <= 0 {
            return false;
        }
        if let Some(px) = backdrop_pbgra {
            let needed = (width as usize).saturating_mul(height as usize).saturating_mul(4);
            if px.len() < needed {
                return false;
            }
        }
        if !self.ensure_bound() {
            return false;
        }

        let res = with_shared_gfx(|dev| -> Result<(), windows::core::Error> {
            let visual = self
                .visual
                .as_ref()
                .ok_or_else(|| windows::core::Error::from_hresult(DXGI_ERROR_DEVICE_RESET))?;

            if self.surface.is_none() || self.surf_w != width || self.surf_h != height {
                let surf = unsafe {
                    dev.dcomp_device.CreateSurface(
                        width as u32,
                        height as u32,
                        DXGI_FORMAT_B8G8R8A8_UNORM,
                        DXGI_ALPHA_MODE_PREMULTIPLIED,
                    )?
                };
                unsafe { visual.SetContent(&surf)? };
                self.surface = Some(surf);
                self.surf_w = width;
                self.surf_h = height;
            }

            if corner_radius_px > 0.5 {
                if let Some(clip) = self.clip.as_ref() {
                    unsafe {
                        let _ = clip.SetLeft2(0.0);
                        let _ = clip.SetTop2(0.0);
                        let _ = clip.SetRight2(width as f32);
                        let _ = clip.SetBottom2(height as f32);
                        let _ = clip.SetTopLeftRadiusX2(corner_radius_px);
                        let _ = clip.SetTopLeftRadiusY2(corner_radius_px);
                        let _ = clip.SetTopRightRadiusX2(corner_radius_px);
                        let _ = clip.SetTopRightRadiusY2(corner_radius_px);
                        let _ = clip.SetBottomLeftRadiusX2(corner_radius_px);
                        let _ = clip.SetBottomLeftRadiusY2(corner_radius_px);
                        let _ = clip.SetBottomRightRadiusX2(corner_radius_px);
                        let _ = clip.SetBottomRightRadiusY2(corner_radius_px);
                        let _ = visual.SetClip(clip);
                    }
                }
            } else {
                unsafe {
                    let _ = visual.SetClip(None);
                }
            }

            let surf = self.surface.as_ref().unwrap();
            let (target_bmp, off) = begin_d2d_surface_draw(surf, &dev.d2d_context)
                .ok_or_else(|| windows::core::Error::from_hresult(DXGI_ERROR_DEVICE_RESET))?;

            unsafe {
                dev.d2d_context.SetTarget(&target_bmp);
                dev.d2d_context.SetUnitMode(D2D1_UNIT_MODE_PIXELS);
                dev.d2d_context.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                dev.d2d_context.BeginDraw();
                dev.d2d_context.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));

                let ox = off.x as f32;
                let oy = off.y as f32;
                if let Some(px) = backdrop_pbgra {
                    if let Some(src_bmp) = create_d2d_bitmap_from_pbgra(
                        &dev.d2d_context,
                        px,
                        width as u32,
                        height as u32,
                    ) {
                        let dst_rc = D2D_RECT_F {
                            left: ox,
                            top: oy,
                            right: ox + width as f32,
                            bottom: oy + height as f32,
                        };
                        dev.d2d_context.DrawBitmap(
                            &src_bmp,
                            Some(&dst_rc),
                            1.0,
                            D2D1_INTERPOLATION_MODE_LINEAR,
                            None,
                            None,
                        );
                    }
                }

                for r in rects {
                    let rect = D2D_RECT_F {
                        left: ox + r.left,
                        top: oy + r.top,
                        right: ox + r.right,
                        bottom: oy + r.bottom,
                    };
                    let sharp = !r.radius.is_finite() || r.radius <= 0.01;
                    let rr = D2D1_ROUNDED_RECT {
                        rect,
                        radiusX: if sharp { 0.0 } else { r.radius },
                        radiusY: if sharp { 0.0 } else { r.radius },
                    };
                    if (r.fill_argb >> 24) > 0 {
                        let fc = argb_to_d2d_color(r.fill_argb);
                        if let Ok(br) = dev.d2d_context.CreateSolidColorBrush(&fc, None) {
                            if sharp {
                                dev.d2d_context.FillRectangle(&rect, &br);
                            } else {
                                dev.d2d_context.FillRoundedRectangle(&rr, &br);
                            }
                        }
                    }
                    if r.border_width > 0.1 && (r.border_argb >> 24) > 0 {
                        let bc = argb_to_d2d_color(r.border_argb);
                        if let Ok(br) = dev.d2d_context.CreateSolidColorBrush(&bc, None) {
                            if sharp {
                                dev.d2d_context.DrawRectangle(&rect, &br, r.border_width, None);
                            } else {
                                dev.d2d_context.DrawRoundedRectangle(&rr, &br, r.border_width, None);
                            }
                        }
                    }
                }

                for tr in texts {
                    if tr.text.is_empty() {
                        continue;
                    }
                    let weight = if tr.bold {
                        DWRITE_FONT_WEIGHT_SEMI_BOLD
                    } else {
                        DWRITE_FONT_WEIGHT_MEDIUM
                    };
                    if let Ok(fmt) = dev.dwrite_factory.CreateTextFormat(
                        w!("Microsoft YaHei UI"),
                        None,
                        weight,
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        tr.font_size.clamp(9.0, 32.0),
                        PCWSTR(w!("zh-CN").as_ptr()),
                    ) {
                        let _ = fmt.SetTextAlignment(match tr.align {
                            OverlayTextAlign::Leading => DWRITE_TEXT_ALIGNMENT_LEADING,
                            OverlayTextAlign::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                            OverlayTextAlign::Trailing => DWRITE_TEXT_ALIGNMENT_TRAILING,
                        });
                        let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                        let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                        if tr.ellipsis {
                            if let Ok(sign) = dev.dwrite_factory.CreateEllipsisTrimmingSign(&fmt) {
                                let trim = DWRITE_TRIMMING {
                                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                                    delimiter: 0,
                                    delimiterCount: 0,
                                };
                                let _ = fmt.SetTrimming(&trim, &sign);
                            }
                        }
                        let col = argb_to_d2d_color(tr.color_argb);
                        if let Ok(br) = dev.d2d_context.CreateSolidColorBrush(&col, None) {
                            let wide: Vec<u16> = tr.text.encode_utf16().collect();
                            let rc = D2D_RECT_F {
                                left: ox + tr.left,
                                top: oy + tr.top,
                                right: ox + tr.right,
                                bottom: oy + tr.bottom,
                            };
                            let text_opts = if self.fold_active {
                                D2D1_DRAW_TEXT_OPTIONS_CLIP
                                    | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT
                                    | D2D1_DRAW_TEXT_OPTIONS_NO_SNAP
                            } else {
                                D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT
                            };
                            dev.d2d_context.DrawText(
                                &wide,
                                &fmt,
                                &rc,
                                &br,
                                text_opts,
                                DWRITE_MEASURING_MODE_NATURAL,
                            );
                        }
                    }
                }

                let _ = dev.d2d_context.EndDraw(None, None);
                dev.d2d_context.SetTarget(None);
                drop(target_bmp);
                surf.EndDraw()?;
            }
            self.baked_fold_matrix = None;
            self.surface_scale = 1.0;
            let desired_visual = self.last_fold_matrix;
            self.apply_visual_fold_matrix_unlocked(dev, desired_visual.as_ref())?;
            if !self.has_committed_once {
                unsafe {
                    dev.dcomp_device.Commit()?;
                    let _ = dev.dcomp_device.WaitForCommitCompletion();
                }
                self.has_committed_once = true;
            } else {
                dev.commit_or_defer()?;
            }
            Ok(())
        });

        match res {
            Some(Ok(())) => true,
            Some(Err(e)) if is_device_lost_hr(e.code()) => {
                invalidate_shared_graphics();
                self.reset_device_state();
                false
            }
            _ => false,
        }
    }

    /// Present an ordered GPU Direct2D/DirectWrite primitive scene onto the DirectComposition surface.
    pub fn present_primitives(
        &mut self,
        width: i32,
        height: i32,
        corner_radius_px: f32,
        primitives: &[OverlayPrimitive<'_>],
    ) -> bool {
        if width <= 0 || height <= 0 {
            return false;
        }
        let ss = self.desired_surface_scale(width, height);
        // Zero-D2D fast path: when presenting a single full-frame opaque PBGRA bitmap at 1× scale
        // (e.g. Dock/TopBar wave frames without tooltip), upload directly via `UpdateSubresource`.
        if ss <= 1.01 && self.surface_scale <= 1.01 {
            if let [OverlayPrimitive::Bitmap(b)] = primitives {
                if b.src_rect.is_none()
                    && b.src_w == width as u32
                    && b.src_h == height as u32
                    && b.dst_left.abs() < 0.01
                    && b.dst_top.abs() < 0.01
                    && (b.dst_right - width as f32).abs() < 0.01
                    && (b.dst_bottom - height as f32).abs() < 0.01
                    && b.opacity >= 0.999
                {
                    return self.present_pbgra(b.pbgra, width, height, corner_radius_px);
                }
            }
        }
        if !self.ensure_bound() {
            return false;
        }
        let ss = self.desired_surface_scale(width, height);
        let surf_w = ((width as f32) * ss).round().max(1.0) as i32;
        let surf_h = ((height as f32) * ss).round().max(1.0) as i32;

        let res = with_shared_gfx(|dev| -> Result<(), windows::core::Error> {
            let visual = self
                .visual
                .as_ref()
                .ok_or_else(|| windows::core::Error::from_hresult(DXGI_ERROR_DEVICE_RESET))?;

            if self.surface.is_none() || self.surf_w != surf_w || self.surf_h != surf_h {
                let surf = unsafe {
                    dev.dcomp_device.CreateSurface(
                        surf_w as u32,
                        surf_h as u32,
                        DXGI_FORMAT_B8G8R8A8_UNORM,
                        DXGI_ALPHA_MODE_PREMULTIPLIED,
                    )?
                };
                unsafe { visual.SetContent(&surf)? };
                self.surface = Some(surf);
                self.surf_w = surf_w;
                self.surf_h = surf_h;
            }

            if corner_radius_px > 0.5 {
                if let Some(clip) = self.clip.as_ref() {
                    let clip_r = corner_radius_px * ss;
                    unsafe {
                        let _ = clip.SetLeft2(0.0);
                        let _ = clip.SetTop2(0.0);
                        let _ = clip.SetRight2(surf_w as f32);
                        let _ = clip.SetBottom2(surf_h as f32);
                        let _ = clip.SetTopLeftRadiusX2(clip_r);
                        let _ = clip.SetTopLeftRadiusY2(clip_r);
                        let _ = clip.SetTopRightRadiusX2(clip_r);
                        let _ = clip.SetTopRightRadiusY2(clip_r);
                        let _ = clip.SetBottomLeftRadiusX2(clip_r);
                        let _ = clip.SetBottomLeftRadiusY2(clip_r);
                        let _ = clip.SetBottomRightRadiusX2(clip_r);
                        let _ = clip.SetBottomRightRadiusY2(clip_r);
                        let _ = visual.SetClip(clip);
                    }
                }
            } else {
                unsafe {
                    let _ = visual.SetClip(None);
                }
            }

            let bake_plan = evaluate_bake_plan(
                self.fold_active,
                self.interactive_fold_active,
                corner_radius_px,
                self.last_fold_matrix.as_ref(),
                primitives,
            );

            let mut baked_matrix: Option<Matrix4x4> = None;
            if let Some((fold_mat, bounds)) = bake_plan {
                let mut pipe_slot = dev.perspective_pipeline.borrow_mut();
                if pipe_slot.is_none() {
                    match PerspectiveProjectionPipeline::create(&dev.d3d_device) {
                        Ok(p) => *pipe_slot = Some(p),
                        Err(e) if is_device_lost_hr(e.code()) => return Err(e),
                        Err(_) => {}
                    }
                }
                if let Some(pipe) = pipe_slot.as_mut() {
                    let surf = self.surface.as_ref().unwrap();
                    match pipe.render_and_project_to_dcomp_surface(
                        dev,
                        surf,
                        surf_w as u32,
                        surf_h as u32,
                        primitives,
                        &bounds,
                        &fold_mat,
                    ) {
                        Ok(()) => {
                            if let Ok(mut fg) = self.fg_cache.lock() {
                                fg.clear();
                            }
                            baked_matrix = Some(fold_mat);
                        }
                        Err(e) if is_device_lost_hr(e.code()) => return Err(e),
                        Err(_) => {}
                    }
                }
            }

            if let Some(fold_mat) = baked_matrix {
                self.baked_fold_matrix = Some(fold_mat);
                self.surface_scale = ss;
                self.apply_visual_fold_matrix_unlocked(dev, None)?;
            } else {
                let surf = self.surface.as_ref().unwrap();
                let bmp_interp = fg_bitmap_interpolation_mode(ss);
            let text_opts = if ss > 1.01 || self.fold_active {
                D2D1_DRAW_TEXT_OPTIONS_CLIP
                    | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT
                    | D2D1_DRAW_TEXT_OPTIONS_NO_SNAP
            } else {
                D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT
            };

            // Determine whether this scene qualifies for the 2× SSAA cached transparent foreground
            // layer: `primitives[0]` is the backdrop `Bitmap`, followed by >= 2 foreground items
            // (and an optional trailing `PrismaticRim` drawn live with exact `bg_luma`).
            let cache_split: Option<(usize, FgCacheKey)> = if primitives.len() >= 4
                && matches!(primitives.first(), Some(OverlayPrimitive::Bitmap(_)))
            {
                let fg_end = if matches!(primitives.last(), Some(OverlayPrimitive::PrismaticRim(_)))
                {
                    primitives.len() - 1
                } else {
                    primitives.len()
                };
                if fg_end >= 3 {
                    compute_foreground_primitives_hash(&primitives[1..fg_end]).map(|h| {
                        (
                            fg_end,
                            FgCacheKey {
                                surf_w,
                                surf_h,
                                scale_bits: ss.to_bits(),
                                fold_active: self.fold_active,
                                primitives_hash: h,
                            },
                        )
                    })
                } else {
                    None
                }
            } else {
                None
            };

            let card_opacity = resolve_card_opacity(primitives);

            let mut cached_fg_draw: Option<(usize, ID2D1Bitmap1)> = None;
            if let Ok(mut fg) = self.fg_cache.lock() {
                if let Some((fg_end, key)) = cache_split {
                    let exact_hit = fg.key == Some(key)
                        && fg.bmp.is_some()
                        && fg.w == surf_w
                        && fg.h == surf_h;
                    if exact_hit {
                        if let Some(bmp) = fg.bmp.as_ref() {
                            cached_fg_draw = Some((fg_end, bmp.clone()));
                        }
                    } else if fg.pending_key == Some(key) {
                        // 2nd consecutive frame with identical foreground (e.g. wallpaper-only update):
                        // promote foreground slice into a 1:1 physical-resolution transparent D2D1 bitmap.
                        let need_alloc = fg.bmp.is_none() || fg.w != surf_w || fg.h != surf_h;
                        if need_alloc {
                            let bp = D2D1_BITMAP_PROPERTIES1 {
                                pixelFormat: D2D1_PIXEL_FORMAT {
                                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                                },
                                dpiX: 96.0,
                                dpiY: 96.0,
                                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
                                colorContext: core::mem::ManuallyDrop::new(None),
                            };
                            fg.bmp = unsafe {
                                dev.d2d_context
                                    .CreateBitmap(
                                        D2D_SIZE_U {
                                            width: surf_w as u32,
                                            height: surf_h as u32,
                                        },
                                        None,
                                        0,
                                        &bp,
                                    )
                                    .ok()
                            };
                            fg.w = surf_w;
                            fg.h = surf_h;
                        }
                        if let Some(fg_bmp) = fg.bmp.clone() {
                            let fg_xf = Matrix3x2 {
                                M11: ss,
                                M12: 0.0,
                                M21: 0.0,
                                M22: ss,
                                M31: 0.0,
                                M32: 0.0,
                            };
                            let build_ok = unsafe {
                                dev.d2d_context.SetTarget(&fg_bmp);
                                dev.d2d_context.SetUnitMode(D2D1_UNIT_MODE_PIXELS);
                                dev.d2d_context
                                    .SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                                dev.d2d_context.BeginDraw();
                                dev.d2d_context.Clear(Some(&D2D1_COLOR_F {
                                    r: 0.0,
                                    g: 0.0,
                                    b: 0.0,
                                    a: 0.0,
                                }));
                                dev.d2d_context.SetTransform(&fg_xf);
                                draw_overlay_primitive_slice(
                                    dev,
                                    &primitives[1..fg_end],
                                    bmp_interp,
                                    text_opts,
                                    self.fold_active,
                                    card_opacity,
                                );
                                dev.d2d_context.SetTransform(&Matrix3x2::identity());
                                let end_hr = dev.d2d_context.EndDraw(None, None);
                                dev.d2d_context.SetTarget(None);
                                end_hr.is_ok()
                            };
                            if build_ok {
                                fg.key = Some(key);
                                cached_fg_draw = Some((fg_end, fg_bmp));
                            } else {
                                fg.key = None;
                                fg.bmp = None;
                            }
                        }
                    } else {
                        fg.key = None;
                        fg.pending_key = Some(key);
                    }
                } else {
                    fg.key = None;
                    fg.pending_key = None;
                }
            }

            let (target_bmp, off) = begin_d2d_surface_draw(surf, &dev.d2d_context)
                .ok_or_else(|| windows::core::Error::from_hresult(DXGI_ERROR_DEVICE_RESET))?;

            unsafe {
                dev.d2d_context.SetTarget(&target_bmp);
                dev.d2d_context.SetUnitMode(D2D1_UNIT_MODE_PIXELS);
                dev.d2d_context.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                dev.d2d_context.BeginDraw();
                dev.d2d_context.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));

                // Map logical coordinates into atlas physical pixels:
                // [x, y, 1] * [[ss, 0], [0, ss], [off.x, off.y]] = (x * ss + off.x, y * ss + off.y).
                let draw_xf = Matrix3x2 {
                    M11: ss,
                    M12: 0.0,
                    M21: 0.0,
                    M22: ss,
                    M31: off.x as f32,
                    M32: off.y as f32,
                };
                dev.d2d_context.SetTransform(&draw_xf);

                if let Some((fg_end, fg_bmp)) = cached_fg_draw.as_ref() {
                    // 1. Backdrop bitmap (uses fg_bitmap_interpolation_mode(ss) & opacity)
                    draw_overlay_primitive_slice(
                        dev,
                        &primitives[..1],
                        bmp_interp,
                        text_opts,
                        self.fold_active,
                        card_opacity,
                    );
                    // 2. Cached 1:1 physical-pixel transparent foreground (SOURCE_OVER)
                    dev.d2d_context.SetTransform(&Matrix3x2::identity());
                    let fg_dst = D2D_RECT_F {
                        left: off.x as f32,
                        top: off.y as f32,
                        right: (off.x + surf_w) as f32,
                        bottom: (off.y + surf_h) as f32,
                    };
                    dev.d2d_context.DrawBitmap(
                        fg_bmp,
                        Some(&fg_dst),
                        1.0,
                        D2D1_INTERPOLATION_MODE_LINEAR,
                        None,
                        None,
                    );
                    // 3. Optional trailing PrismaticRim drawn live with exact bg_luma & card_opacity
                    if *fg_end < primitives.len() {
                        dev.d2d_context.SetTransform(&draw_xf);
                        draw_overlay_primitive_slice(
                            dev,
                            &primitives[*fg_end..],
                            bmp_interp,
                            text_opts,
                            self.fold_active,
                            card_opacity,
                        );
                    }
                } else {
                    draw_overlay_primitive_slice(
                        dev,
                        primitives,
                        bmp_interp,
                        text_opts,
                        self.fold_active,
                        card_opacity,
                    );
                }

                dev.d2d_context.SetTransform(&Matrix3x2::identity());
                let _ = dev.d2d_context.EndDraw(None, None);
                dev.d2d_context.SetTarget(None);
                drop(target_bmp);
                surf.EndDraw()?;
            }
                self.baked_fold_matrix = None;
                self.surface_scale = ss;
                let desired_visual = self.last_fold_matrix;
                self.apply_visual_fold_matrix_unlocked(dev, desired_visual.as_ref())?;
            }
            if !self.has_committed_once {
                unsafe {
                    dev.dcomp_device.Commit()?;
                    let _ = dev.dcomp_device.WaitForCommitCompletion();
                }
                self.has_committed_once = true;
            } else {
                dev.commit_or_defer()?;
            }
            Ok(())
        });

        match res {
            Some(Ok(())) => true,
            Some(Err(e)) if is_device_lost_hr(e.code()) => {
                invalidate_shared_graphics();
                self.reset_device_state();
                false
            }
            _ => false,
        }
    }

    /// Apply a zero-pixel-redraw DirectComposition hardware entrance transform (scale around
    /// `(pivot_x, pivot_y)`, vertical offset `offset_y_px`, and group opacity) and commit
    /// immediately without re-uploading surface pixels.
    ///
    /// When `scale ≈ 1.0`, `offset_y_px ≈ 0.0`, and `opacity ≈ 1.0`, resets to the identity
    /// matrix and detaches `IDCompositionEffectGroup` for zero idle compositor overhead.
    pub fn set_visual_entrance(
        &mut self,
        scale: f32,
        offset_y_px: f32,
        opacity: f32,
        pivot_x: f32,
        pivot_y: f32,
    ) -> bool {
        if self.visual.is_none() {
            return false;
        }

        let scale = if scale.is_finite() {
            scale.clamp(0.5, 1.5)
        } else {
            1.0
        };
        let offset_y_px = if offset_y_px.is_finite() {
            offset_y_px
        } else {
            0.0
        };
        let opacity = if opacity.is_finite() {
            opacity.clamp(0.0, 1.0)
        } else {
            1.0
        };
        let pivot_x = if pivot_x.is_finite() { pivot_x } else { 0.0 };
        let pivot_y = if pivot_y.is_finite() { pivot_y } else { 0.0 };

        let is_identity =
            (scale - 1.0).abs() < 0.0005 && offset_y_px.abs() < 0.05 && (opacity - 1.0).abs() < 0.002;

        let res = with_shared_gfx(|dev| -> Result<bool, windows::core::Error> {
            if self.generation != dev.generation {
                self.reset_device_state();
                return Ok(false);
            }
            let Some(visual) = self.visual.as_ref() else {
                return Ok(false);
            };

            if is_identity {
                if self.entrance_active {
                    let identity = Matrix3x2::identity();
                    unsafe {
                        visual.SetTransform2(&identity)?;
                        if self.applied_visual_fold_matrix.is_some() || self.surface_scale > 1.01 {
                            if let Some(eg) = self.effect_group.as_ref() {
                                eg.SetOpacity2(1.0)?;
                            }
                        } else {
                            visual.SetEffect(None)?;
                        }
                    }
                    dev.commit_or_defer()?;
                    self.entrance_active = false;
                    self.entrance_opacity = 1.0;
                    self.last_applied_fold_opacity = 1.0;
                }
                return Ok(true);
            }

            let m = compute_entrance_matrix_3x2(scale, offset_y_px, pivot_x, pivot_y);
            let matrix = Matrix3x2 {
                M11: m[0],
                M12: m[1],
                M21: m[2],
                M22: m[3],
                M31: m[4],
                M32: m[5],
            };
            unsafe {
                visual.SetTransform2(&matrix)?;
            }

            if (opacity - 1.0).abs() < 0.002 {
                if self.applied_visual_fold_matrix.is_some() || self.surface_scale > 1.01 {
                    if let Some(eg) = self.effect_group.as_ref() {
                        unsafe {
                            eg.SetOpacity2(1.0)?;
                        }
                    }
                } else {
                    unsafe {
                        visual.SetEffect(None)?;
                    }
                }
                self.entrance_opacity = 1.0;
            } else {
                if self.effect_group.is_none() {
                    let eg = unsafe { dev.dcomp_device.CreateEffectGroup()? };
                    self.effect_group = Some(eg);
                }
                if let Some(eg) = self.effect_group.as_ref() {
                    unsafe {
                        eg.SetOpacity2(opacity)?;
                        visual.SetEffect(eg)?;
                    }
                }
                self.entrance_opacity = opacity;
            }

            dev.commit_or_defer()?;
            self.entrance_active = true;
            self.last_applied_fold_opacity = self.entrance_opacity;
            Ok(true)
        });

        match res {
            Some(Ok(applied)) => applied,
            Some(Err(e)) if is_device_lost_hr(e.code()) => {
                invalidate_shared_graphics();
                self.reset_device_state();
                false
            }
            _ => false,
        }
    }

    /// Reset visual entrance transform to identity `(1.0, 0.0, 1.0)` without detaching an active 3D fold.
    pub fn reset_visual_entrance(&mut self) {
        let _ = self.set_visual_entrance(1.0, 0.0, 1.0, 0.0, 0.0);
    }

    /// Apply or clear a DirectComposition 3D perspective fold matrix on the visual via
    /// `IDCompositionEffectGroup::SetTransform3D` + `IDCompositionMatrixTransform3D`,
    /// preserving any active entrance opacity cleanly.
    pub fn set_spatial_fold_3d(&mut self, matrix: Option<&Matrix4x4>) -> bool {
        self.set_spatial_fold_3d_interactive(matrix, false)
    }

    /// Dual-track 3D spatial fold updater supporting both rest-state baked surfaces (`interactive == false`)
    /// and live 60fps interactive animations (`interactive == true`).
    ///
    /// When the current surface already has `M_baked` pre-baked by the 2× RGSS-8 shader:
    /// - Matching `matrix == Some(M_baked)` keeps DComp `SetTransform3D(None)` (zero double-transform).
    /// - Any differing `matrix == Some(M_new)` or `None` computes the exact relative homography delta
    ///   `H_delta = H_baked^-1 * H_target` and applies it to DComp `SetTransform3D`.
    /// Deduplicates strictly against `self.applied_visual_fold_matrix` so transitions between baked
    /// identity, relative delta, and full 3D matrices are never falsely skipped.
    pub fn set_spatial_fold_3d_interactive(
        &mut self,
        matrix: Option<&Matrix4x4>,
        interactive: bool,
    ) -> bool {
        if !self.ensure_bound() {
            return false;
        }
        let res = with_shared_gfx(|dev| -> Result<bool, windows::core::Error> {
            if self.generation != dev.generation {
                self.reset_device_state();
                return Ok(false);
            }
            if self.visual.is_none() {
                return Ok(false);
            }

            self.last_fold_matrix = matrix.copied();
            self.fold_active = matrix.is_some();
            self.interactive_fold_active = interactive;

            let desired_visual =
                compute_desired_visual_fold_matrix(self.baked_fold_matrix.as_ref(), matrix);
            if should_skip_visual_fold_update(
                self.applied_visual_fold_matrix.as_ref(),
                desired_visual.as_ref(),
                self.effect_group.is_some() && self.fold_transform3d.is_some(),
                self.last_applied_fold_scale,
                self.surface_scale,
                self.last_applied_fold_opacity,
                self.entrance_opacity,
            ) {
                return Ok(true);
            }

            self.apply_visual_fold_matrix_unlocked(dev, desired_visual.as_ref())?;
            dev.commit_or_defer()?;
            Ok(true)
        });

        match res {
            Some(Ok(applied)) => applied,
            Some(Err(e)) if is_device_lost_hr(e.code()) => {
                invalidate_shared_graphics();
                self.reset_device_state();
                false
            }
            _ => false,
        }
    }

    /// Detaches and drops the backing `IDCompositionSurface` while keeping the visual tree bound
    /// to the HWND so hidden popups do not retain DWM/DXGI surface allocations. The next
    /// `present_*` call lazily recreates the surface at the needed size.
    pub fn release_surface(&mut self) {
        let has_fg = self
            .fg_cache
            .lock()
            .map(|fg| fg.bmp.is_some() || fg.key.is_some() || fg.pending_key.is_some())
            .unwrap_or(false);
        if !has_fg && self.surface.is_none() && self.surf_w == 0 && self.surf_h == 0 {
            return;
        }
        let _ = with_shared_gfx(|dev| unsafe {
            if let Ok(mut fg) = self.fg_cache.lock() {
                fg.clear();
            }
            if self.generation == dev.generation {
                if let Some(v) = self.visual.as_ref() {
                    let _ = v.SetContent(None);
                }
                self.surface = None;
                let _ = dev.dcomp_device.Commit();
            } else {
                self.surface = None;
            }
        });
        if let Ok(mut fg) = self.fg_cache.lock() {
            fg.clear();
        }
        self.surface = None;
        self.baked_fold_matrix = None;
        self.surf_w = 0;
        self.surf_h = 0;
        self.has_committed_once = false;
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }
}

impl Drop for DCompSurfaceHost {
    fn drop(&mut self) {
        let _ = with_shared_gfx(|dev| unsafe {
            if let Some(v) = self.visual.as_ref() {
                let _ = v.SetContent(None);
                let _ = v.SetClip(None);
                let _ = v.SetEffect(None);
                let _ = v.SetTransform(None);
            }
            if let Some(t) = self.target.as_ref() {
                let _ = t.SetRoot(None);
            }
            self.surface = None;
            if let Ok(mut fg) = self.fg_cache.lock() {
                fg.clear();
            }
            self.fold_transform3d = None;
            self.baked_fold_matrix = None;
            self.applied_visual_fold_matrix = None;
            self.interactive_fold_active = false;
            self.effect_group = None;
            self.clip = None;
            self.visual = None;
            self.target = None;
            self.entrance_active = false;
            self.fold_active = false;
            self.entrance_opacity = 1.0;
            let _ = dev.dcomp_device.Commit();
        });
    }
}

/// Begin D2D1 drawing onto an `IDCompositionSurface`, returning the target bitmap and surface offset.
pub fn begin_d2d_surface_draw(
    surface: &IDCompositionSurface,
    d2d: &ID2D1DeviceContext,
) -> Option<(ID2D1Bitmap1, POINT)> {
    let mut offset = POINT::default();
    let dxgi_surf: IDXGISurface = unsafe { surface.BeginDraw(None, &mut offset).ok()? };
    let bp = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
        colorContext: core::mem::ManuallyDrop::new(None),
    };
    let bmp = match unsafe { d2d.CreateBitmapFromDxgiSurface(&dxgi_surf, Some(&bp)) } {
        Ok(b) => b,
        Err(_) => {
            drop(dxgi_surf);
            let _ = unsafe { surface.EndDraw() };
            return None;
        }
    };
    Some((bmp, offset))
}

/// Helper to create a D2D1 bitmap from premultiplied BGRA8 memory.
pub fn create_d2d_bitmap_from_pbgra(
    d2d: &ID2D1DeviceContext,
    pbgra: &[u8],
    width: u32,
    height: u32,
) -> Option<ID2D1Bitmap1> {
    if width == 0 || height == 0 || pbgra.len() < (width as usize * height as usize * 4) {
        return None;
    }
    let bp = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: Default::default(),
        colorContext: core::mem::ManuallyDrop::new(None),
    };
    unsafe {
        d2d.CreateBitmap(
            windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U { width, height },
            Some(pbgra.as_ptr() as *const c_void),
            width * 4,
            &bp,
        )
        .ok()
    }
}

/// Apply Win11 DWM SystemBackdrop + rounded corners + tri-state dark mode (`<0` = leave unchanged,
/// `0` = light, `>0` = dark), falling back cleanly to Win10 Acrylic blur.
pub fn apply_dwm_backdrop_tri(
    hwnd: HWND,
    backdrop_type: i32,
    corner_pref: i32,
    dark_mode: i32,
    legacy_abgr_tint: u32,
) -> i32 {
    if hwnd.0.is_null() {
        return 0;
    }
    unsafe {
        if dark_mode >= 0 {
            let dark_val: i32 = if dark_mode != 0 { 1 } else { 0 };
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWINDOWATTRIBUTE(DWMWA_USE_IMMERSIVE_DARK_MODE as i32),
                &dark_val as *const i32 as *const c_void,
                core::mem::size_of::<i32>() as u32,
            );
        }
        if corner_pref >= 0 {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWINDOWATTRIBUTE(DWMWA_WINDOW_CORNER_PREFERENCE as i32),
                &corner_pref as *const i32 as *const c_void,
                core::mem::size_of::<i32>() as u32,
            );
        }
        if backdrop_type >= 0 {
            let hr = DwmSetWindowAttribute(
                hwnd,
                DWMWINDOWATTRIBUTE(DWMWA_SYSTEMBACKDROP_TYPE as i32),
                &backdrop_type as *const i32 as *const c_void,
                core::mem::size_of::<i32>() as u32,
            );
            if hr.is_ok() {
                return 2; // Win11 native SystemBackdrop
            }
        }

        // Windows 10 fallback via SetWindowCompositionAttribute
        if let Ok(user32) = GetModuleHandleW(w!("user32.dll")) {
            if let Some(proc_ptr) =
                GetProcAddress(user32, PCSTR(b"SetWindowCompositionAttribute\0".as_ptr()))
            {
                let func: SetWindowCompositionAttributeFn = core::mem::transmute(proc_ptr);
                let mut policy = AccentPolicy {
                    accent_state: if backdrop_type == 1 { 0 } else { 4 }, // ACCENT_ENABLE_ACRYLICBLURBEHIND
                    accent_flags: 2,
                    gradient_color: legacy_abgr_tint,
                    animation_id: 0,
                };
                let mut data = WindowCompositionAttributeData {
                    attribute: 19, // WCA_ACCENT_POLICY
                    data: &mut policy as *mut AccentPolicy as *mut c_void,
                    size_of_data: core::mem::size_of::<AccentPolicy>() as i32,
                };
                if func(hwnd, &mut data) != 0 {
                    return 1;
                }
            }
        }
    }
    0
}

/// Apply Win11 DWM SystemBackdrop + rounded corners + dark mode, falling back cleanly
/// to Win10 `SetWindowCompositionAttribute` Acrylic blur when on Windows 10.
pub fn apply_dwm_backdrop(
    hwnd: HWND,
    backdrop_type: i32,
    corner_pref: i32,
    dark_mode: bool,
    legacy_abgr_tint: u32,
) -> i32 {
    apply_dwm_backdrop_tri(
        hwnd,
        backdrop_type,
        corner_pref,
        if dark_mode { 1 } else { 0 },
        legacy_abgr_tint,
    )
}

#[allow(dead_code)]
pub fn rect_size(rc: &RECT) -> (i32, i32) {
    ((rc.right - rc.left).max(0), (rc.bottom - rc.top).max(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warp_is_default_and_env_zero_opts_back_into_hardware() {
        assert!(should_prefer_warp(None));
        assert!(should_prefer_warp(Some("")));
        assert!(should_prefer_warp(Some("1")));
        assert!(should_prefer_warp(Some("true")));
        assert!(!should_prefer_warp(Some("0")));
        assert!(!should_prefer_warp(Some("false")));
        assert!(!should_prefer_warp(Some("OFF")));
    }

    #[test]
    fn entrance_matrix_identity_at_unit_scale_and_zero_offset() {
        let m = compute_entrance_matrix_3x2(1.0, 0.0, 240.0, 160.0);
        let expected = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
        for (a, b) in m.iter().zip(expected.iter()) {
            assert!((a - b).abs() < 1e-6, "expected identity {expected:?}, got {m:?}");
        }
    }

    #[test]
    fn entrance_matrix_preserves_pivot_and_applies_vertical_offset() {
        let apply = |m: [f32; 6], x: f32, y: f32| -> (f32, f32) {
            (x * m[0] + y * m[2] + m[4], x * m[1] + y * m[3] + m[5])
        };

        for (scale, offset_y, px, py) in [
            (0.92_f32, 12.0_f32, 180.0_f32, 90.0_f32),
            (1.08, -6.5, 320.0, 200.0),
            (0.5, 24.0, 0.0, 0.0),
            (1.5, -18.0, 512.5, 288.25),
        ] {
            let m = compute_entrance_matrix_3x2(scale, offset_y, px, py);
            assert_eq!(m[0], scale);
            assert_eq!(m[1], 0.0);
            assert_eq!(m[2], 0.0);
            assert_eq!(m[3], scale);

            // Pivot maps strictly to (pivot_x, pivot_y + offset_y_px)
            let (tx, ty) = apply(m, px, py);
            assert!(
                (tx - px).abs() < 1e-4 && (ty - (py + offset_y)).abs() < 1e-4,
                "pivot ({px}, {py}) mapped to ({tx}, {ty}), expected ({px}, {})",
                py + offset_y
            );

            // Offset point scales uniformly around pivot then shifts vertically by offset_y
            let (dx, dy) = (40.0_f32, -25.0_f32);
            let (qx, qy) = apply(m, px + dx, py + dy);
            let exp_x = px + dx * scale;
            let exp_y = py + dy * scale + offset_y;
            assert!(
                (qx - exp_x).abs() < 1e-4 && (qy - exp_y).abs() < 1e-4,
                "offset point mapped to ({qx}, {qy}), expected ({exp_x}, {exp_y})"
            );
        }
    }

    #[test]
    #[ignore]
    fn render_legible_text_shadow_proof_png() {
        use std::time::Instant;
        use windows::Win32::Foundation::GENERIC_WRITE;
        use windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U;
        use windows::Win32::Graphics::Direct2D::{
            D2D1_BITMAP_OPTIONS_CPU_READ, D2D1_MAP_OPTIONS_READ,
        };
        use windows::Win32::Graphics::Imaging::{
            CLSID_WICImagingFactory, GUID_ContainerFormatPng, GUID_WICPixelFormat32bppBGRA,
            IWICBitmapEncoder_Vtbl, IWICBitmapFrameEncode, IWICBitmapFrameEncode_Vtbl,
            IWICImagingFactory, WICBitmapEncoderNoCache,
        };
        use windows::Win32::System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        };

        const W: u32 = 960;
        const H: u32 = 420;
        const QW: f32 = 480.0;
        const QH: f32 = 210.0;
        const PRIMARY: u32 = 0xFCFF_FFFF;
        const SHADOW: u32 = 0xE202_0612;
        const BLUR_PX: f32 = 1.65;
        const OFFSET_Y: f32 = 0.65;

        let out_path = std::path::PathBuf::from(
            r"C:\Users\Administrator\.gemini\antigravity\brain\395369d6-c88e-448d-b9ff-d04bfb2c413c\scratch\text_shadow_fast_proof.png",
        );
        if let Some(parent) = out_path.parent() {
            std::fs::create_dir_all(parent).expect("create proof scratch directory");
        }

        let (bgra, bench_ms) = with_shared_gfx(|dev| -> Result<(Vec<u8>, f64), windows::core::Error> {
            let target_bp = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
                colorContext: core::mem::ManuallyDrop::new(None),
            };
            let cpu_bp = D2D1_BITMAP_PROPERTIES1 {
                bitmapOptions: D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                colorContext: core::mem::ManuallyDrop::new(None),
                ..target_bp
            };
            let target_bmp = unsafe {
                dev.d2d_context
                    .CreateBitmap(D2D_SIZE_U { width: W, height: H }, None, 0, &target_bp)?
            };
            let cpu_bmp = unsafe {
                dev.d2d_context
                    .CreateBitmap(D2D_SIZE_U { width: W, height: H }, None, 0, &cpu_bp)?
            };

            let draw_xf = Matrix3x2::identity();
            let text_opts =
                D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT;

            let bgra = unsafe {
                dev.d2d_context.SetTarget(&target_bmp);
                dev.d2d_context.SetUnitMode(D2D1_UNIT_MODE_PIXELS);
                dev.d2d_context
                    .SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                dev.d2d_context.BeginDraw();
                dev.d2d_context.SetTransform(&draw_xf);
                dev.d2d_context.Clear(Some(&D2D1_COLOR_F {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 1.0,
                }));

                // 1) Pure white #FFFFFF
                let q0_col = argb_to_d2d_color(0xFFFF_FFFF);
                if let Some(br) = dev.solid_brush(&q0_col) {
                    dev.d2d_context.FillRectangle(
                        &D2D_RECT_F { left: 0.0, top: 0.0, right: QW, bottom: QH },
                        &br,
                    );
                }
                // 2) Light sky blue #D8EEFF
                let q1_col = argb_to_d2d_color(0xFFD8_EEFF);
                if let Some(br) = dev.solid_brush(&q1_col) {
                    dev.d2d_context.FillRectangle(
                        &D2D_RECT_F { left: QW, top: 0.0, right: W as f32, bottom: QH },
                        &br,
                    );
                }
                // 3) Deep navy #101B38
                let q2_col = argb_to_d2d_color(0xFF10_1B38);
                if let Some(br) = dev.solid_brush(&q2_col) {
                    dev.d2d_context.FillRectangle(
                        &D2D_RECT_F { left: 0.0, top: QH, right: QW, bottom: H as f32 },
                        &br,
                    );
                }
                // 4) Split background (#101B38 left / #FFFFFF right)
                let split_x = QW + QW * 0.5;
                if let Some(br) = dev.solid_brush(&q2_col) {
                    dev.d2d_context.FillRectangle(
                        &D2D_RECT_F { left: QW, top: QH, right: split_x, bottom: H as f32 },
                        &br,
                    );
                }
                if let Some(br) = dev.solid_brush(&q0_col) {
                    dev.d2d_context.FillRectangle(
                        &D2D_RECT_F { left: split_x, top: QH, right: W as f32, bottom: H as f32 },
                        &br,
                    );
                }

                let quadrants = [(0.0f32, 0.0f32), (QW, 0.0), (0.0, QH), (QW, QH)];
                for (qx, qy) in quadrants {
                    let samples = [
                        OverlayLegibleText {
                            text: OverlayRichText {
                                text: "网络代理 & 效率工具".to_string(),
                                left: qx + 24.0,
                                top: qy + 22.0,
                                right: qx + QW - 24.0,
                                bottom: qy + 54.0,
                                font_size: 16.0,
                                bold: true,
                                color_argb: PRIMARY,
                                align: OverlayTextAlign::Leading,
                                valign_top: false,
                                wrap: false,
                                ellipsis: true,
                            },
                            shadow_argb: SHADOW,
                            shadow_blur_px: BLUR_PX,
                            shadow_offset_y: OFFSET_Y,
                        },
                        OverlayLegibleText {
                            text: OverlayRichText {
                                text: "Google Chrome".to_string(),
                                left: qx + 24.0,
                                top: qy + 92.0,
                                right: qx + 156.0,
                                bottom: qy + 140.0,
                                font_size: 12.5,
                                bold: false,
                                color_argb: PRIMARY,
                                align: OverlayTextAlign::Center,
                                valign_top: true,
                                wrap: true,
                                ellipsis: true,
                            },
                            shadow_argb: SHADOW,
                            shadow_blur_px: BLUR_PX,
                            shadow_offset_y: OFFSET_Y,
                        },
                        OverlayLegibleText {
                            text: OverlayRichText {
                                text: "Adobe Photoshop".to_string(),
                                left: qx + 174.0,
                                top: qy + 92.0,
                                right: qx + 306.0,
                                bottom: qy + 140.0,
                                font_size: 12.5,
                                bold: false,
                                color_argb: PRIMARY,
                                align: OverlayTextAlign::Center,
                                valign_top: true,
                                wrap: true,
                                ellipsis: true,
                            },
                            shadow_argb: SHADOW,
                            shadow_blur_px: BLUR_PX,
                            shadow_offset_y: OFFSET_Y,
                        },
                        OverlayLegibleText {
                            text: OverlayRichText {
                                text: "桌面 文件".to_string(),
                                left: qx + 324.0,
                                top: qy + 92.0,
                                right: qx + 456.0,
                                bottom: qy + 140.0,
                                font_size: 12.5,
                                bold: false,
                                color_argb: PRIMARY,
                                align: OverlayTextAlign::Center,
                                valign_top: true,
                                wrap: true,
                                ellipsis: true,
                            },
                            shadow_argb: SHADOW,
                            shadow_blur_px: BLUR_PX,
                            shadow_offset_y: OFFSET_Y,
                        },
                    ];
                    for lt in &samples {
                        draw_legible_text_with_shadow(dev, 0.0, 0.0, lt, text_opts);
                    }
                }

                dev.d2d_context.SetTransform(&Matrix3x2::identity());
                dev.d2d_context.EndDraw(None, None)?;
                dev.d2d_context.SetTarget(None);
                cpu_bmp.CopyFromBitmap(None, &target_bmp, None)?;
                let mapped = cpu_bmp.Map(D2D1_MAP_OPTIONS_READ)?;
                let row_bytes = (W * 4) as usize;
                let mut out = vec![0u8; row_bytes * H as usize];
                for y in 0..H as usize {
                    let src = mapped.bits.add(y * mapped.pitch as usize);
                    core::ptr::copy_nonoverlapping(
                        src,
                        out.as_mut_ptr().add(y * row_bytes),
                        row_bytes,
                    );
                }
                cpu_bmp.Unmap()?;
                out
            };

            // Benchmark: 50 LegibleText primitives on a 334x436 (1x native) surface.
            let bench_bmp = unsafe {
                dev.d2d_context.CreateBitmap(
                    D2D_SIZE_U { width: 334, height: 436 },
                    None,
                    0,
                    &target_bp,
                )?
            };
            let bench_items: Vec<OverlayLegibleText> = (0..50)
                .map(|i| {
                    let col = (i % 5) as f32;
                    let row = (i / 5) as f32;
                    OverlayLegibleText {
                        text: OverlayRichText {
                            text: format!("桌面项目 {i:02}"),
                            left: 8.0 + col * 64.0,
                            top: 8.0 + row * 42.0,
                            right: 68.0 + col * 64.0,
                            bottom: 44.0 + row * 42.0,
                            font_size: 12.5,
                            bold: i == 0,
                            color_argb: PRIMARY,
                            align: OverlayTextAlign::Center,
                            valign_top: true,
                            wrap: true,
                            ellipsis: true,
                        },
                        shadow_argb: SHADOW,
                        shadow_blur_px: BLUR_PX,
                        shadow_offset_y: OFFSET_Y,
                    }
                })
                .collect();
            let native_xf = Matrix3x2 {
                M11: 1.0,
                M12: 0.0,
                M21: 0.0,
                M22: 1.0,
                M31: 0.0,
                M32: 0.0,
            };
            let bench_ms = unsafe {
                // Warm-up pass
                dev.d2d_context.SetTarget(&bench_bmp);
                dev.d2d_context.BeginDraw();
                dev.d2d_context.SetTransform(&native_xf);
                for lt in &bench_items {
                    draw_legible_text_with_shadow(dev, 0.0, 0.0, lt, text_opts);
                }
                dev.d2d_context.EndDraw(None, None)?;

                // Timed pass
                let t0 = Instant::now();
                dev.d2d_context.BeginDraw();
                dev.d2d_context.Clear(Some(&D2D1_COLOR_F {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 0.0,
                }));
                dev.d2d_context.SetTransform(&native_xf);
                for lt in &bench_items {
                    draw_legible_text_with_shadow(dev, 0.0, 0.0, lt, text_opts);
                }
                dev.d2d_context.EndDraw(None, None)?;
                let elapsed = t0.elapsed().as_secs_f64() * 1000.0;
                dev.d2d_context.SetTransform(&Matrix3x2::identity());
                dev.d2d_context.SetTarget(None);
                elapsed
            };

            Ok((bgra, bench_ms))
        })
        .expect("shared D2D1 graphics initialization")
        .expect("offscreen D2D1 fast text shadow render");

        println!("BENCH 50 LegibleText on 334x436 (1x native): {bench_ms:.2} ms");
        assert!(
            bench_ms < 40.0,
            "50 LegibleText benchmark exceeded 40 ms budget: {bench_ms:.2} ms"
        );

        // Verify dark halo pixels on pure #FFFFFF quadrant (Q0: 0..480, 0..210)
        let mut dark_halo_on_white = 0usize;
        for y in 0..210usize {
            for x in 0..480usize {
                let idx = (y * W as usize + x) * 4;
                let b = bgra[idx];
                let g = bgra[idx + 1];
                let r = bgra[idx + 2];
                if r < 215 && g < 215 && b < 215 {
                    dark_halo_on_white += 1;
                }
            }
        }
        assert!(
            dark_halo_on_white > 400,
            "expected >400 dark shadow halo pixels on #FFFFFF, got {dark_halo_on_white}"
        );

        // Verify crisp white text contrast on deep navy #101B38 quadrant (Q2: 0..480, 210..420)
        let mut bright_text_on_dark = 0usize;
        for y in 210..420usize {
            for x in 0..480usize {
                let idx = (y * W as usize + x) * 4;
                let b = bgra[idx];
                let g = bgra[idx + 1];
                let r = bgra[idx + 2];
                if r > 220 && g > 220 && b > 220 {
                    bright_text_on_dark += 1;
                }
            }
        }
        assert!(
            bright_text_on_dark > 400,
            "expected >400 bright foreground pixels on #101B38, got {bright_text_on_dark}"
        );

        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                    .expect("CoCreateInstance(IWICImagingFactory)");
            let stream = factory.CreateStream().expect("WIC CreateStream");
            let wide_path: Vec<u16> = out_path
                .to_string_lossy()
                .encode_utf16()
                .chain(core::iter::once(0))
                .collect();
            stream
                .InitializeFromFilename(PCWSTR(wide_path.as_ptr()), GENERIC_WRITE.0)
                .expect("WIC InitializeFromFilename");
            let encoder = factory
                .CreateEncoder(&GUID_ContainerFormatPng, core::ptr::null())
                .expect("WIC CreateEncoder(PNG)");
            encoder
                .Initialize(&stream, WICBitmapEncoderNoCache)
                .expect("WIC encoder Initialize");
            let enc_vtbl = encoder.vtable() as *const IWICBitmapEncoder_Vtbl as *const u8;
            let create_frame_off = core::mem::offset_of!(IWICBitmapEncoder_Vtbl, Commit)
                - core::mem::size_of::<usize>();
            let create_new_frame: unsafe extern "system" fn(
                *mut c_void,
                *mut *mut c_void,
                *mut *mut c_void,
            ) -> windows::core::HRESULT =
                *(enc_vtbl.add(create_frame_off) as *const _);
            let mut raw_frame: *mut c_void = core::ptr::null_mut();
            create_new_frame(encoder.as_raw(), &mut raw_frame, core::ptr::null_mut())
                .ok()
                .expect("WIC CreateNewFrame");
            let frame = IWICBitmapFrameEncode::from_raw(raw_frame);
            let frm_vtbl = frame.vtable() as *const IWICBitmapFrameEncode_Vtbl as *const u8;
            let init_off = core::mem::offset_of!(IWICBitmapFrameEncode_Vtbl, SetSize)
                - core::mem::size_of::<usize>();
            let frame_init: unsafe extern "system" fn(
                *mut c_void,
                *mut c_void,
            ) -> windows::core::HRESULT = *(frm_vtbl.add(init_off) as *const _);
            frame_init(frame.as_raw(), core::ptr::null_mut())
                .ok()
                .expect("WIC frame Initialize");
            frame.SetSize(W, H).expect("WIC frame SetSize");
            let mut pix_fmt = GUID_WICPixelFormat32bppBGRA;
            frame
                .SetPixelFormat(&mut pix_fmt)
                .expect("WIC frame SetPixelFormat");
            frame
                .WritePixels(H, W * 4, &bgra)
                .expect("WIC frame WritePixels");
            frame.Commit().expect("WIC frame Commit");
            encoder.Commit().expect("WIC encoder Commit");
        }

        let meta = std::fs::metadata(&out_path).expect("proof PNG must exist on disk");
        assert!(
            meta.len() > 4096,
            "proof PNG must be > 4KB, got {} bytes",
            meta.len()
        );
    }

    #[test]
    fn spatial_fold_3d_deduplicates_noop_matrix_and_detects_any_change() {
        let m1 = Matrix4x4 {
            M11: 0.992, M12: 0.0, M13: -0.125, M14: -0.00012,
            M21: 0.0, M22: 1.0, M23: 0.0, M24: 0.0,
            M31: 0.125, M32: 0.0, M33: 0.992, M34: 0.00095,
            M41: 12.0, M42: -4.0, M43: 0.0, M44: 1.0,
        };
        let m_within_eps = Matrix4x4 {
            M11: m1.M11 + 5e-6,
            M41: m1.M41 - 5e-6,
            ..m1
        };
        let m_changed = Matrix4x4 {
            M11: m1.M11 + 5e-4,
            ..m1
        };

        // Identical / within-eps matrix with matching 1.0x native scale & opacity -> SKIP SetMatrix & Commit!
        assert!(should_skip_spatial_fold_3d_update(
            true,
            true,
            Some(&m1),
            &m1,
            1.0,
            1.0,
            1.0,
            1.0,
        ));
        assert!(should_skip_spatial_fold_3d_update(
            true,
            true,
            Some(&m1),
            &m_within_eps,
            1.0,
            1.0,
            1.0,
            1.0,
        ));

        // Any change in matrix, fold_active, effect readiness, surface_scale, or opacity -> MUST apply
        assert!(!should_skip_spatial_fold_3d_update(
            false,
            true,
            Some(&m1),
            &m1,
            1.0,
            1.0,
            1.0,
            1.0,
        ));
        assert!(!should_skip_spatial_fold_3d_update(
            true,
            false,
            Some(&m1),
            &m1,
            1.0,
            1.0,
            1.0,
            1.0,
        ));
        assert!(!should_skip_spatial_fold_3d_update(
            true,
            true,
            Some(&m1),
            &m_changed,
            1.0,
            1.0,
            1.0,
            1.0,
        ));
        assert!(!should_skip_spatial_fold_3d_update(
            true,
            true,
            Some(&m1),
            &m1,
            1.0,
            2.0,
            1.0,
            1.0,
        ));
        assert!(!should_skip_spatial_fold_3d_update(
            true,
            true,
            Some(&m1),
            &m1,
            1.0,
            1.0,
            0.85,
            1.0,
        ));
    }

    #[test]
    fn foreground_cache_hash_detects_text_icon_and_clip_changes() {
        let mut icon = vec![0x80u8; 32 * 32 * 4];
        fn make_prims<'a>(icon_bytes: &'a [u8], title: &str) -> Vec<OverlayPrimitive<'a>> {
            vec![
                OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                    left: 8.0,
                    top: 8.0,
                    right: 120.0,
                    bottom: 36.0,
                    radius: 10.0,
                    fill_argb: 0x26FF_FFFF,
                    border_argb: 0x4AFF_FFFF,
                    border_width: 1.0,
                }),
                OverlayPrimitive::Bitmap(OverlayBitmapLayer {
                    pbgra: icon_bytes,
                    src_w: 32,
                    src_h: 32,
                    src_rect: None,
                    dst_left: 16.0,
                    dst_top: 48.0,
                    dst_right: 48.0,
                    dst_bottom: 80.0,
                    opacity: 1.0,
                }),
                OverlayPrimitive::LegibleText(OverlayLegibleText {
                    text: OverlayRichText {
                        text: title.to_string(),
                        left: 16.0,
                        top: 10.0,
                        right: 112.0,
                        bottom: 34.0,
                        font_size: 13.0,
                        bold: true,
                        color_argb: 0xFCFF_FFFF,
                        align: OverlayTextAlign::Leading,
                        valign_top: false,
                        wrap: false,
                        ellipsis: true,
                    },
                    shadow_argb: 0xE202_0612,
                    shadow_blur_px: 1.65,
                    shadow_offset_y: 0.65,
                }),
            ]
        }

        let h1 = compute_foreground_primitives_hash(&make_prims(&icon, "开发工具")).unwrap();
        let h2 = compute_foreground_primitives_hash(&make_prims(&icon, "开发工具")).unwrap();
        assert_eq!(h1, h2, "identical foreground must hash deterministically");

        let h_text = compute_foreground_primitives_hash(&make_prims(&icon, "媒体工具")).unwrap();
        assert_ne!(h1, h_text, "text change must invalidate foreground cache");

        // Mutating a single icon pixel must invalidate foreground cache
        icon[512] ^= 0x3C;
        let h_icon = compute_foreground_primitives_hash(&make_prims(&icon, "开发工具")).unwrap();
        assert_ne!(h1, h_icon, "icon pixel change must invalidate foreground cache");

        // Unbalanced PushClip must refuse caching (`None`) so clip state can never leak
        let unbalanced = vec![OverlayPrimitive::PushClip {
            left: 0.0,
            top: 0.0,
            right: 100.0,
            bottom: 100.0,
        }];
        assert_eq!(compute_foreground_primitives_hash(&unbalanced), None);
    }

    #[test]
    fn cached_2x_ssaa_foreground_layer_matches_direct_d2d_rendering() {
        use windows::Win32::Graphics::Direct2D::{
            D2D1_BITMAP_OPTIONS_CPU_READ, D2D1_MAP_OPTIONS_READ,
        };

        const LOGICAL_W: u32 = 160;
        const LOGICAL_H: u32 = 120;
        const SS: f32 = 1.0;
        const SURF_W: u32 = LOGICAL_W;
        const SURF_H: u32 = LOGICAL_H;

        // Semi-transparent premultiplied passthrough backdrop + colorful icon
        let mut backdrop = vec![0u8; (LOGICAL_W * LOGICAL_H * 4) as usize];
        for y in 0..LOGICAL_H as usize {
            for x in 0..LOGICAL_W as usize {
                let o = (y * LOGICAL_W as usize + x) * 4;
                let a: u8 = if x < 16 || x >= LOGICAL_W as usize - 16 || y < 16 || y >= LOGICAL_H as usize - 16 {
                    210
                } else {
                    28
                };
                backdrop[o] = ((200u16 * a as u16) / 255) as u8;
                backdrop[o + 1] = ((160u16 * a as u16) / 255) as u8;
                backdrop[o + 2] = ((120u16 * a as u16) / 255) as u8;
                backdrop[o + 3] = a;
            }
        }
        let mut icon = vec![0u8; 32 * 32 * 4];
        for y in 0..32usize {
            for x in 0..32usize {
                let o = (y * 32 + x) * 4;
                icon[o] = ((x * 7) & 0xFF) as u8;
                icon[o + 1] = ((y * 7) & 0xFF) as u8;
                icon[o + 2] = 220;
                icon[o + 3] = 255;
            }
        }

        let prims = vec![
            OverlayPrimitive::Bitmap(OverlayBitmapLayer {
                pbgra: &backdrop,
                src_w: LOGICAL_W,
                src_h: LOGICAL_H,
                src_rect: None,
                dst_left: 0.0,
                dst_top: 0.0,
                dst_right: LOGICAL_W as f32,
                dst_bottom: LOGICAL_H as f32,
                opacity: 0.92,
            }),
            OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: 10.0,
                top: 10.0,
                right: 150.0,
                bottom: 34.0,
                radius: 8.0,
                fill_argb: 0x28FF_FFFF,
                border_argb: 0x55FF_FFFF,
                border_width: 1.0,
            }),
            OverlayPrimitive::Bitmap(OverlayBitmapLayer {
                pbgra: &icon,
                src_w: 32,
                src_h: 32,
                src_rect: None,
                dst_left: 16.0,
                dst_top: 46.0,
                dst_right: 48.0,
                dst_bottom: 78.0,
                opacity: 1.0,
            }),
            OverlayPrimitive::LegibleText(OverlayLegibleText {
                text: OverlayRichText {
                    text: "Bento Card".to_string(),
                    left: 16.0,
                    top: 11.0,
                    right: 144.0,
                    bottom: 33.0,
                    font_size: 13.0,
                    bold: true,
                    color_argb: 0xFCFF_FFFF,
                    align: OverlayTextAlign::Leading,
                    valign_top: false,
                    wrap: false,
                    ellipsis: true,
                },
                shadow_argb: 0xE202_0612,
                shadow_blur_px: 1.65,
                shadow_offset_y: 0.65,
            }),
            OverlayPrimitive::PrismaticRim(OverlayPrismaticRim {
                x: 0.0,
                y: 0.0,
                w: LOGICAL_W as f32,
                h: LOGICAL_H as f32,
                radius: 16.0,
                stroke_width: 1.5,
                halo_width: 3.0,
                bg_luma: 0.44,
                rim: PrismaticRimParams {
                    intensity: 0.85,
                    hover_boost: 0.25,
                    yaw_deg: 6.5,
                    pitch_deg: -4.2,
                    norm_x: -0.7,
                    norm_y: -0.4,
                    vector_rim_mode: true,
                },
            }),
        ];

        let (direct_px, cached_px) =
            with_shared_gfx(|dev| -> Result<(Vec<u8>, Vec<u8>), windows::core::Error> {
                let target_bp = D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: 96.0,
                    dpiY: 96.0,
                    bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
                    colorContext: core::mem::ManuallyDrop::new(None),
                };
                let cpu_bp = D2D1_BITMAP_PROPERTIES1 {
                    bitmapOptions: D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                    colorContext: core::mem::ManuallyDrop::new(None),
                    ..target_bp
                };
                let sz = D2D_SIZE_U {
                    width: SURF_W,
                    height: SURF_H,
                };
                let bmp_direct = unsafe { dev.d2d_context.CreateBitmap(sz, None, 0, &target_bp)? };
                let bmp_fg = unsafe { dev.d2d_context.CreateBitmap(sz, None, 0, &target_bp)? };
                let bmp_cached = unsafe { dev.d2d_context.CreateBitmap(sz, None, 0, &target_bp)? };
                let bmp_cpu = unsafe { dev.d2d_context.CreateBitmap(sz, None, 0, &cpu_bp)? };

                let draw_xf = Matrix3x2 {
                    M11: SS,
                    M12: 0.0,
                    M21: 0.0,
                    M22: SS,
                    M31: 0.0,
                    M32: 0.0,
                };
                let text_opts = D2D1_DRAW_TEXT_OPTIONS_CLIP
                    | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT
                    | D2D1_DRAW_TEXT_OPTIONS_NO_SNAP;
                let clear = D2D1_COLOR_F {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 0.0,
                };

                let readback = |src: &ID2D1Bitmap1| -> Result<Vec<u8>, windows::core::Error> {
                    unsafe {
                        bmp_cpu.CopyFromBitmap(None, src, None)?;
                        let mapped = bmp_cpu.Map(D2D1_MAP_OPTIONS_READ)?;
                        let row_bytes = (SURF_W * 4) as usize;
                        let mut out = vec![0u8; row_bytes * SURF_H as usize];
                        for y in 0..SURF_H as usize {
                            core::ptr::copy_nonoverlapping(
                                mapped.bits.add(y * mapped.pitch as usize),
                                out.as_mut_ptr().add(y * row_bytes),
                                row_bytes,
                            );
                        }
                        bmp_cpu.Unmap()?;
                        Ok(out)
                    }
                };

                let card_opacity = resolve_card_opacity(&prims);
                unsafe {
                    // Path A: Direct single-pass draw
                    dev.d2d_context.SetTarget(&bmp_direct);
                    dev.d2d_context.SetUnitMode(D2D1_UNIT_MODE_PIXELS);
                    dev.d2d_context
                        .SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                    dev.d2d_context.BeginDraw();
                    dev.d2d_context.Clear(Some(&clear));
                    dev.d2d_context.SetTransform(&draw_xf);
                    draw_overlay_primitive_slice(
                        dev,
                        &prims,
                        D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                        text_opts,
                        true,
                        card_opacity,
                    );
                    dev.d2d_context.SetTransform(&Matrix3x2::identity());
                    dev.d2d_context.EndDraw(None, None)?;
                    dev.d2d_context.SetTarget(None);

                    // Path B: Cached transparent foreground layer + live backdrop + live PrismaticRim
                    dev.d2d_context.SetTarget(&bmp_fg);
                    dev.d2d_context.SetUnitMode(D2D1_UNIT_MODE_PIXELS);
                    dev.d2d_context
                        .SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                    dev.d2d_context.BeginDraw();
                    dev.d2d_context.Clear(Some(&clear));
                    dev.d2d_context.SetTransform(&draw_xf);
                    draw_overlay_primitive_slice(
                        dev,
                        &prims[1..4],
                        D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                        text_opts,
                        true,
                        card_opacity,
                    );
                    dev.d2d_context.SetTransform(&Matrix3x2::identity());
                    dev.d2d_context.EndDraw(None, None)?;
                    dev.d2d_context.SetTarget(None);

                    dev.d2d_context.SetTarget(&bmp_cached);
                    dev.d2d_context.SetUnitMode(D2D1_UNIT_MODE_PIXELS);
                    dev.d2d_context
                        .SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                    dev.d2d_context.BeginDraw();
                    dev.d2d_context.Clear(Some(&clear));
                    dev.d2d_context.SetTransform(&draw_xf);
                    draw_overlay_primitive_slice(
                        dev,
                        &prims[..1],
                        D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                        text_opts,
                        true,
                        card_opacity,
                    );
                    dev.d2d_context.SetTransform(&Matrix3x2::identity());
                    let dst = D2D_RECT_F {
                        left: 0.0,
                        top: 0.0,
                        right: SURF_W as f32,
                        bottom: SURF_H as f32,
                    };
                    dev.d2d_context.DrawBitmap(
                        &bmp_fg,
                        Some(&dst),
                        1.0,
                        D2D1_INTERPOLATION_MODE_LINEAR,
                        None,
                        None,
                    );
                    dev.d2d_context.SetTransform(&draw_xf);
                    draw_overlay_primitive_slice(
                        dev,
                        &prims[4..],
                        D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                        text_opts,
                        true,
                        card_opacity,
                    );
                    dev.d2d_context.SetTransform(&Matrix3x2::identity());
                    dev.d2d_context.EndDraw(None, None)?;
                    dev.d2d_context.SetTarget(None);
                }

                Ok((readback(&bmp_direct)?, readback(&bmp_cached)?))
            })
            .expect("shared D2D1 gfx init")
            .expect("offscreen D2D1 comparison");

        let mut max_diff = 0u8;
        let mut sum_diff = 0u64;
        let mut within_1lsb = 0usize;
        for (a, b) in direct_px.iter().zip(cached_px.iter()) {
            let d = a.abs_diff(*b);
            if d > max_diff {
                max_diff = d;
            }
            if d <= 1 {
                within_1lsb += 1;
            }
            sum_diff += d as u64;
        }
        let mean_diff = sum_diff as f64 / direct_px.len().max(1) as f64;
        let within_1lsb_ratio = within_1lsb as f64 / direct_px.len().max(1) as f64;
        assert!(
            max_diff <= 2 && mean_diff < 0.05 && within_1lsb_ratio > 0.999,
            "cached 1x native foreground diverged from direct rendering: max={max_diff} LSB, mean={mean_diff:.5}, <=1LSB={within_1lsb_ratio:.5}"
        );
    }

    #[test]
    fn desired_surface_scale_always_returns_one() {
        let mut host = DCompSurfaceHost {
            hwnd: HWND(core::ptr::null_mut()),
            generation: 0,
            target: None,
            visual: None,
            clip: None,
            effect_group: None,
            fold_transform3d: None,
            last_fold_matrix: None,
            baked_fold_matrix: None,
            applied_visual_fold_matrix: None,
            interactive_fold_active: false,
            last_applied_fold_scale: 0.0,
            last_applied_fold_opacity: -1.0,
            surface: None,
            surf_w: 0,
            surf_h: 0,
            surface_scale: 1.0,
            has_committed_once: false,
            entrance_active: false,
            fold_active: false,
            entrance_opacity: 1.0,
            fg_cache: new_registered_fg_cache(),
        };
        assert_eq!(host.desired_surface_scale(320, 480), 1.0);
        assert_eq!(host.desired_surface_scale(1920, 1080), 1.0);
        host.fold_active = true;
        assert_eq!(host.desired_surface_scale(320, 480), 1.0);
        assert_eq!(host.desired_surface_scale(800, 600), 1.0);
        assert_eq!(host.desired_surface_scale(2400, 2400), 1.0);
    }

    static FG_CACHE_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn fg_bitmap_interpolation_mode_uses_linear_at_1x_and_cubic_only_when_supersampled() {
        assert_eq!(
            fg_bitmap_interpolation_mode(1.0),
            D2D1_INTERPOLATION_MODE_LINEAR
        );
        assert_eq!(
            fg_bitmap_interpolation_mode(1.01),
            D2D1_INTERPOLATION_MODE_LINEAR
        );
        assert_eq!(
            fg_bitmap_interpolation_mode(0.5),
            D2D1_INTERPOLATION_MODE_LINEAR
        );
        assert_eq!(
            fg_bitmap_interpolation_mode(f32::NAN),
            D2D1_INTERPOLATION_MODE_LINEAR
        );
        assert_eq!(
            fg_bitmap_interpolation_mode(1.02),
            D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC
        );
        assert_eq!(
            fg_bitmap_interpolation_mode(2.0),
            D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC
        );
    }

    #[test]
    fn dcomp_trim_fg_caches_all_clears_registered_slots_and_is_idempotent() {
        let _guard = FG_CACHE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dummy_key = FgCacheKey {
            surf_w: 320,
            surf_h: 240,
            scale_bits: 1.0f32.to_bits(),
            fold_active: true,
            primitives_hash: 0xDEAD_BEEF_CAFE_BABEu64,
        };
        let slot_a = new_registered_fg_cache();
        let slot_b = new_registered_fg_cache();
        {
            let mut fg = slot_a.lock().unwrap();
            fg.w = 320;
            fg.h = 240;
            fg.key = Some(dummy_key);
            fg.pending_key = Some(dummy_key);
        }
        {
            let mut fg = slot_b.lock().unwrap();
            fg.w = 640;
            fg.h = 480;
            fg.pending_key = Some(dummy_key);
        }

        dcomp_trim_fg_caches_all();
        // Safe to call repeatedly
        dcomp_trim_fg_caches_all();

        for slot in [&slot_a, &slot_b] {
            let fg = slot.lock().unwrap();
            assert!(fg.bmp.is_none());
            assert_eq!(fg.w, 0);
            assert_eq!(fg.h, 0);
            assert!(fg.key.is_none());
            assert!(fg.pending_key.is_none());
        }

        // Dropping slot_b must let subsequent trims prune its dead Weak cleanly.
        drop(slot_b);
        dcomp_trim_fg_caches_all();
    }

    #[test]
    fn trim_shared_graphics_preserves_registered_fg_caches() {
        let _guard = FG_CACHE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dummy_key = FgCacheKey {
            surf_w: 320,
            surf_h: 240,
            scale_bits: 1.0f32.to_bits(),
            fold_active: true,
            primitives_hash: 0x1234_5678_9ABC_DEF0u64,
        };
        let slot = new_registered_fg_cache();
        {
            let mut fg = slot.lock().unwrap();
            fg.w = 320;
            fg.h = 240;
            fg.key = Some(dummy_key);
            fg.pending_key = Some(dummy_key);
        }

        // Idle DXGI trim MUST NOT discard active fg_cache entries (prevents live-wallpaper
        // foreground cache thrashing when host selectively trims only on occluded/suspended/static).
        trim_shared_graphics();

        {
            let fg = slot.lock().unwrap();
            assert_eq!(fg.w, 320);
            assert_eq!(fg.h, 240);
            assert_eq!(fg.key, Some(dummy_key));
            assert_eq!(fg.pending_key, Some(dummy_key));
        }

        // Explicit selective trim still clears the slot cleanly.
        dcomp_trim_fg_caches_all();
        {
            let fg = slot.lock().unwrap();
            assert_eq!(fg.w, 0);
            assert_eq!(fg.h, 0);
            assert!(fg.key.is_none());
            assert!(fg.pending_key.is_none());
        }
    }

    #[test]
    fn prismatic_rim_inset_bright_luma_and_opacity_guards() {
        // 1. Stratified inset: tilted stays strictly inside AA feather; flat 0° stays sharp 0.85
        assert!((prismatic_rim_outer_inset(1.5, false) - 0.85).abs() < 1e-5);
        assert!((prismatic_rim_outer_inset(1.0, false) - 0.85).abs() < 1e-5);
        assert!((prismatic_rim_outer_inset(1.0, true) - 1.15).abs() < 1e-5);
        assert!((prismatic_rim_outer_inset(1.5, true) - 1.20).abs() < 1e-5);
        assert!((prismatic_rim_outer_inset(2.4, true) - 1.65).abs() < 1e-5);

        let d45 = core::f32::consts::FRAC_1_SQRT_2;
        let top_samples = [
            (0.00, -d45, -d45, -1.0, -1.0),
            (0.20, -0.34, -0.940, -0.6, -1.0),
            (0.40, -0.09, -0.996, -0.2, -1.0),
            (0.60, 0.09, -0.996, 0.2, -1.0),
            (0.80, 0.34, -0.940, 0.6, -1.0),
            (1.00, d45, -d45, 1.0, -1.0),
        ];

        // 2. Pure silver rim (intensity == 0): bright/white wallpaper shifts away from pure white
        // toward cool slate rgb(68, 82, 102) so contour stays visible without looking muddy.
        let silver_spec = OverlayPrismaticRim {
            x: 0.0,
            y: 0.0,
            w: 320.0,
            h: 240.0,
            radius: 16.0,
            stroke_width: 1.5,
            halo_width: 3.0,
            bg_luma: 1.0,
            rim: PrismaticRimParams::disabled(),
        };
        let dark_silver = build_prismatic_outer_stops(&silver_spec, 0.35, 1.0, &top_samples);
        let white_silver = build_prismatic_outer_stops(&silver_spec, 1.0, 1.0, &top_samples);
        for (ds, ws) in dark_silver.iter().zip(white_silver.iter()) {
            assert!(ds.color.r > 0.92 && ds.color.g > 0.94 && ds.color.b > 0.98);
            assert!(
                ws.color.r < 0.55 && ws.color.g < 0.60 && ws.color.b < 0.65 && ws.color.b > ws.color.r,
                "pure white wallpaper silver rim must shift to cool slate, got {:?}",
                ws.color
            );
        }

        // 3. Prismatic rim (intensity > 0.01): bright/white wallpaper darkens neutral & prism
        // luminance vs dark scene (no white-on-white blowout).
        let prism_spec = OverlayPrismaticRim {
            rim: PrismaticRimParams {
                intensity: 0.85,
                hover_boost: 0.0,
                yaw_deg: 10.0,
                pitch_deg: -2.0,
                norm_x: -0.7,
                norm_y: -0.3,
                vector_rim_mode: true,
            },
            ..silver_spec
        };
        let dark_prism = build_prismatic_outer_stops(&prism_spec, 0.35, 1.0, &top_samples);
        let white_prism = build_prismatic_outer_stops(&prism_spec, 1.0, 1.0, &top_samples);
        let mean_luma = |stops: &[D2D1_GRADIENT_STOP; 6]| -> f32 {
            stops
                .iter()
                .map(|s| 0.299 * s.color.r + 0.587 * s.color.g + 0.114 * s.color.b)
                .sum::<f32>()
                / 6.0
        };
        assert!(
            mean_luma(&white_prism) < mean_luma(&dark_prism) - 0.15,
            "bright wallpaper prismatic rim must darken vs dark bg: white={:.3}, dark={:.3}",
            mean_luma(&white_prism),
            mean_luma(&dark_prism)
        );

        // 4. Opacity coordination: card_opacity=0.5 gently scales rim alpha by 0.65 + 0.35 * 0.5 = 0.825.
        let half_op_prism = build_prismatic_outer_stops(&prism_spec, 0.42, 0.5, &top_samples);
        let full_op_prism = build_prismatic_outer_stops(&prism_spec, 0.42, 1.0, &top_samples);
        for (h, f) in half_op_prism.iter().zip(full_op_prism.iter()) {
            let expected = f.color.a * 0.825;
            assert!(
                (h.color.a - expected).abs() < 1e-4,
                "expected 0.825x alpha attenuation at 50% card opacity: got {}, expected {}",
                h.color.a,
                expected
            );
        }
    }


    #[test]
    fn dual_track_visual_fold_matrix_and_dedup_transitions() {
        use crate::spatial_fold::{build_dcomp_wing_fold_matrix_for_card, project_point_2d};

        let m_rest = build_dcomp_wing_fold_matrix_for_card(
            10.0, 20.0, 24.0, 360.0, 0.0, 0.0, 1920.0, 1040.0, 10.0,
        )
        .expect("m_rest");
        let m_hover = build_dcomp_wing_fold_matrix_for_card(
            10.0, 20.0, 24.0, 360.0, 0.0, 0.0, 1920.0, 1040.0, 6.0,
        )
        .expect("m_hover");

        // 1. Unbaked: desired visual matrix mirrors raw target
        assert_eq!(compute_desired_visual_fold_matrix(None, None), None);
        let d_unbaked = compute_desired_visual_fold_matrix(None, Some(&m_rest)).unwrap();
        assert!(matrix4x4_approx_eq(&d_unbaked, &m_rest, 1e-6));

        // 2. Baked with m_rest, target == m_rest -> desired DComp visual transform is None
        assert_eq!(
            compute_desired_visual_fold_matrix(Some(&m_rest), Some(&m_rest)),
            None
        );

        // 3. Baked with m_rest, target == m_hover -> desired is relative delta M_delta
        let d_hover = compute_desired_visual_fold_matrix(Some(&m_rest), Some(&m_hover)).unwrap();
        let (bx, by) = project_point_2d(&m_rest, 120.0, 80.0);
        let (hx, hy) = project_point_2d(&d_hover, bx, by);
        let (ex, ey) = project_point_2d(&m_hover, 120.0, 80.0);
        assert!(((hx - ex).powi(2) + (hy - ey).powi(2)).sqrt() < 1e-3);

        // 4. Baked with m_rest, target == None -> desired unprojects back to flat
        let d_flat = compute_desired_visual_fold_matrix(Some(&m_rest), None).unwrap();
        let (ux, uy) = project_point_2d(&d_flat, bx, by);
        assert!(((ux - 120.0).powi(2) + (uy - 80.0).powi(2)).sqrt() < 1e-3);

        // 5. Deduplication against applied_visual_fold_matrix NEVER falsely skips transitions:
        //    - None -> None skips at 1x
        assert!(should_skip_visual_fold_update(None, None, false, 0.0, 1.0, 1.0, 1.0));
        //    - None -> Some(delta) MUST NOT skip
        assert!(!should_skip_visual_fold_update(None, Some(&d_hover), true, 1.0, 1.0, 1.0, 1.0));
        //    - Some(delta) -> None (returning to rest baked state) MUST NOT skip
        assert!(!should_skip_visual_fold_update(Some(&d_hover), None, true, 1.0, 1.0, 1.0, 1.0));
        //    - Some(delta) -> Some(m_hover) (flat redraw switching from delta to full) MUST NOT skip
        assert!(!should_skip_visual_fold_update(
            Some(&d_hover),
            Some(&m_hover),
            true,
            1.0,
            1.0,
            1.0,
            1.0
        ));
        //    - Some(delta) -> Some(delta) with matching scale/opacity skips
        assert!(should_skip_visual_fold_update(
            Some(&d_hover),
            Some(&d_hover),
            true,
            1.0,
            1.0,
            1.0,
            1.0
        ));
    }

    #[test]
    fn bake_eligibility_enforces_all_guards() {
        use crate::spatial_fold::build_dcomp_wing_fold_matrix_for_card;

        let m_fold = build_dcomp_wing_fold_matrix_for_card(
            10.0, 20.0, 24.0, 360.0, 0.0, 0.0, 1920.0, 1040.0, 10.0,
        )
        .expect("m_fold");
        let identity = Matrix4x4 {
            M11: 1.0, M12: 0.0, M13: 0.0, M14: 0.0,
            M21: 0.0, M22: 1.0, M23: 0.0, M24: 0.0,
            M31: 0.0, M32: 0.0, M33: 1.0, M34: 0.0,
            M41: 0.0, M42: 0.0, M43: 0.0, M44: 1.0,
        };
        let buf = vec![0u8; 4];
        let valid_prims = [
            OverlayPrimitive::Bitmap(OverlayBitmapLayer {
                pbgra: &buf,
                src_w: 1,
                src_h: 1,
                src_rect: None,
                dst_left: 20.0,
                dst_top: 20.0,
                dst_right: 380.0,
                dst_bottom: 240.0,
                opacity: 1.0,
            }),
            OverlayPrimitive::Line(OverlayLine {
                x1: 24.0,
                y1: 50.0,
                x2: 370.0,
                y2: 50.0,
                color_argb: 0x80FF_FFFF,
                stroke_width: 1.0,
            }),
        ];

        // Eligible static folded card
        let plan = evaluate_bake_plan(true, false, 0.0, Some(&m_fold), &valid_prims);
        assert!(plan.is_some());

        // Interactive animation -> NOT eligible
        assert!(evaluate_bake_plan(true, true, 0.0, Some(&m_fold), &valid_prims).is_none());
        // Not folded -> NOT eligible
        assert!(evaluate_bake_plan(false, false, 0.0, Some(&m_fold), &valid_prims).is_none());
        // Rounded DComp clip (Dock/TopBar/popup) -> NOT eligible
        assert!(evaluate_bake_plan(true, false, 16.0, Some(&m_fold), &valid_prims).is_none());
        // Identity matrix -> NOT eligible
        assert!(evaluate_bake_plan(true, false, 0.0, Some(&identity), &valid_prims).is_none());
        // Single primitive -> NOT eligible
        assert!(evaluate_bake_plan(true, false, 0.0, Some(&m_fold), &valid_prims[..1]).is_none());
        // Oversized card (> 2048 at 2x) -> NOT eligible
        let huge_prims = [
            OverlayPrimitive::Bitmap(OverlayBitmapLayer {
                pbgra: &buf,
                src_w: 1,
                src_h: 1,
                src_rect: None,
                dst_left: 0.0,
                dst_top: 0.0,
                dst_right: 1200.0,
                dst_bottom: 400.0,
                opacity: 1.0,
            }),
            OverlayPrimitive::Line(OverlayLine {
                x1: 0.0,
                y1: 0.0,
                x2: 100.0,
                y2: 0.0,
                color_argb: 0xFFFF_FFFF,
                stroke_width: 1.0,
            }),
        ];
        assert!(evaluate_bake_plan(true, false, 0.0, Some(&m_fold), &huge_prims).is_none());
    }
}
