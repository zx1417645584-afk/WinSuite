//! Hardware-accelerated Direct3D11 + DXGI SwapChainForComposition + DirectComposition
//! + Direct2D1 + DirectWrite renderer with deterministic RAII cleanup and DIP scaling.

use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::ManuallyDrop;

use windows::Win32::Foundation::{E_INVALIDARG, HWND};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_HOLLOW,
    D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT,
    D2D_RECT_F, D2D_SIZE_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_LARGE,
    D2D1_ARC_SIZE_SMALL, D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_NONE,
    D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1, D2D1_CAP_STYLE_ROUND,
    D2D1_DASH_STYLE_SOLID, D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_DRAW_TEXT_OPTIONS,
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT, D2D1_ELLIPSE,
    D2D1_EXTEND_MODE_CLAMP, D2D1_FACTORY_OPTIONS, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_GAMMA_2_2, D2D1_INTERPOLATION_MODE_LINEAR, D2D1_LAYER_OPTIONS1_NONE,
    D2D1_LAYER_PARAMETERS1, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_LINE_JOIN_ROUND,
    D2D1_ROUNDED_RECT, D2D1_STROKE_STYLE_PROPERTIES, D2D1_SWEEP_DIRECTION_CLOCKWISE,
    D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, ID2D1Bitmap1,
    ID2D1Device, ID2D1DeviceContext, ID2D1Factory, ID2D1Factory1, ID2D1Geometry,
    ID2D1RenderTarget, ID2D1SolidColorBrush, ID2D1StrokeStyle,
};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_10_0,
    D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_SINGLETHREADED,
    D3D11_SDK_VERSION, ID3D11Device, ID3D11DeviceContext,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL,
    DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_MEDIUM,
    DWRITE_FONT_WEIGHT_REGULAR, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_HIT_TEST_METRICS,
    DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_PARAGRAPH_ALIGNMENT_FAR, DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
    DWRITE_TEXT_METRICS, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
    DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP, IDWriteFactory, IDWriteTextFormat,
    IDWriteTextLayout,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET, DXGI_PRESENT, DXGI_SCALING_STRETCH,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
    DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIDevice, IDXGIDevice3, IDXGIFactory2, IDXGISurface,
    IDXGISwapChain1,
};
use windows::core::{Interface, PCWSTR, Result, w};
use windows_numerics::{Matrix3x2, Vector2};

use crate::layout::Rect;
use crate::theme::Color;

/// Font weight selector for DirectWrite text rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum FontWeight {
    #[default]
    Regular,
    Medium,
    SemiBold,
    Bold,
}

/// Horizontal text alignment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TextAlign {
    #[default]
    Leading,
    Center,
    Trailing,
}

/// Vertical paragraph alignment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum VerticalAlign {
    Top,
    #[default]
    Center,
    Bottom,
}

/// High-level text formatting descriptor backed by cached `IDWriteTextFormat` instances.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextStyle {
    pub font_size: f32,
    pub weight: FontWeight,
    pub align: TextAlign,
    pub valign: VerticalAlign,
    pub wrap: bool,
    pub ellipsis: bool,
}

impl TextStyle {
    pub const fn new(font_size: f32) -> Self {
        Self {
            font_size,
            weight: FontWeight::Regular,
            align: TextAlign::Leading,
            valign: VerticalAlign::Center,
            wrap: false,
            ellipsis: true,
        }
    }

    pub const fn with_weight(mut self, weight: FontWeight) -> Self {
        self.weight = weight;
        self
    }

    pub const fn with_align(mut self, align: TextAlign) -> Self {
        self.align = align;
        self
    }

    pub const fn with_valign(mut self, valign: VerticalAlign) -> Self {
        self.valign = valign;
        self
    }

    pub const fn with_wrap(mut self, wrap: bool) -> Self {
        self.wrap = wrap;
        self
    }

    pub const fn with_ellipsis(mut self, ellipsis: bool) -> Self {
        self.ellipsis = ellipsis;
        self
    }
}

/// Measured text bounding dimensions in DIP.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TextMetrics {
    pub width: f32,
    pub width_including_trailing_ws: f32,
    pub height: f32,
    pub line_count: u32,
}

/// Result of presenting a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameStatus {
    /// Frame presented cleanly.
    Ok,
    /// GPU device was lost or reset; caller should recreate `D2DRenderer`.
    DeviceLost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct TextFormatKey {
    size_tenths: u16,
    weight: FontWeight,
    align: TextAlign,
    valign: VerticalAlign,
    wrap: bool,
    ellipsis: bool,
}

const MAX_CACHED_TEXT_FORMATS: usize = 128;

/// Hardware-first Direct2D1 + DirectComposition composition swap-chain renderer.
///
/// All COM objects are owned directly by this struct and released deterministically on `Drop`,
/// with `d2d_context.SetTarget(None)` always enforced at frame end, resize, and teardown.
pub struct D2DRenderer {
    _d3d_device: ID3D11Device,
    _d3d_context: ID3D11DeviceContext,
    dxgi_device: IDXGIDevice,
    swap_chain: IDXGISwapChain1,
    dcomp_device: IDCompositionDevice,
    dcomp_target: IDCompositionTarget,
    dcomp_visual: IDCompositionVisual,
    d2d_factory: ID2D1Factory1,
    _d2d_device: ID2D1Device,
    d2d_context: ID2D1DeviceContext,
    dwrite_factory: IDWriteFactory,
    target_bitmap: Option<ID2D1Bitmap1>,
    solid_brush: ID2D1SolidColorBrush,
    round_stroke_style: ID2D1StrokeStyle,
    text_formats: HashMap<TextFormatKey, IDWriteTextFormat>,
    phys_w: u32,
    phys_h: u32,
    dpi: f32,
    is_warp: bool,
}

impl D2DRenderer {
    /// Creates a new composition-backed Direct2D renderer bound to `hwnd`.
    ///
    /// Attempts hardware D3D11 first and automatically falls back to WARP on headless or
    /// incompatible GPU configurations.
    pub fn new(hwnd: HWND, phys_w: u32, phys_h: u32, dpi: f32) -> Result<Self> {
        let width = phys_w.max(1);
        let height = phys_h.max(1);
        let safe_dpi = dpi.max(48.0);

        let (d3d_device, d3d_context, is_warp) = create_d3d11_device()?;
        let dxgi_device: IDXGIDevice = d3d_device.cast()?;
        let dxgi_adapter = unsafe { dxgi_device.GetAdapter()? };
        let dxgi_factory: IDXGIFactory2 = unsafe { dxgi_adapter.GetParent()? };

        let swap_desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: width,
            Height: height,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            Stereo: false.into(),
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            Flags: 0,
        };
        let swap_chain =
            unsafe { dxgi_factory.CreateSwapChainForComposition(&d3d_device, &swap_desc, None)? };

        let dcomp_device: IDCompositionDevice = unsafe { DCompositionCreateDevice(&dxgi_device)? };
        let dcomp_target = unsafe { dcomp_device.CreateTargetForHwnd(hwnd, true)? };
        let dcomp_visual = unsafe { dcomp_device.CreateVisual()? };
        unsafe {
            dcomp_visual.SetContent(&swap_chain)?;
            dcomp_target.SetRoot(&dcomp_visual)?;
            dcomp_device.Commit()?;
        }

        let factory_opts = D2D1_FACTORY_OPTIONS::default();
        let d2d_factory: ID2D1Factory1 = unsafe {
            D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, Some(&factory_opts))?
        };
        let d2d_device = unsafe { d2d_factory.CreateDevice(&dxgi_device)? };
        let d2d_context =
            unsafe { d2d_device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)? };
        unsafe {
            d2d_context.SetDpi(safe_dpi, safe_dpi);
            d2d_context.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            d2d_context.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        }

        let dwrite_factory: IDWriteFactory =
            unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };

        let solid_brush = unsafe {
            d2d_context.CreateSolidColorBrush(&Color::WHITE.to_d2d(), None)?
        };
        let stroke_props = D2D1_STROKE_STYLE_PROPERTIES {
            startCap: D2D1_CAP_STYLE_ROUND,
            endCap: D2D1_CAP_STYLE_ROUND,
            dashCap: D2D1_CAP_STYLE_ROUND,
            lineJoin: D2D1_LINE_JOIN_ROUND,
            miterLimit: 10.0,
            dashStyle: D2D1_DASH_STYLE_SOLID,
            dashOffset: 0.0,
        };
        let round_stroke_style =
            unsafe { ID2D1Factory::CreateStrokeStyle(&d2d_factory, &stroke_props, None)? };

        let target_bitmap = create_target_bitmap(&d2d_context, &swap_chain, safe_dpi)?;

        Ok(Self {
            _d3d_device: d3d_device,
            _d3d_context: d3d_context,
            dxgi_device,
            swap_chain,
            dcomp_device,
            dcomp_target,
            dcomp_visual,
            d2d_factory,
            _d2d_device: d2d_device,
            d2d_context,
            dwrite_factory,
            target_bitmap: Some(target_bitmap),
            solid_brush,
            round_stroke_style,
            text_formats: HashMap::with_capacity(32),
            phys_w: width,
            phys_h: height,
            dpi: safe_dpi,
            is_warp,
        })
    }

    #[inline]
    pub fn phys_size(&self) -> (u32, u32) {
        (self.phys_w, self.phys_h)
    }

    #[inline]
    pub fn dpi(&self) -> f32 {
        self.dpi
    }

    #[inline]
    pub fn logical_size(&self) -> (f32, f32) {
        let scale = self.dpi / 96.0;
        (self.phys_w as f32 / scale, self.phys_h as f32 / scale)
    }

    #[inline]
    pub fn is_warp(&self) -> bool {
        self.is_warp
    }

    /// Resizes the composition swap chain and recreates the D2D target bitmap safely.
    pub fn resize(&mut self, phys_w: u32, phys_h: u32, dpi: f32) -> Result<()> {
        let width = phys_w.max(1);
        let height = phys_h.max(1);
        let safe_dpi = dpi.max(48.0);
        if width == self.phys_w && height == self.phys_h && (safe_dpi - self.dpi).abs() < 0.01 {
            return Ok(());
        }

        // Release target references BEFORE ResizeBuffers (mandatory DXGI invariant).
        unsafe {
            self.d2d_context.SetTarget(None);
        }
        self.target_bitmap = None;

        unsafe {
            self.swap_chain.ResizeBuffers(
                2,
                width,
                height,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                DXGI_SWAP_CHAIN_FLAG(0),
            )?;
            self.d2d_context.SetDpi(safe_dpi, safe_dpi);
        }

        let bitmap = create_target_bitmap(&self.d2d_context, &self.swap_chain, safe_dpi)?;
        self.target_bitmap = Some(bitmap);
        self.phys_w = width;
        self.phys_h = height;
        self.dpi = safe_dpi;
        Ok(())
    }

    /// Releases transient DXGI memory when hidden to the system tray.
    pub fn trim(&self) {
        if let Ok(dxgi3) = self.dxgi_device.cast::<IDXGIDevice3>() {
            unsafe {
                dxgi3.Trim();
            }
        }
    }

    /// Returns a cached `IDWriteTextFormat` for `style`.
    pub fn text_format(&mut self, style: TextStyle) -> Result<IDWriteTextFormat> {
        let clamped_size = style.font_size.clamp(8.5, 72.0);
        let key = TextFormatKey {
            size_tenths: (clamped_size * 10.0).round() as u16,
            weight: style.weight,
            align: style.align,
            valign: style.valign,
            wrap: style.wrap,
            ellipsis: style.ellipsis,
        };
        if let Some(existing) = self.text_formats.get(&key) {
            return Ok(existing.clone());
        }
        if self.text_formats.len() >= MAX_CACHED_TEXT_FORMATS {
            self.text_formats.clear();
        }
        let dwrite_weight = match key.weight {
            FontWeight::Regular => DWRITE_FONT_WEIGHT_REGULAR,
            FontWeight::Medium => DWRITE_FONT_WEIGHT_MEDIUM,
            FontWeight::SemiBold => DWRITE_FONT_WEIGHT_SEMI_BOLD,
            FontWeight::Bold => DWRITE_FONT_WEIGHT_BOLD,
        };
        let fmt = unsafe {
            self.dwrite_factory.CreateTextFormat(
                w!("Microsoft YaHei UI"),
                None,
                dwrite_weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                (key.size_tenths as f32) * 0.1,
                PCWSTR(w!("zh-CN").as_ptr()),
            )?
        };
        unsafe {
            fmt.SetTextAlignment(match key.align {
                TextAlign::Leading => DWRITE_TEXT_ALIGNMENT_LEADING,
                TextAlign::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                TextAlign::Trailing => DWRITE_TEXT_ALIGNMENT_TRAILING,
            })?;
            fmt.SetParagraphAlignment(match key.valign {
                VerticalAlign::Top => DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
                VerticalAlign::Center => DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                VerticalAlign::Bottom => DWRITE_PARAGRAPH_ALIGNMENT_FAR,
            })?;
            fmt.SetWordWrapping(if key.wrap {
                DWRITE_WORD_WRAPPING_WRAP
            } else {
                DWRITE_WORD_WRAPPING_NO_WRAP
            })?;
            if key.ellipsis {
                if let Ok(sign) = self.dwrite_factory.CreateEllipsisTrimmingSign(&fmt) {
                    let trimming = DWRITE_TRIMMING {
                        granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                        delimiter: 0,
                        delimiterCount: 0,
                    };
                    let _ = fmt.SetTrimming(&trimming, &sign);
                }
            }
        }
        self.text_formats.insert(key, fmt.clone());
        Ok(fmt)
    }

    /// Creates a DirectWrite `IDWriteTextLayout` for exact Chinese IME caret/selection hit-testing.
    pub fn create_text_layout(
        &mut self,
        text: &str,
        style: TextStyle,
        max_w: f32,
        max_h: f32,
    ) -> Result<IDWriteTextLayout> {
        let fmt = self.text_format(style)?;
        let utf16: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            self.dwrite_factory
                .CreateTextLayout(&utf16, &fmt, max_w.max(1.0), max_h.max(1.0))
        }
    }

    /// Measures text layout dimensions in DIP.
    pub fn measure_text(
        &mut self,
        text: &str,
        style: TextStyle,
        max_w: f32,
        max_h: f32,
    ) -> TextMetrics {
        let Ok(layout) = self.create_text_layout(text, style, max_w, max_h) else {
            return TextMetrics::default();
        };
        let mut raw = DWRITE_TEXT_METRICS::default();
        if unsafe { layout.GetMetrics(&mut raw) }.is_err() {
            return TextMetrics::default();
        }
        TextMetrics {
            width: raw.width,
            width_including_trailing_ws: raw.widthIncludingTrailingWhitespace,
            height: raw.height,
            line_count: raw.lineCount,
        }
    }

    /// Uploads a CPU premultiplied-BGRA8 image buffer into a GPU `ID2D1Bitmap1`
    /// (`DXGI_FORMAT_B8G8R8A8_UNORM`, `D2D1_ALPHA_MODE_PREMULTIPLIED`).
    pub fn create_bitmap_from_bgra(
        &self,
        width: u32,
        height: u32,
        premul_bgra: &[u8],
    ) -> Result<ID2D1Bitmap1> {
        let Some(expected_len) = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
        else {
            return Err(E_INVALIDARG.into());
        };
        if width == 0 || height == 0 || premul_bgra.len() < expected_len {
            return Err(E_INVALIDARG.into());
        }
        let Some(pitch) = width.checked_mul(4) else {
            return Err(E_INVALIDARG.into());
        };
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
            colorContext: ManuallyDrop::new(None),
        };
        unsafe {
            self.d2d_context.CreateBitmap(
                D2D_SIZE_U { width, height },
                Some(premul_bgra.as_ptr().cast::<c_void>()),
                pitch,
                &props,
            )
        }
    }

    /// Begins a new transparent premultiplied frame and returns a scoped [`FramePainter`].
    pub fn begin_frame(&mut self) -> Result<FramePainter<'_>> {
        if self.target_bitmap.is_none() {
            let bmp = create_target_bitmap(&self.d2d_context, &self.swap_chain, self.dpi)?;
            self.target_bitmap = Some(bmp);
        }
        let target = self
            .target_bitmap
            .as_ref()
            .expect("target bitmap guaranteed present");
        unsafe {
            self.d2d_context.SetTarget(target);
            self.d2d_context.BeginDraw();
            self.d2d_context.SetTransform(&Matrix3x2::identity());
            self.d2d_context.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));
        }
        Ok(FramePainter {
            renderer: self,
            clip_depth: 0,
            layer_depth: 0,
            finished: false,
        })
    }
}

impl Drop for D2DRenderer {
    fn drop(&mut self) {
        unsafe {
            self.d2d_context.SetTarget(None);
        }
        self.target_bitmap = None;
        self.text_formats.clear();
        unsafe {
            let _ = self.dcomp_visual.SetContent(None);
            let _ = self.dcomp_target.SetRoot(None);
            let _ = self.dcomp_device.Commit();
        }
    }
}

/// Scoped per-frame Direct2D drawing surface in DIP logical coordinates.
///
/// Always releases `d2d_context.SetTarget(None)` in [`FramePainter::end_frame`] (and on `Drop`
/// as an RAII safety net against early returns).
pub struct FramePainter<'a> {
    renderer: &'a mut D2DRenderer,
    clip_depth: u32,
    layer_depth: u32,
    finished: bool,
}

impl<'a> FramePainter<'a> {
    #[inline]
    fn set_solid(&self, color: Color) {
        unsafe {
            self.renderer.solid_brush.SetColor(&color.to_d2d());
        }
    }

    pub fn fill_rect(&mut self, rect: Rect, color: Color) {
        if rect.is_empty() || color.a <= 0.0 {
            return;
        }
        self.set_solid(color);
        unsafe {
            self.renderer
                .d2d_context
                .FillRectangle(&rect.to_d2d(), &self.renderer.solid_brush);
        }
    }

    pub fn fill_rounded_rect(&mut self, rect: Rect, radius: f32, color: Color) {
        if rect.is_empty() || color.a <= 0.0 {
            return;
        }
        self.set_solid(color);
        let rr = D2D1_ROUNDED_RECT {
            rect: rect.to_d2d(),
            radiusX: radius,
            radiusY: radius,
        };
        unsafe {
            self.renderer
                .d2d_context
                .FillRoundedRectangle(&rr, &self.renderer.solid_brush);
        }
    }

    pub fn stroke_rounded_rect(
        &mut self,
        rect: Rect,
        radius: f32,
        color: Color,
        stroke_width: f32,
    ) {
        if rect.is_empty() || color.a <= 0.0 || stroke_width <= 0.0 {
            return;
        }
        self.set_solid(color);
        let rr = D2D1_ROUNDED_RECT {
            rect: rect.to_d2d(),
            radiusX: radius,
            radiusY: radius,
        };
        unsafe {
            self.renderer.d2d_context.DrawRoundedRectangle(
                &rr,
                &self.renderer.solid_brush,
                stroke_width,
                None,
            );
        }
    }

    /// Fills a rounded rectangle with a multi-stop vertical gradient (e.g. `lume_glass` shell wash or `TopDomeSheen`).
    pub fn fill_rounded_rect_vgradient(
        &mut self,
        rect: Rect,
        radius: f32,
        stops: &[(f32, Color)],
    ) {
        if rect.is_empty() || stops.is_empty() {
            return;
        }
        if stops.len() == 1 {
            self.fill_rounded_rect(rect, radius, stops[0].1);
            return;
        }
        let d2d_stops: Vec<D2D1_GRADIENT_STOP> = stops
            .iter()
            .map(|(pos, col)| D2D1_GRADIENT_STOP {
                position: pos.clamp(0.0, 1.0),
                color: col.to_d2d(),
            })
            .collect();
        let Ok(collection) = (unsafe {
            ID2D1RenderTarget::CreateGradientStopCollection(
                &self.renderer.d2d_context,
                &d2d_stops,
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            )
        }) else {
            return;
        };
        let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
            startPoint: Vector2 {
                X: rect.center_x(),
                Y: rect.y,
            },
            endPoint: Vector2 {
                X: rect.center_x(),
                Y: rect.bottom(),
            },
        };
        let Ok(brush) = (unsafe {
            self.renderer
                .d2d_context
                .CreateLinearGradientBrush(&props, None, &collection)
        }) else {
            return;
        };
        let rr = D2D1_ROUNDED_RECT {
            rect: rect.to_d2d(),
            radiusX: radius,
            radiusY: radius,
        };
        unsafe {
            self.renderer.d2d_context.FillRoundedRectangle(&rr, &brush);
        }
    }

    /// Strokes a rounded rectangle with a diagonal top-left -> bottom-right gradient (e.g. `GlassRimHighlight`, `JadeCardRim`).
    pub fn stroke_rounded_rect_diag_gradient(
        &mut self,
        rect: Rect,
        radius: f32,
        stops: &[(f32, Color)],
        stroke_width: f32,
    ) {
        if rect.is_empty() || stops.is_empty() || stroke_width <= 0.0 {
            return;
        }
        if stops.len() == 1 {
            self.stroke_rounded_rect(rect, radius, stops[0].1, stroke_width);
            return;
        }
        let d2d_stops: Vec<D2D1_GRADIENT_STOP> = stops
            .iter()
            .map(|(pos, col)| D2D1_GRADIENT_STOP {
                position: pos.clamp(0.0, 1.0),
                color: col.to_d2d(),
            })
            .collect();
        let Ok(collection) = (unsafe {
            ID2D1RenderTarget::CreateGradientStopCollection(
                &self.renderer.d2d_context,
                &d2d_stops,
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            )
        }) else {
            return;
        };
        let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
            startPoint: Vector2 {
                X: rect.x,
                Y: rect.y,
            },
            endPoint: Vector2 {
                X: rect.right(),
                Y: rect.bottom(),
            },
        };
        let Ok(brush) = (unsafe {
            self.renderer
                .d2d_context
                .CreateLinearGradientBrush(&props, None, &collection)
        }) else {
            return;
        };
        let rr = D2D1_ROUNDED_RECT {
            rect: rect.to_d2d(),
            radiusX: radius,
            radiusY: radius,
        };
        unsafe {
            self.renderer
                .d2d_context
                .DrawRoundedRectangle(&rr, &brush, stroke_width, None);
        }
    }

    /// Draws a delicate 1px horizontal specular highlight along the top inner edge of a rounded surface,
    /// smoothly feathering to transparent at the left and right corners.
    pub fn draw_top_specular_line(&mut self, rect: Rect, radius: f32, color: Color) {
        if rect.w <= 8.0 || rect.h <= 4.0 || color.a <= 0.002 {
            return;
        }
        let inset_x = (radius * 0.65).clamp(4.0, (rect.w * 0.35).max(4.0));
        let x1 = rect.x + inset_x;
        let x2 = (rect.right() - inset_x).max(x1);
        if x2 - x1 <= 2.0 {
            return;
        }
        let y = rect.y + 0.75;
        let d2d_stops = [
            D2D1_GRADIENT_STOP {
                position: 0.0,
                color: color.with_alpha(0.0).to_d2d(),
            },
            D2D1_GRADIENT_STOP {
                position: 0.22,
                color: color.to_d2d(),
            },
            D2D1_GRADIENT_STOP {
                position: 0.78,
                color: color.to_d2d(),
            },
            D2D1_GRADIENT_STOP {
                position: 1.0,
                color: color.with_alpha(0.0).to_d2d(),
            },
        ];
        let Ok(collection) = (unsafe {
            ID2D1RenderTarget::CreateGradientStopCollection(
                &self.renderer.d2d_context,
                &d2d_stops,
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            )
        }) else {
            return;
        };
        let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
            startPoint: Vector2 { X: x1, Y: y },
            endPoint: Vector2 { X: x2, Y: y },
        };
        let Ok(brush) = (unsafe {
            self.renderer
                .d2d_context
                .CreateLinearGradientBrush(&props, None, &collection)
        }) else {
            return;
        };
        unsafe {
            self.renderer.d2d_context.DrawLine(
                Vector2 { X: x1, Y: y },
                Vector2 { X: x2, Y: y },
                &brush,
                1.0,
                &self.renderer.round_stroke_style,
            );
        }
    }

    /// Draws a lightweight 3-layer soft elevation shadow beneath a card or floating tooltip.
    pub fn draw_card_shadow(&mut self, rect: Rect, radius: f32, color: Color) {
        if rect.is_empty() || color.a <= 0.002 {
            return;
        }
        const LAYERS: [(f32, f32, f32); 3] = [
            (1.0, 1.5, 0.55),
            (3.0, 3.0, 0.28),
            (6.0, 5.0, 0.12),
        ];
        for (spread, oy, weight) in LAYERS {
            let alpha = color.a * weight;
            if alpha <= 0.002 {
                continue;
            }
            let expanded = Rect::new(
                rect.x - spread * 0.5,
                rect.y + oy - spread * 0.25,
                rect.w + spread,
                rect.h + spread * 0.75,
            );
            self.fill_rounded_rect(expanded, (radius + spread * 0.4).max(0.0), color.with_alpha(alpha));
        }
    }

    /// Draws a smooth multi-layer optical drop shadow around `rect` without blurring interior text.
    pub fn draw_soft_shadow(
        &mut self,
        rect: Rect,
        radius: f32,
        color: Color,
        blur_radius: f32,
        offset_y: f32,
    ) {
        if rect.is_empty() || color.a <= 0.0 || blur_radius <= 0.5 {
            return;
        }
        let layers: usize = 8;
        let max_spread = blur_radius.min(24.0);
        for i in 0..layers {
            let t = (i + 1) as f32 / (layers as f32);
            let spread = max_spread * t;
            // Smooth quadratic decay so outer halo feathers cleanly into transparent backdrop.
            let layer_alpha = color.a * (1.0 - t * 0.85).powi(2) * 0.36;
            if layer_alpha <= 0.002 {
                continue;
            }
            let expanded = Rect::new(
                rect.x - spread,
                rect.y - spread * 0.65 + offset_y * t,
                rect.w + spread * 2.0,
                rect.h + spread * 1.65,
            );
            let r = (radius + spread * 0.65).max(0.0);
            self.fill_rounded_rect(expanded, r, color.with_alpha(layer_alpha));
        }
    }

    pub fn fill_circle(&mut self, cx: f32, cy: f32, radius: f32, color: Color) {
        if radius <= 0.0 || color.a <= 0.0 {
            return;
        }
        self.set_solid(color);
        let ellipse = D2D1_ELLIPSE {
            point: Vector2 { X: cx, Y: cy },
            radiusX: radius,
            radiusY: radius,
        };
        unsafe {
            self.renderer
                .d2d_context
                .FillEllipse(&ellipse, &self.renderer.solid_brush);
        }
    }

    pub fn stroke_circle(
        &mut self,
        cx: f32,
        cy: f32,
        radius: f32,
        color: Color,
        stroke_width: f32,
    ) {
        if radius <= 0.0 || color.a <= 0.0 || stroke_width <= 0.0 {
            return;
        }
        self.set_solid(color);
        let ellipse = D2D1_ELLIPSE {
            point: Vector2 { X: cx, Y: cy },
            radiusX: radius,
            radiusY: radius,
        };
        unsafe {
            self.renderer.d2d_context.DrawEllipse(
                &ellipse,
                &self.renderer.solid_brush,
                stroke_width,
                None,
            );
        }
    }

    pub fn draw_line(
        &mut self,
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        color: Color,
        stroke_width: f32,
    ) {
        if color.a <= 0.0 || stroke_width <= 0.0 {
            return;
        }
        self.set_solid(color);
        unsafe {
            self.renderer.d2d_context.DrawLine(
                Vector2 { X: x1, Y: y1 },
                Vector2 { X: x2, Y: y2 },
                &self.renderer.solid_brush,
                stroke_width,
                &self.renderer.round_stroke_style,
            );
        }
    }

    pub fn draw_polyline(
        &mut self,
        points: &[(f32, f32)],
        closed: bool,
        color: Color,
        stroke_width: f32,
    ) {
        if points.len() < 2 || color.a <= 0.0 || stroke_width <= 0.0 {
            return;
        }
        let Ok(path) = (unsafe { self.renderer.d2d_factory.CreatePathGeometry() }) else {
            return;
        };
        let Ok(sink) = (unsafe { path.Open() }) else {
            return;
        };
        unsafe {
            sink.BeginFigure(
                Vector2 {
                    X: points[0].0,
                    Y: points[0].1,
                },
                D2D1_FIGURE_BEGIN_HOLLOW,
            );
            for &(x, y) in &points[1..] {
                sink.AddLine(Vector2 { X: x, Y: y });
            }
            sink.EndFigure(if closed {
                D2D1_FIGURE_END_CLOSED
            } else {
                D2D1_FIGURE_END_OPEN
            });
            if sink.Close().is_err() {
                return;
            }
        }
        self.set_solid(color);
        unsafe {
            self.renderer.d2d_context.DrawGeometry(
                &path,
                &self.renderer.solid_brush,
                stroke_width,
                &self.renderer.round_stroke_style,
            );
        }
    }

    /// Draws a circular arc centered at `(cx, cy)` with `start_angle_rad` and signed `sweep_angle_rad`.
    pub fn draw_arc(
        &mut self,
        cx: f32,
        cy: f32,
        radius: f32,
        start_angle_rad: f32,
        sweep_angle_rad: f32,
        color: Color,
        stroke_width: f32,
    ) {
        if radius <= 0.0 || sweep_angle_rad.abs() < 1e-4 || color.a <= 0.0 || stroke_width <= 0.0 {
            return;
        }
        if sweep_angle_rad.abs() >= core::f32::consts::TAU - 1e-3 {
            self.stroke_circle(cx, cy, radius, color, stroke_width);
            return;
        }
        let Ok(path) = (unsafe { self.renderer.d2d_factory.CreatePathGeometry() }) else {
            return;
        };
        let Ok(sink) = (unsafe { path.Open() }) else {
            return;
        };
        let end_angle = start_angle_rad + sweep_angle_rad;
        let start_pt = Vector2 {
            X: cx + radius * start_angle_rad.cos(),
            Y: cy + radius * start_angle_rad.sin(),
        };
        let end_pt = Vector2 {
            X: cx + radius * end_angle.cos(),
            Y: cy + radius * end_angle.sin(),
        };
        let seg = D2D1_ARC_SEGMENT {
            point: end_pt,
            size: D2D_SIZE_F {
                width: radius,
                height: radius,
            },
            rotationAngle: 0.0,
            sweepDirection: if sweep_angle_rad >= 0.0 {
                D2D1_SWEEP_DIRECTION_CLOCKWISE
            } else {
                D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE
            },
            arcSize: if sweep_angle_rad.abs() > core::f32::consts::PI {
                D2D1_ARC_SIZE_LARGE
            } else {
                D2D1_ARC_SIZE_SMALL
            },
        };
        unsafe {
            sink.BeginFigure(start_pt, D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddArc(&seg);
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            if sink.Close().is_err() {
                return;
            }
        }
        self.set_solid(color);
        unsafe {
            self.renderer.d2d_context.DrawGeometry(
                &path,
                &self.renderer.solid_brush,
                stroke_width,
                &self.renderer.round_stroke_style,
            );
        }
    }

    pub fn draw_text(&mut self, text: &str, rect: Rect, style: TextStyle, color: Color) {
        if text.is_empty() || rect.is_empty() || color.a <= 0.0 {
            return;
        }
        let Ok(fmt) = self.renderer.text_format(style) else {
            return;
        };
        let utf16: Vec<u16> = text.encode_utf16().collect();
        self.set_solid(color);
        let options: D2D1_DRAW_TEXT_OPTIONS =
            D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT;
        unsafe {
            self.renderer.d2d_context.DrawText(
                &utf16,
                &fmt,
                &rect.to_d2d(),
                &self.renderer.solid_brush,
                options,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }

    pub fn draw_text_layout(
        &mut self,
        origin_x: f32,
        origin_y: f32,
        layout: &IDWriteTextLayout,
        color: Color,
    ) {
        if color.a <= 0.0 {
            return;
        }
        self.set_solid(color);
        let options: D2D1_DRAW_TEXT_OPTIONS =
            D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT;
        unsafe {
            self.renderer.d2d_context.DrawTextLayout(
                Vector2 {
                    X: origin_x,
                    Y: origin_y,
                },
                layout,
                &self.renderer.solid_brush,
                options,
            );
        }
    }

    pub fn measure_text(
        &mut self,
        text: &str,
        style: TextStyle,
        max_w: f32,
        max_h: f32,
    ) -> TextMetrics {
        self.renderer.measure_text(text, style, max_w, max_h)
    }

    pub fn create_text_layout(
        &mut self,
        text: &str,
        style: TextStyle,
        max_w: f32,
        max_h: f32,
    ) -> Result<IDWriteTextLayout> {
        self.renderer.create_text_layout(text, style, max_w, max_h)
    }

    /// Returns the active renderer DPI (e.g. `96.0`, `120.0`, `144.0`).
    #[inline]
    pub fn dpi(&self) -> f32 {
        self.renderer.dpi()
    }

    /// Queries the DIP x-coordinate of a UTF-16 code-unit caret position inside `layout`.
    pub fn layout_caret_x(layout: &IDWriteTextLayout, utf16_pos: u32) -> f32 {
        let mut x = 0.0_f32;
        let mut y = 0.0_f32;
        let mut metrics = DWRITE_HIT_TEST_METRICS::default();
        if unsafe { layout.HitTestTextPosition(utf16_pos, false, &mut x, &mut y, &mut metrics) }
            .is_ok()
        {
            x
        } else {
            0.0
        }
    }

    /// Hit-tests a DIP `(x, y)` point relative to `layout`'s origin and returns the nearest
    /// UTF-16 caret position (respecting trailing edge hits).
    pub fn layout_hit_test_utf16(layout: &IDWriteTextLayout, x: f32, y: f32) -> u32 {
        let mut is_trailing = windows::core::BOOL(0);
        let mut is_inside = windows::core::BOOL(0);
        let mut metrics = DWRITE_HIT_TEST_METRICS::default();
        if unsafe {
            layout.HitTestPoint(x, y, &mut is_trailing, &mut is_inside, &mut metrics)
        }
        .is_ok()
        {
            if is_trailing.as_bool() {
                metrics.textPosition.saturating_add(metrics.length)
            } else {
                metrics.textPosition
            }
        } else {
            0
        }
    }

    pub fn create_bitmap_from_bgra(
        &self,
        width: u32,
        height: u32,
        premul_bgra: &[u8],
    ) -> Result<ID2D1Bitmap1> {
        self.renderer
            .create_bitmap_from_bgra(width, height, premul_bgra)
    }

    /// Draws `bitmap` filling `dest` proportionally with centered `UniformToFill` cropping.
    /// Pair with [`FramePainter::push_rounded_clip`] to render crisp rounded wallpaper mirrors.
    pub fn draw_bitmap_cover(&self, bitmap: &ID2D1Bitmap1, dest: Rect, opacity: f32) {
        if dest.is_empty() || opacity <= 0.0 {
            return;
        }
        let src_size = unsafe { bitmap.GetSize() };
        if src_size.width <= 0.0 || src_size.height <= 0.0 {
            return;
        }
        let src_aspect = src_size.width / src_size.height;
        let dst_aspect = dest.w / dest.h;
        let src_rect = if src_aspect > dst_aspect {
            let crop_w = src_size.height * dst_aspect;
            let left = (src_size.width - crop_w) * 0.5;
            D2D_RECT_F {
                left,
                top: 0.0,
                right: left + crop_w,
                bottom: src_size.height,
            }
        } else {
            let crop_h = src_size.width / dst_aspect;
            let top = (src_size.height - crop_h) * 0.5;
            D2D_RECT_F {
                left: 0.0,
                top,
                right: src_size.width,
                bottom: top + crop_h,
            }
        };
        unsafe {
            self.renderer.d2d_context.DrawBitmap(
                bitmap,
                Some(&dest.to_d2d()),
                opacity.clamp(0.0, 1.0),
                D2D1_INTERPOLATION_MODE_LINEAR,
                Some(&src_rect),
                None,
            );
        }
    }

    pub fn push_clip(&mut self, rect: Rect) {
        unsafe {
            self.renderer
                .d2d_context
                .PushAxisAlignedClip(&rect.to_d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }
        self.clip_depth += 1;
    }

    pub fn pop_clip(&mut self) {
        if self.clip_depth > 0 {
            unsafe {
                self.renderer.d2d_context.PopAxisAlignedClip();
            }
            self.clip_depth -= 1;
        }
    }

    /// Pushes a rounded-rectangle geometric mask layer (must be paired with [`FramePainter::pop_layer`]).
    pub fn push_rounded_clip(&mut self, rect: Rect, radius: f32) {
        let rr = D2D1_ROUNDED_RECT {
            rect: rect.to_d2d(),
            radiusX: radius,
            radiusY: radius,
        };
        let Ok(rounded_geom) = (unsafe {
            self.renderer
                .d2d_factory
                .CreateRoundedRectangleGeometry(&rr)
        }) else {
            return;
        };
        let Ok(mask_geom) = rounded_geom.cast::<ID2D1Geometry>() else {
            return;
        };
        let mut params = D2D1_LAYER_PARAMETERS1 {
            contentBounds: rect.to_d2d(),
            geometricMask: ManuallyDrop::new(Some(mask_geom)),
            maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            maskTransform: Matrix3x2::identity(),
            opacity: 1.0,
            opacityBrush: ManuallyDrop::new(None),
            layerOptions: D2D1_LAYER_OPTIONS1_NONE,
        };
        unsafe {
            self.renderer.d2d_context.PushLayer(&params, None);
            // Explicitly drop the ManuallyDrop-wrapped COM reference so zero refs leak!
            ManuallyDrop::drop(&mut params.geometricMask);
            ManuallyDrop::drop(&mut params.opacityBrush);
        }
        self.layer_depth += 1;
    }

    pub fn pop_layer(&mut self) {
        if self.layer_depth > 0 {
            unsafe {
                self.renderer.d2d_context.PopLayer();
            }
            self.layer_depth -= 1;
        }
    }

    fn unwind_stacks(&mut self) {
        while self.clip_depth > 0 {
            self.pop_clip();
        }
        while self.layer_depth > 0 {
            self.pop_layer();
        }
    }

    /// Finishes the Direct2D draw call, detaches the render target, presents the swap chain,
    /// and commits the DirectComposition visual tree.
    pub fn end_frame(mut self) -> Result<FrameStatus> {
        self.unwind_stacks();
        let draw_res = unsafe { self.renderer.d2d_context.EndDraw(None, None) };
        // ALWAYS detach render target even if EndDraw fails!
        unsafe {
            self.renderer.d2d_context.SetTarget(None);
        }
        self.finished = true;

        if let Err(err) = draw_res {
            if is_device_lost(err.code()) {
                return Ok(FrameStatus::DeviceLost);
            }
            return Err(err);
        }

        let present_hr = unsafe { self.renderer.swap_chain.Present(1, DXGI_PRESENT(0)) };
        if is_device_lost(present_hr) {
            return Ok(FrameStatus::DeviceLost);
        }
        present_hr.ok()?;

        unsafe {
            self.renderer.dcomp_device.Commit()?;
        }
        Ok(FrameStatus::Ok)
    }
}

impl Drop for FramePainter<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.unwind_stacks();
            unsafe {
                let _ = self.renderer.d2d_context.EndDraw(None, None);
                self.renderer.d2d_context.SetTarget(None);
            }
            self.finished = true;
        }
    }
}

#[inline]
fn is_device_lost(hr: windows::core::HRESULT) -> bool {
    hr == DXGI_ERROR_DEVICE_REMOVED || hr == DXGI_ERROR_DEVICE_RESET
}

fn create_d3d11_device() -> Result<(ID3D11Device, ID3D11DeviceContext, bool)> {
    let levels: [D3D_FEATURE_LEVEL; 4] = [
        D3D_FEATURE_LEVEL_11_1,
        D3D_FEATURE_LEVEL_11_0,
        D3D_FEATURE_LEVEL_10_1,
        D3D_FEATURE_LEVEL_10_0,
    ];
    let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_SINGLETHREADED;

    let mut device: Option<ID3D11Device> = None;
    let mut context: Option<ID3D11DeviceContext> = None;

    let hw_res = unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            windows::Win32::Foundation::HMODULE::default(),
            flags,
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
    };
    if hw_res.is_ok() {
        if let (Some(dev), Some(ctx)) = (device.take(), context.take()) {
            return Ok((dev, ctx, false));
        }
    }

    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_WARP,
            windows::Win32::Foundation::HMODULE::default(),
            flags,
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
    }
    Ok((
        device.expect("WARP D3D11 device created"),
        context.expect("WARP D3D11 context created"),
        true,
    ))
}

fn create_target_bitmap(
    d2d_context: &ID2D1DeviceContext,
    swap_chain: &IDXGISwapChain1,
    dpi: f32,
) -> Result<ID2D1Bitmap1> {
    let surface: IDXGISurface = unsafe { swap_chain.GetBuffer(0)? };
    let props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: dpi,
        dpiY: dpi,
        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
        colorContext: ManuallyDrop::new(None),
    };
    let bmp = unsafe { d2d_context.CreateBitmapFromDxgiSurface(&surface, Some(&props))? };
    Ok(bmp)
}
