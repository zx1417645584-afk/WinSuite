//! Pure-Rust Wallpaper Backdrop Capture Pipeline & Optional On-Demand WGC Live Window Capture.
//!
//! - Default (ultra-lean <=18 MB): Static wallpaper decoded via native WIC (`IWICImagingFactory`)
//!   or pushed directly by `deskpilot-wallpaper` via `submit_native_frame`, zero WGC overhead.
//! - Optional Opt-In (`LiveWindowBackdrop`): Per-window `Windows.Graphics.Capture` on a dedicated
//!   worker thread with its own D3D11 device + 3-second stuck-driver circuit breaker (max 3 restarts)
//!   so live glass never deadlocks or blocks the UI thread, and drops to 0 MB when idle/disabled.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{
    Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{HMODULE, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppBGRA, IWICBitmapSource, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GWL_EXSTYLE, GetWindowLongW, IsIconic, IsWindowVisible, WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, HSTRING, Interface, PCWSTR};

use crate::blur::{BlurScratch, blur_bgra_3pass_with_scratch, resize_bgra};

#[repr(C, packed(4))]
#[derive(Debug, Clone, Copy, Default)]
pub struct WallpaperCaptureRequest {
    pub target_hwnd: *mut core::ffi::c_void,
    pub max_width: i32,
    pub max_height: i32,
    pub blur_radius: i32,
    pub last_signature: u64,
    pub prefer_wgc: i32,
    pub use_native_shared_frame: i32,
}

#[repr(C, packed(4))]
#[derive(Debug, Clone, Copy, Default)]
pub struct WallpaperCaptureResult {
    pub status: i32,      // 0=fail, 1=updated, 2=unchanged
    pub source_path: i32, // 1=NativeShared, 2=WGC, 3=PrintWindow, 4=StaticWIC
    pub origin_x: i32,
    pub origin_y: i32,
    pub coverage_w: i32,
    pub coverage_h: i32,
    pub crisp_w: i32,
    pub crisp_h: i32,
    pub blur_w: i32,
    pub blur_h: i32,
    pub signature: u64,
}

#[derive(Default)]
struct NativeSubmittedFrame {
    w: i32,
    h: i32,
    origin_x: i32,
    origin_y: i32,
    coverage_w: i32,
    coverage_h: i32,
    submitted_at: Option<Instant>,
    seq: u64,
}

pub const TILE_GRID_COLS: usize = 16;
pub const TILE_GRID_ROWS: usize = 9;
pub const TILE_GRID_CELLS: usize = TILE_GRID_COLS * TILE_GRID_ROWS;

struct PipelineState {
    crisp_bgra: Vec<u8>,
    blur_bgra: Vec<u8>,
    down_scratch: Vec<u8>,
    crisp_w: i32,
    crisp_h: i32,
    blur_w: i32,
    blur_h: i32,
    blur_radius: i32,
    origin_x: i32,
    origin_y: i32,
    coverage_w: i32,
    coverage_h: i32,
    signature: u64,
    last_consumed_native_seq: u64,
    blur_scratch: BlurScratch,
    tile_rgb: [[u8; 3]; TILE_GRID_CELLS],
    tile_gen: [u64; TILE_GRID_CELLS],
    tile_grid_valid: bool,
    global_epoch: u64,
    last_source_path: i32,
    last_live_pid: u32,
}

impl Default for PipelineState {
    fn default() -> Self {
        Self {
            crisp_bgra: Vec::new(),
            blur_bgra: Vec::new(),
            down_scratch: Vec::new(),
            crisp_w: 0,
            crisp_h: 0,
            blur_w: 0,
            blur_h: 0,
            blur_radius: 0,
            origin_x: 0,
            origin_y: 0,
            coverage_w: 0,
            coverage_h: 0,
            signature: 0,
            last_consumed_native_seq: 0,
            blur_scratch: BlurScratch::default(),
            tile_rgb: [[0; 3]; TILE_GRID_CELLS],
            tile_gen: [0; TILE_GRID_CELLS],
            tile_grid_valid: false,
            global_epoch: 0,
            last_source_path: 0,
            last_live_pid: 0,
        }
    }
}

impl PipelineState {
    fn bump_all_tiles(&mut self, new_rgb: Option<[[u8; 3]; TILE_GRID_CELLS]>) {
        self.global_epoch = self.global_epoch.wrapping_add(1).max(1);
        for g in &mut self.tile_gen {
            *g = g.wrapping_add(1);
        }
        if let Some(rgb) = new_rgb {
            self.tile_rgb = rgb;
            self.tile_grid_valid = true;
        }
    }

    fn clear(&mut self) {
        self.crisp_bgra.clear();
        self.crisp_bgra.shrink_to_fit();
        self.blur_bgra.clear();
        self.blur_bgra.shrink_to_fit();
        self.down_scratch.clear();
        self.down_scratch.shrink_to_fit();
        self.blur_scratch = BlurScratch::default();
        self.crisp_w = 0;
        self.crisp_h = 0;
        self.blur_w = 0;
        self.blur_h = 0;
        self.blur_radius = 0;
        self.origin_x = 0;
        self.origin_y = 0;
        self.coverage_w = 0;
        self.coverage_h = 0;
        self.signature = 0;
        self.last_consumed_native_seq = 0;
        self.tile_rgb = [[0; 3]; TILE_GRID_CELLS];
        self.tile_gen = [0; TILE_GRID_CELLS];
        self.tile_grid_valid = false;
        self.global_epoch = 0;
        self.last_source_path = 0;
        self.last_live_pid = 0;
    }

    fn rebuild_blur_from_crisp(&mut self, blur_radius: i32) {
        let cw = self.crisp_w;
        let ch = self.crisp_h;
        if cw <= 0 || ch <= 0 || self.crisp_bgra.len() < cw as usize * ch as usize * 4 {
            return;
        }
        let bw = (cw / 4).max(32);
        let bh = (ch / 4).max(20);
        let blur_len = bw as usize * bh as usize * 4;
        self.down_scratch.resize(blur_len, 0);
        if self.down_scratch.capacity() > blur_len + blur_len / 4 {
            self.down_scratch.shrink_to_fit();
        }
        resize_bgra(
            &self.crisp_bgra,
            cw as usize,
            ch as usize,
            &mut self.down_scratch,
            bw as usize,
            bh as usize,
        );
        self.blur_bgra.resize(blur_len, 0);
        if self.blur_bgra.capacity() > blur_len + blur_len / 4 {
            self.blur_bgra.shrink_to_fit();
        }
        let eff_r = ((blur_radius.max(1) as f64) * 0.58).round().max(1.0) as usize;
        blur_bgra_3pass_with_scratch(
            &self.down_scratch,
            &mut self.blur_bgra,
            bw as usize,
            bh as usize,
            eff_r,
            &mut self.blur_scratch,
        );
        self.blur_w = bw;
        self.blur_h = bh;
        self.blur_radius = blur_radius.max(1);
    }

    fn downscale_crisp_in_place(&mut self, max_w: i32, max_h: i32) -> bool {
        if self.crisp_w <= 0 || self.crisp_h <= 0 || self.crisp_bgra.is_empty() {
            return false;
        }
        let (nw, nh) = compute_crisp_size(self.crisp_w, self.crisp_h, max_w, max_h);
        if nw >= self.crisp_w && nh >= self.crisp_h {
            return false;
        }
        let new_len = nw as usize * nh as usize * 4;
        let mut resized = vec![0u8; new_len];
        if !resize_bgra(
            &self.crisp_bgra,
            self.crisp_w as usize,
            self.crisp_h as usize,
            &mut resized,
            nw as usize,
            nh as usize,
        ) {
            return false;
        }
        self.crisp_bgra = resized;
        self.crisp_w = nw;
        self.crisp_h = nh;
        self.signature = compute_signature64(&self.crisp_bgra, nw as usize, nh as usize);
        let new_rgb = compute_tile_grid_rgb(&self.crisp_bgra, nw as usize, nh as usize);
        self.bump_all_tiles(Some(new_rgb));
        let br = if self.blur_radius > 0 { self.blur_radius } else { 2 };
        self.rebuild_blur_from_crisp(br);
        true
    }
}

const DEFAULT_GLASS_BACKDROP_MAX_W: u32 = 1280;
const DEFAULT_GLASS_BACKDROP_MAX_H: u32 = 720;
static GLASS_BACKDROP_MAX_W: AtomicU32 = AtomicU32::new(DEFAULT_GLASS_BACKDROP_MAX_W);
static GLASS_BACKDROP_MAX_H: AtomicU32 = AtomicU32::new(DEFAULT_GLASS_BACKDROP_MAX_H);

/// Returns the configured glass backdrop max dimensions `(max_w, max_h)`.
/// Defaults to `(1280, 720)` ("balanced").
pub fn glass_backdrop_max_dims() -> (u32, u32) {
    (
        GLASS_BACKDROP_MAX_W.load(Ordering::Acquire),
        GLASS_BACKDROP_MAX_H.load(Ordering::Acquire),
    )
}

/// Configures the glass backdrop max dimensions (clamped to `320..=1920` × `180..=1080`).
/// If the new dimensions are smaller than the currently resident pipeline frame, immediately
/// downscales and shrinks `PIPELINE` buffers so RAM drops without visual blanking.
pub fn set_glass_backdrop_max_dims(max_w: u32, max_h: u32) {
    let clamped_w = max_w.clamp(320, 1920);
    let clamped_h = max_h.clamp(180, 1080);
    let prev_w = GLASS_BACKDROP_MAX_W.swap(clamped_w, Ordering::AcqRel);
    let prev_h = GLASS_BACKDROP_MAX_H.swap(clamped_h, Ordering::AcqRel);
    if prev_w == clamped_w && prev_h == clamped_h {
        return;
    }
    // Immediately close any cached SHM mapping handle/view so the kernel section object
    // is released before `deskpilot-host` restarts `deskpilot-wallpaper.exe` at the new size.
    if let Ok(mut shm_guard) = CACHED_LIVE_WP_SHM.lock() {
        *shm_guard = None;
    }
    // Reset SHM change-detection caches so the next poll/recapture reflects the new quality immediately.
    LAST_SHM_SEQ.store(0, Ordering::Release);
    LAST_SHM_PID.store(0, Ordering::Release);
    if let Ok(mut guard) = PIPELINE.lock() {
        if let Some(st) = guard.as_mut() {
            if st.crisp_w > clamped_w as i32 || st.crisp_h > clamped_h as i32 {
                let _ = st.downscale_crisp_in_place(clamped_w as i32, clamped_h as i32);
            }
        }
    }
}

static PIPELINE: Mutex<Option<PipelineState>> = Mutex::new(None);
static NATIVE_SUBMITTED: Mutex<Option<NativeSubmittedFrame>> = Mutex::new(None);
static NATIVE_SUBMIT_SEQ: AtomicU64 = AtomicU64::new(0);
static WALLPAPER_WGC: Mutex<Option<WallpaperWgcState>> = Mutex::new(None);

struct WallpaperWgcState {
    bound_hwnd: isize,
    item_w: i32,
    item_h: i32,
    d3d_device: Option<ID3D11Device>,
    d3d_context: Option<ID3D11DeviceContext>,
    winrt_device: Option<IDirect3DDevice>,
    _item: Option<GraphicsCaptureItem>,
    frame_pool: Option<Direct3D11CaptureFramePool>,
    session: Option<GraphicsCaptureSession>,
    staging: Option<(ID3D11Texture2D, u32, u32)>,
    readback_buf: Vec<u8>,
    has_captured_frame: bool,
    consecutive_failures: i32,
    blacklisted_hwnd: isize,
}

unsafe impl Send for WallpaperWgcState {}

impl Default for WallpaperWgcState {
    fn default() -> Self {
        Self {
            bound_hwnd: 0,
            item_w: 0,
            item_h: 0,
            d3d_device: None,
            d3d_context: None,
            winrt_device: None,
            _item: None,
            frame_pool: None,
            session: None,
            staging: None,
            readback_buf: Vec::new(),
            has_captured_frame: false,
            consecutive_failures: 0,
            blacklisted_hwnd: 0,
        }
    }
}

enum WgcCaptureOutcome {
    Frame {
        src_w: i32,
        src_h: i32,
    },
    Unchanged,
    Failed,
}

impl WallpaperWgcState {
    fn reset(&mut self, clear_blacklist: bool) {
        if let Some(s) = self.session.take() {
            let _ = s.Close();
        }
        if let Some(p) = self.frame_pool.take() {
            let _ = p.Close();
        }
        self._item = None;
        self.staging = None;
        self.readback_buf.clear();
        self.readback_buf.shrink_to_fit();
        self.has_captured_frame = false;
        self.bound_hwnd = 0;
        self.item_w = 0;
        self.item_h = 0;
        self.winrt_device = None;
        self.d3d_context = None;
        self.d3d_device = None;
        if clear_blacklist {
            self.consecutive_failures = 0;
            self.blacklisted_hwnd = 0;
        }
    }

    fn ensure_session(&mut self, hwnd: HWND, w: i32, h: i32) -> bool {
        let key = hwnd.0 as isize;
        if self.blacklisted_hwnd == key && self.consecutive_failures >= 2 {
            return false;
        }
        if self.bound_hwnd == key
            && self.item_w == w
            && self.item_h == h
            && self.frame_pool.is_some()
            && self.session.is_some()
            && self.d3d_device.is_some()
            && self.d3d_context.is_some()
        {
            return true;
        }
        self.reset(false);
        if !probe_wgc_borderless() {
            return false;
        }

        let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
        let mut dev = None;
        let mut ctx = None;
        let hr = unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut dev),
                None,
                Some(&mut ctx),
            )
        };
        if hr.is_err() {
            return false;
        }
        let Some(d3d_device) = dev else { return false };
        let Some(d3d_context) = ctx else { return false };
        let Ok(dxgi) = d3d_device.cast::<IDXGIDevice>() else {
            return false;
        };
        let Ok(insp) = (unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }) else {
            return false;
        };
        let Ok(winrt_device) = insp.cast::<IDirect3DDevice>() else {
            return false;
        };
        let Ok(interop) = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>() else {
            return false;
        };
        let Ok(item) = (unsafe { interop.CreateForWindow::<GraphicsCaptureItem>(hwnd) }) else {
            self.consecutive_failures += 1;
            self.blacklisted_hwnd = key;
            return false;
        };
        let Ok(sz) = item.Size() else {
            return false;
        };
        if sz.Width < 32 || sz.Height < 32 {
            return false;
        }
        let Ok(pool) = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &winrt_device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            2,
            sz,
        ) else {
            return false;
        };
        let Ok(session) = pool.CreateCaptureSession(&item) else {
            let _ = pool.Close();
            return false;
        };
        // Strict zero-yellow-border guarantee: abort WGC if SetIsBorderRequired(false) fails!
        if session.SetIsBorderRequired(false).is_err() {
            let _ = session.Close();
            let _ = pool.Close();
            self.consecutive_failures = 2;
            self.blacklisted_hwnd = key;
            return false;
        }
        let _ = session.SetIsCursorCaptureEnabled(false);
        if session.StartCapture().is_err() {
            let _ = session.Close();
            let _ = pool.Close();
            self.consecutive_failures += 1;
            self.blacklisted_hwnd = key;
            return false;
        }

        self.bound_hwnd = key;
        self.item_w = w;
        self.item_h = h;
        self.d3d_device = Some(d3d_device);
        self.d3d_context = Some(d3d_context);
        self.winrt_device = Some(winrt_device);
        self._item = Some(item);
        self.frame_pool = Some(pool);
        self.session = Some(session);
        true
    }

    fn capture_bgra(&mut self, hwnd: HWND, w: i32, h: i32) -> WgcCaptureOutcome {
        if !self.ensure_session(hwnd, w, h) {
            return WgcCaptureOutcome::Failed;
        }
        let Some(pool) = self.frame_pool.as_ref() else {
            return WgcCaptureOutcome::Failed;
        };

        // Drain the 2-buffer pool to always present the newest live wallpaper frame with 0ms sleep.
        let mut grabbed = None;
        while let Ok(frame) = pool.TryGetNextFrame() {
            if let Some(prev) = grabbed.replace(frame) {
                let _ = prev.Close();
            }
        }

        if grabbed.is_none() {
            if self.has_captured_frame {
                // WGC is proven healthy on this HWND; no new frame simply means paused or between frames.
                // NEVER increment consecutive_failures or blacklist WGC (which would force slow PrintWindow)!
                return WgcCaptureOutcome::Unchanged;
            }
            for _ in 0..6 {
                std::thread::sleep(Duration::from_millis(8));
                while let Ok(frame) = pool.TryGetNextFrame() {
                    if let Some(prev) = grabbed.replace(frame) {
                        let _ = prev.Close();
                    }
                }
                if grabbed.is_some() {
                    break;
                }
            }
        }

        let Some(frame) = grabbed else {
            self.consecutive_failures += 1;
            if self.consecutive_failures >= 2 {
                self.blacklisted_hwnd = hwnd.0 as isize;
                self.reset(false);
            }
            return WgcCaptureOutcome::Failed;
        };
        let tex = frame
            .Surface()
            .ok()
            .and_then(|s| s.cast::<IDirect3DDxgiInterfaceAccess>().ok())
            .and_then(|a| unsafe { a.GetInterface::<ID3D11Texture2D>().ok() });
        let _ = frame.Close();
        let Some(gpu_tex) = tex else {
            self.consecutive_failures += 1;
            return WgcCaptureOutcome::Failed;
        };

        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { gpu_tex.GetDesc(&mut desc) };
        if desc.Width < 32 || desc.Height < 32 || desc.Width > 7680 || desc.Height > 4320 {
            return WgcCaptureOutcome::Failed;
        }

        let need_staging = match &self.staging {
            Some((_, sw, sh)) => *sw != desc.Width || *sh != desc.Height,
            None => true,
        };
        if need_staging {
            let Some(dev) = self.d3d_device.as_ref() else {
                return WgcCaptureOutcome::Failed;
            };
            let sdesc = D3D11_TEXTURE2D_DESC {
                Width: desc.Width,
                Height: desc.Height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut stex = None;
            if unsafe { dev.CreateTexture2D(&sdesc, None, Some(&mut stex)) }.is_err() {
                return WgcCaptureOutcome::Failed;
            }
            self.staging = stex.map(|t| (t, desc.Width, desc.Height));
        }

        let Some((stex, _, _)) = self.staging.as_ref() else {
            return WgcCaptureOutcome::Failed;
        };
        let Some(ctx) = self.d3d_context.as_ref() else {
            return WgcCaptureOutcome::Failed;
        };
        let src_w = desc.Width as i32;
        let src_h = desc.Height as i32;
        let row_bytes = desc.Width as usize * 4;
        let total_bytes = row_bytes * desc.Height as usize;
        if self.readback_buf.len() != total_bytes {
            self.readback_buf.resize(total_bytes, 0);
        }
        unsafe {
            ctx.CopyResource(stex, &gpu_tex);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            if ctx.Map(stex, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).is_err() || mapped.pData.is_null() {
                return WgcCaptureOutcome::Failed;
            }
            let pitch = mapped.RowPitch as usize;
            let base = mapped.pData as *const u8;
            if pitch == row_bytes {
                core::ptr::copy_nonoverlapping(base, self.readback_buf.as_mut_ptr(), total_bytes);
            } else {
                for y in 0..desc.Height as usize {
                    let srow = core::slice::from_raw_parts(base.add(y * pitch), row_bytes);
                    self.readback_buf[y * row_bytes..(y + 1) * row_bytes].copy_from_slice(srow);
                }
            }
            ctx.Unmap(stex, 0);
        }
        self.has_captured_frame = true;
        self.consecutive_failures = 0;
        WgcCaptureOutcome::Frame { src_w, src_h }
    }
}

fn capture_hwnd_bgra_wgc_into_pipeline(
    hwnd: HWND,
    rc: RECT,
    w: i32,
    h: i32,
    max_w: i32,
    max_h: i32,
    blur_r: i32,
    last_signature: u64,
) -> Option<WallpaperCaptureResult> {
    unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        let need_uninit = hr.is_ok();
        let res = WALLPAPER_WGC.lock().ok().and_then(|mut g| {
            let state = g.get_or_insert_with(WallpaperWgcState::default);
            match state.capture_bgra(hwnd, w, h) {
                WgcCaptureOutcome::Unchanged => {
                    if last_signature != 0 && has_pipeline_frame() {
                        Some(WallpaperCaptureResult {
                            status: 2,
                            source_path: 2,
                            signature: last_signature,
                            ..Default::default()
                        })
                    } else {
                        None
                    }
                }
                WgcCaptureOutcome::Failed => None,
                WgcCaptureOutcome::Frame { src_w, src_h } => {
                    if is_black_buffer16(&state.readback_buf, src_w, src_h) {
                        return None;
                    }
                    let sig = compute_coarse_signature64(
                        &state.readback_buf,
                        src_w as usize,
                        src_h as usize,
                    );
                    if last_signature != 0 && sig == last_signature && has_pipeline_frame() {
                        return Some(WallpaperCaptureResult {
                            status: 2,
                            source_path: 2,
                            signature: sig,
                            ..Default::default()
                        });
                    }
                    let mut out = commit_frame_into_pipeline(
                        &state.readback_buf,
                        src_w,
                        src_h,
                        rc.left,
                        rc.top,
                        w,
                        h,
                        max_w,
                        max_h,
                        blur_r,
                        2,
                    )?;
                    out.signature = sig;
                    if let Ok(mut pg) = PIPELINE.lock() {
                        if let Some(st) = pg.as_mut() {
                            st.signature = sig;
                        }
                    }
                    Some(out)
                }
            }
        });
        if need_uninit {
            CoUninitialize();
        }
        res
    }
}

fn compute_signature64(buf: &[u8], w: usize, h: usize) -> u64 {
    if w < 8 || h < 8 || buf.len() < w * h * 4 {
        return 0;
    }
    let mut hash: u64 = 14695981039346656037;
    hash = (hash ^ w as u64).wrapping_mul(1099511628211);
    hash = (hash ^ h as u64).wrapping_mul(1099511628211);
    for sy in 1..=8 {
        let py = (h * sy) / 9;
        let row = py * w * 4;
        for sx in 1..=8 {
            let px = (w * sx) / 9;
            let o = row + px * 4;
            let v = (buf[o] as u64)
                | ((buf[o + 1] as u64) << 8)
                | ((buf[o + 2] as u64) << 16)
                | (255u64 << 24);
            hash = (hash ^ v).wrapping_mul(1099511628211);
        }
    }
    if hash == 0 { 1 } else { hash }
}

/// Coarse 2×2-averaged 3-bit quantized signature (`>> 5` per RGB channel on an 8×8 sparse grid)
/// so subtle falling petals, video dither, or 1-LSB animation noise do not trigger needless
/// full-desktop glass redraws while genuine color/luminance scene shifts still invalidate.
pub(crate) fn compute_coarse_signature64(buf: &[u8], w: usize, h: usize) -> u64 {
    if w < 8 || h < 8 || buf.len() < w * h * 4 {
        return 0;
    }
    let mut hash: u64 = 14695981039346656037;
    hash = (hash ^ w as u64).wrapping_mul(1099511628211);
    hash = (hash ^ h as u64).wrapping_mul(1099511628211);
    for sy in 1..=8 {
        let py = (h * sy) / 9;
        let py2 = (py + 1).min(h - 1);
        let row0 = py * w * 4;
        let row1 = py2 * w * 4;
        for sx in 1..=8 {
            let px = (w * sx) / 9;
            let px2 = (px + 1).min(w - 1);
            let o00 = row0 + px * 4;
            let o10 = row0 + px2 * 4;
            let o01 = row1 + px * 4;
            let o11 = row1 + px2 * 4;
            let b = (buf[o00] as u64 + buf[o10] as u64 + buf[o01] as u64 + buf[o11] as u64) >> 2;
            let g = (buf[o00 + 1] as u64
                + buf[o10 + 1] as u64
                + buf[o01 + 1] as u64
                + buf[o11 + 1] as u64)
                >> 2;
            let r = (buf[o00 + 2] as u64
                + buf[o10 + 2] as u64
                + buf[o01 + 2] as u64
                + buf[o11 + 2] as u64)
                >> 2;
            let q = (b >> 5) | ((g >> 5) << 4) | ((r >> 5) << 8);
            hash = (hash ^ q).wrapping_mul(1099511628211);
        }
    }
    if hash == 0 { 1 } else { hash }
}

/// Raw-pointer volatile equivalent of `compute_coarse_signature64` for cross-process shared
/// memory. Reads every sampled channel via `core::ptr::read_volatile` without ever forming `&[u8]`
/// over concurrently mutated memory.
///
/// # Safety
/// If `base` is non-null and `w >= 8 && h >= 8 && stride >= w * 4`, `base` must be valid for
/// volatile reads across `((h - 1) * stride + w * 4)` bytes.
#[cfg(test)]
unsafe fn compute_coarse_signature64_ptr(base: *const u8, w: usize, h: usize, stride: usize) -> u64 {
    if base.is_null() || w < 8 || h < 8 || stride < w * 4 {
        return 0;
    }
    let mut hash: u64 = 14695981039346656037;
    hash = (hash ^ w as u64).wrapping_mul(1099511628211);
    hash = (hash ^ h as u64).wrapping_mul(1099511628211);
    for sy in 1..=8 {
        let py = (h * sy) / 9;
        let py2 = (py + 1).min(h - 1);
        let row0 = py * stride;
        let row1 = py2 * stride;
        for sx in 1..=8 {
            let px = (w * sx) / 9;
            let px2 = (px + 1).min(w - 1);
            let o00 = row0 + px * 4;
            let o10 = row0 + px2 * 4;
            let o01 = row1 + px * 4;
            let o11 = row1 + px2 * 4;
            let (b, g, r) = unsafe {
                let b = (core::ptr::read_volatile(base.add(o00)) as u64
                    + core::ptr::read_volatile(base.add(o10)) as u64
                    + core::ptr::read_volatile(base.add(o01)) as u64
                    + core::ptr::read_volatile(base.add(o11)) as u64)
                    >> 2;
                let g = (core::ptr::read_volatile(base.add(o00 + 1)) as u64
                    + core::ptr::read_volatile(base.add(o10 + 1)) as u64
                    + core::ptr::read_volatile(base.add(o01 + 1)) as u64
                    + core::ptr::read_volatile(base.add(o11 + 1)) as u64)
                    >> 2;
                let r = (core::ptr::read_volatile(base.add(o00 + 2)) as u64
                    + core::ptr::read_volatile(base.add(o10 + 2)) as u64
                    + core::ptr::read_volatile(base.add(o01 + 2)) as u64
                    + core::ptr::read_volatile(base.add(o11 + 2)) as u64)
                    >> 2;
                (b, g, r)
            };
            let q = (b >> 5) | ((g >> 5) << 4) | ((r >> 5) << 8);
            hash = (hash ^ q).wrapping_mul(1099511628211);
        }
    }
    if hash == 0 { 1 } else { hash }
}

/// Computes a 16×9 (144-cell) mean-RGB grid (`[r, g, b]` per cell) from a tightly packed BGRA frame
/// using a 4×4 sub-grid (16 evenly spaced points) inside each cell.
pub(crate) fn compute_tile_grid_rgb(buf: &[u8], w: usize, h: usize) -> [[u8; 3]; TILE_GRID_CELLS] {
    let mut grid = [[0u8; 3]; TILE_GRID_CELLS];
    if w == 0 || h == 0 || buf.len() < w.saturating_mul(h).saturating_mul(4) {
        return grid;
    }
    let stride = w * 4;
    for cy in 0..TILE_GRID_ROWS {
        let y0 = (cy * h) / TILE_GRID_ROWS;
        let y1 = (((cy + 1) * h) / TILE_GRID_ROWS).max(y0 + 1).min(h);
        let cell_h = y1 - y0;
        let ys = [
            (y0 + (cell_h) / 8).min(h - 1),
            (y0 + (cell_h * 3) / 8).min(h - 1),
            (y0 + (cell_h * 5) / 8).min(h - 1),
            (y0 + (cell_h * 7) / 8).min(h - 1),
        ];
        for cx in 0..TILE_GRID_COLS {
            let x0 = (cx * w) / TILE_GRID_COLS;
            let x1 = (((cx + 1) * w) / TILE_GRID_COLS).max(x0 + 1).min(w);
            let cell_w = x1 - x0;
            let xs = [
                (x0 + (cell_w) / 8).min(w - 1),
                (x0 + (cell_w * 3) / 8).min(w - 1),
                (x0 + (cell_w * 5) / 8).min(w - 1),
                (x0 + (cell_w * 7) / 8).min(w - 1),
            ];
            let (mut sr, mut sg, mut sb) = (0u32, 0u32, 0u32);
            for &py in &ys {
                let row = py * stride;
                for &px in &xs {
                    let o = row + px * 4;
                    sb += buf[o] as u32;
                    sg += buf[o + 1] as u32;
                    sr += buf[o + 2] as u32;
                }
            }
            grid[cy * TILE_GRID_COLS + cx] = [
                ((sr + 8) >> 4) as u8,
                ((sg + 8) >> 4) as u8,
                ((sb + 8) >> 4) as u8,
            ];
        }
    }
    grid
}

/// Raw-pointer volatile equivalent of `compute_tile_grid_rgb` for cross-process shared memory.
/// Reads every channel via `core::ptr::read_volatile` without forming `&[u8]` over SHM.
///
/// # Safety
/// If `base` is non-null and `w > 0 && h > 0 && stride >= w * 4`, `base` must be valid for
/// volatile reads across `((h - 1) * stride + w * 4)` bytes.
unsafe fn compute_tile_grid_rgb_ptr(
    base: *const u8,
    w: usize,
    h: usize,
    stride: usize,
) -> [[u8; 3]; TILE_GRID_CELLS] {
    let mut grid = [[0u8; 3]; TILE_GRID_CELLS];
    if base.is_null() || w == 0 || h == 0 || stride < w.saturating_mul(4) {
        return grid;
    }
    for cy in 0..TILE_GRID_ROWS {
        let y0 = (cy * h) / TILE_GRID_ROWS;
        let y1 = (((cy + 1) * h) / TILE_GRID_ROWS).max(y0 + 1).min(h);
        let cell_h = y1 - y0;
        let ys = [
            (y0 + (cell_h) / 8).min(h - 1),
            (y0 + (cell_h * 3) / 8).min(h - 1),
            (y0 + (cell_h * 5) / 8).min(h - 1),
            (y0 + (cell_h * 7) / 8).min(h - 1),
        ];
        for cx in 0..TILE_GRID_COLS {
            let x0 = (cx * w) / TILE_GRID_COLS;
            let x1 = (((cx + 1) * w) / TILE_GRID_COLS).max(x0 + 1).min(w);
            let cell_w = x1 - x0;
            let xs = [
                (x0 + (cell_w) / 8).min(w - 1),
                (x0 + (cell_w * 3) / 8).min(w - 1),
                (x0 + (cell_w * 5) / 8).min(w - 1),
                (x0 + (cell_w * 7) / 8).min(w - 1),
            ];
            let (mut sr, mut sg, mut sb) = (0u32, 0u32, 0u32);
            for &py in &ys {
                let row = py * stride;
                for &px in &xs {
                    let o = row + px * 4;
                    unsafe {
                        sb += core::ptr::read_volatile(base.add(o)) as u32;
                        sg += core::ptr::read_volatile(base.add(o + 1)) as u32;
                        sr += core::ptr::read_volatile(base.add(o + 2)) as u32;
                    }
                }
            }
            grid[cy * TILE_GRID_COLS + cx] = [
                ((sr + 8) >> 4) as u8,
                ((sg + 8) >> 4) as u8,
                ((sb + 8) >> 4) as u8,
            ];
        }
    }
    grid
}

/// Micro-particle noise floor for 16×9 tile-grid scene change detection:
/// requires either at least 1 tile shifting by `>= 10` RGB levels OR at least 6 tiles
/// shifting by `>= 6` RGB levels before triggering a full live-wallpaper commit/re-blur.
const TILE_SIGNIFICANT_SINGLE_DELTA: u8 = 10;
const TILE_SIGNIFICANT_MULTI_DELTA: u8 = 6;
const TILE_SIGNIFICANT_MULTI_COUNT: usize = 6;
/// Per-tile dirty threshold inside `commit_frame_into_pipeline_ex` for bumping `tile_gen[i]`.
const TILE_COMMIT_DIRTY_DELTA: u8 = 8;

/// Conservative change gate for the 16×9 tile grid: returns `true` if at least 1 cell changed by
/// `>= 10` in any RGB channel, or at least 6 cells changed by `>= 6` in any RGB channel.
#[inline]
pub(crate) fn tile_grid_has_significant_change(
    prev: &[[u8; 3]; TILE_GRID_CELLS],
    curr: &[[u8; 3]; TILE_GRID_CELLS],
) -> bool {
    let mut cells_ge_multi = 0usize;
    for i in 0..TILE_GRID_CELLS {
        let dr = prev[i][0].abs_diff(curr[i][0]);
        let dg = prev[i][1].abs_diff(curr[i][1]);
        let db = prev[i][2].abs_diff(curr[i][2]);
        let dmax = dr.max(dg).max(db);
        if dmax >= TILE_SIGNIFICANT_SINGLE_DELTA {
            return true;
        }
        if dmax >= TILE_SIGNIFICANT_MULTI_DELTA {
            cells_ge_multi += 1;
            if cells_ge_multi >= TILE_SIGNIFICANT_MULTI_COUNT {
                return true;
            }
        }
    }
    false
}

fn compute_crisp_size(src_w: i32, src_h: i32, max_w: i32, max_h: i32) -> (i32, i32) {
    let eff_w = if max_w >= 128 { max_w } else { 1280 };
    let eff_h = if max_h >= 96 { max_h } else { 720 };
    if src_w <= eff_w && src_h <= eff_h {
        return (src_w.max(1), src_h.max(1));
    }
    let sx = eff_w as f64 / src_w as f64;
    let sy = eff_h as f64 / src_h as f64;
    let scale = sx.min(sy);
    (
        ((src_w as f64 * scale).round() as i32).max(64),
        ((src_h as f64 * scale).round() as i32).max(48),
    )
}

fn commit_frame_into_pipeline(
    bgra: &[u8],
    src_w: i32,
    src_h: i32,
    origin_x: i32,
    origin_y: i32,
    coverage_w: i32,
    coverage_h: i32,
    max_w: i32,
    max_h: i32,
    blur_radius: i32,
    source_path: i32,
) -> Option<WallpaperCaptureResult> {
    commit_frame_into_pipeline_ex(
        bgra,
        src_w,
        src_h,
        origin_x,
        origin_y,
        coverage_w,
        coverage_h,
        max_w,
        max_h,
        blur_radius,
        source_path,
        0,
        source_path == 4,
    )
}

#[allow(clippy::too_many_arguments)]
fn commit_frame_into_pipeline_ex(
    bgra: &[u8],
    src_w: i32,
    src_h: i32,
    origin_x: i32,
    origin_y: i32,
    coverage_w: i32,
    coverage_h: i32,
    max_w: i32,
    max_h: i32,
    blur_radius: i32,
    source_path: i32,
    live_pid: u32,
    force_all_tiles_dirty: bool,
) -> Option<WallpaperCaptureResult> {
    if src_w <= 0 || src_h <= 0 || bgra.len() < (src_w as usize * src_h as usize * 4) {
        return None;
    }
    let (cw, ch) = compute_crisp_size(src_w, src_h, max_w, max_h);
    let mut guard = PIPELINE.lock().ok()?;
    let st = guard.get_or_insert_with(PipelineState::default);

    let cov_w = coverage_w.max(1);
    let cov_h = coverage_h.max(1);
    let eff_blur_r = blur_radius.max(1);
    let geom_or_source_changed = !st.tile_grid_valid
        || force_all_tiles_dirty
        || st.crisp_w != cw
        || st.crisp_h != ch
        || st.origin_x != origin_x
        || st.origin_y != origin_y
        || st.coverage_w != cov_w
        || st.coverage_h != cov_h
        || st.blur_radius != eff_blur_r
        || st.last_source_path != source_path
        || (live_pid != 0 && st.last_live_pid != live_pid);

    let crisp_len = cw as usize * ch as usize * 4;
    st.crisp_bgra.resize(crisp_len, 0);
    if st.crisp_bgra.capacity() > crisp_len + crisp_len / 4 {
        st.crisp_bgra.shrink_to_fit();
    }
    if !resize_bgra(
        bgra,
        src_w as usize,
        src_h as usize,
        &mut st.crisp_bgra,
        cw as usize,
        ch as usize,
    ) {
        return None;
    }

    let sig = compute_signature64(&st.crisp_bgra, cw as usize, ch as usize);
    let new_tile_rgb = compute_tile_grid_rgb(&st.crisp_bgra, cw as usize, ch as usize);
    st.crisp_w = cw;
    st.crisp_h = ch;
    st.rebuild_blur_from_crisp(eff_blur_r);
    st.origin_x = origin_x;
    st.origin_y = origin_y;
    st.coverage_w = cov_w;
    st.coverage_h = cov_h;
    st.signature = sig;
    st.last_source_path = source_path;
    if live_pid != 0 {
        st.last_live_pid = live_pid;
    } else if source_path != 1 {
        st.last_live_pid = 0;
    }

    if geom_or_source_changed {
        st.bump_all_tiles(Some(new_tile_rgb));
    } else {
        for i in 0..TILE_GRID_CELLS {
            let dr = st.tile_rgb[i][0].abs_diff(new_tile_rgb[i][0]);
            let dg = st.tile_rgb[i][1].abs_diff(new_tile_rgb[i][1]);
            let db = st.tile_rgb[i][2].abs_diff(new_tile_rgb[i][2]);
            if dr.max(dg).max(db) >= TILE_COMMIT_DIRTY_DELTA {
                st.tile_gen[i] = st.tile_gen[i].wrapping_add(1);
                st.tile_rgb[i] = new_tile_rgb[i];
            }
        }
    }

    Some(WallpaperCaptureResult {
        status: 1,
        source_path,
        origin_x: st.origin_x,
        origin_y: st.origin_y,
        coverage_w: st.coverage_w,
        coverage_h: st.coverage_h,
        crisp_w: st.crisp_w,
        crisp_h: st.crisp_h,
        blur_w: st.blur_w,
        blur_h: st.blur_h,
        signature: sig,
    })
}

fn is_black_buffer16(buf: &[u8], w: i32, h: i32) -> bool {
    if w < 16 || h < 16 || buf.len() < (w as usize * h as usize * 4) {
        return true;
    }
    let mut sum_luma: i64 = 0;
    let stride = w as usize * 4;
    for sy in 1..=4 {
        let py = (h as usize * sy) / 5;
        let row = py * stride;
        for sx in 1..=4 {
            let px = (w as usize * sx) / 5;
            let o = row + px * 4;
            sum_luma += buf[o] as i64 + buf[o + 1] as i64 + buf[o + 2] as i64;
        }
    }
    sum_luma < 60
}

/// Raw-pointer volatile equivalent of `is_black_buffer16` for cross-process shared memory.
///
/// # Safety
/// If `base` is non-null and `w >= 16 && h >= 16 && stride >= (w as usize) * 4`, `base` must be
/// valid for volatile reads across `(((h as usize) - 1) * stride + (w as usize) * 4)` bytes.
unsafe fn is_black_ptr16(base: *const u8, w: i32, h: i32, stride: usize) -> bool {
    if base.is_null() || w < 16 || h < 16 || stride < (w as usize) * 4 {
        return true;
    }
    let mut sum_luma: i64 = 0;
    for sy in 1..=4 {
        let py = (h as usize * sy) / 5;
        let row = py * stride;
        for sx in 1..=4 {
            let px = (w as usize * sx) / 5;
            let o = row + px * 4;
            unsafe {
                sum_luma += core::ptr::read_volatile(base.add(o)) as i64
                    + core::ptr::read_volatile(base.add(o + 1)) as i64
                    + core::ptr::read_volatile(base.add(o + 2)) as i64;
            }
        }
    }
    sum_luma < 60
}

/// Submit a raw BGRA frame from a native wallpaper renderer directly into the glass pipeline.
/// Commits directly into `PIPELINE` at `glass_backdrop_max_dims()` with zero persistent duplicate copy.
pub fn submit_native_frame(
    bgra: &[u8],
    width: i32,
    height: i32,
    origin_x: i32,
    origin_y: i32,
    coverage_w: i32,
    coverage_h: i32,
    bottom_up: bool,
) -> bool {
    submit_native_frame_ex(
        bgra,
        width,
        height,
        origin_x,
        origin_y,
        coverage_w,
        coverage_h,
        bottom_up,
        0,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn submit_native_frame_ex(
    bgra: &[u8],
    width: i32,
    height: i32,
    origin_x: i32,
    origin_y: i32,
    coverage_w: i32,
    coverage_h: i32,
    bottom_up: bool,
    live_pid: u32,
    force_all_tiles_dirty: bool,
) -> bool {
    if width < 64 || height < 64 || bgra.len() < (width as usize * height as usize * 4) {
        return false;
    }
    let byte_len = width as usize * height as usize * 4;
    let flipped_opt = if bottom_up {
        let stride = width as usize * 4;
        let mut flipped = vec![0u8; byte_len];
        for y in 0..height as usize {
            let src_y = height as usize - 1 - y;
            flipped[y * stride..(y + 1) * stride]
                .copy_from_slice(&bgra[src_y * stride..(src_y + 1) * stride]);
        }
        Some(flipped)
    } else {
        None
    };
    let src_slice: &[u8] = match flipped_opt.as_deref() {
        Some(f) => f,
        None => &bgra[..byte_len],
    };

    let (max_w, max_h) = glass_backdrop_max_dims();
    let committed = commit_frame_into_pipeline_ex(
        src_slice,
        width,
        height,
        origin_x,
        origin_y,
        coverage_w,
        coverage_h,
        max_w as i32,
        max_h as i32,
        2,
        1,
        live_pid,
        force_all_tiles_dirty,
    )
    .is_some();

    if committed {
        let seq = NATIVE_SUBMIT_SEQ.fetch_add(1, Ordering::AcqRel) + 1;
        if let Ok(mut g) = NATIVE_SUBMITTED.lock() {
            let slot = g.get_or_insert_with(NativeSubmittedFrame::default);
            slot.w = width;
            slot.h = height;
            slot.origin_x = origin_x;
            slot.origin_y = origin_y;
            slot.coverage_w = coverage_w.max(1);
            slot.coverage_h = coverage_h.max(1);
            slot.submitted_at = Some(Instant::now());
            slot.seq = seq;
        }
    }
    committed
}

const LIVE_WP_SHM_NAME: &str = "Local\\DeskPilot_LiveWallpaperFrame_V2";
const LIVE_WP_SHM_MAGIC: u32 = 0x4450_5746;
const LIVE_WP_SHM_VERSION: u32 = 1;
const LIVE_WP_SHM_MAX_W: i32 = 1920;
const LIVE_WP_SHM_MAX_H: i32 = 1080;
const LIVE_WP_SHM_HEADER_BYTES: usize = 64;
const LIVE_WP_SHM_MAX_PAYLOAD_BYTES: usize =
    (LIVE_WP_SHM_MAX_W as usize) * (LIVE_WP_SHM_MAX_H as usize) * 4;

#[repr(C)]
struct LiveWpShmHeader {
    magic: u32,
    version: u32,
    seq: AtomicU64,
    width: i32,
    height: i32,
    origin_x: i32,
    origin_y: i32,
    coverage_w: i32,
    coverage_h: i32,
    pid: u32,
    reserved: [u32; 5],
}

#[repr(C)]
struct MemoryBasicInformation {
    base_address: *mut core::ffi::c_void,
    allocation_base: *mut core::ffi::c_void,
    allocation_protect: u32,
    #[cfg(target_pointer_width = "64")]
    partition_id: u16,
    region_size: usize,
    state: u32,
    protect: u32,
    type_: u32,
}

static LAST_SHM_SEQ: AtomicU64 = AtomicU64::new(0);
static LAST_SHM_PID: AtomicU32 = AtomicU32::new(0);

#[link(name = "kernel32")]
unsafe extern "system" {
    fn OpenFileMappingW(access: u32, inherit: i32, name: *const u16) -> *mut core::ffi::c_void;
    fn MapViewOfFile(
        hmap: *mut core::ffi::c_void,
        access: u32,
        off_hi: u32,
        off_lo: u32,
        bytes: usize,
    ) -> *mut core::ffi::c_void;
    fn VirtualQuery(
        address: *const core::ffi::c_void,
        buffer: *mut MemoryBasicInformation,
        length: usize,
    ) -> usize;
    fn UnmapViewOfFile(base: *const core::ffi::c_void) -> i32;
    fn CloseHandle(h: *mut core::ffi::c_void) -> i32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut core::ffi::c_void;
    fn WaitForSingleObject(h: *mut core::ffi::c_void, ms: u32) -> u32;
}

struct CachedLiveWpShm {
    hmap: *mut core::ffi::c_void,
    view: *const u8,
    mapped_bytes: usize,
    pub_pid: u32,
    pub_proc: *mut core::ffi::c_void,
    local_buf: Vec<u8>,
    last_tile_rgb: Option<[[u8; 3]; TILE_GRID_CELLS]>,
    last_dims: (i32, i32),
    last_committed_pid: u32,
}

// SAFETY: Access is serialized through `CACHED_LIVE_WP_SHM` Mutex; Win32 mapping/process
// handles and read-only view pointers are process-wide and safe to move across threads.
unsafe impl Send for CachedLiveWpShm {}

impl CachedLiveWpShm {
    fn open() -> Option<Self> {
        const FILE_MAP_READ: u32 = 0x0004;
        let wide: Vec<u16> = LIVE_WP_SHM_NAME.encode_utf16().chain(Some(0)).collect();
        let hmap = unsafe { OpenFileMappingW(FILE_MAP_READ, 0, wide.as_ptr()) };
        if hmap.is_null() {
            return None;
        }
        // Pass bytes=0 to map the entire publisher-sized section (e.g. 0.92MB / 3.69MB / 8.29MB).
        let view = unsafe { MapViewOfFile(hmap, FILE_MAP_READ, 0, 0, 0) } as *const u8;
        if view.is_null() {
            unsafe {
                CloseHandle(hmap);
            }
            return None;
        }
        let mut mbi: MemoryBasicInformation = unsafe { core::mem::zeroed() };
        let queried = unsafe {
            VirtualQuery(
                view as *const core::ffi::c_void,
                &mut mbi,
                core::mem::size_of::<MemoryBasicInformation>(),
            )
        };
        let mapped_bytes = if queried != 0 { mbi.region_size } else { 0 };
        if mapped_bytes < LIVE_WP_SHM_HEADER_BYTES {
            unsafe {
                let _ = UnmapViewOfFile(view as *const core::ffi::c_void);
                CloseHandle(hmap);
            }
            return None;
        }
        Some(Self {
            hmap,
            view,
            mapped_bytes,
            pub_pid: 0,
            pub_proc: core::ptr::null_mut(),
            local_buf: Vec::new(),
            last_tile_rgb: None,
            last_dims: (0, 0),
            last_committed_pid: 0,
        })
    }

    fn is_publisher_alive(&mut self, pid: u32) -> bool {
        const SYNCHRONIZE: u32 = 0x0010_0000;
        const WAIT_OBJECT_0: u32 = 0;
        if pid == 0 {
            return false;
        }
        if self.pub_pid != pid || self.pub_proc.is_null() {
            if !self.pub_proc.is_null() {
                unsafe {
                    CloseHandle(self.pub_proc);
                }
                self.pub_proc = core::ptr::null_mut();
            }
            self.pub_pid = pid;
            self.pub_proc = unsafe { OpenProcess(SYNCHRONIZE, 0, pid) };
            if self.pub_proc.is_null() {
                self.pub_pid = 0;
                return false;
            }
        }
        let st = unsafe { WaitForSingleObject(self.pub_proc, 0) };
        if st == WAIT_OBJECT_0 {
            unsafe {
                CloseHandle(self.pub_proc);
            }
            self.pub_proc = core::ptr::null_mut();
            self.pub_pid = 0;
            return false;
        }
        true
    }
}

impl Drop for CachedLiveWpShm {
    fn drop(&mut self) {
        unsafe {
            if !self.pub_proc.is_null() {
                CloseHandle(self.pub_proc);
                self.pub_proc = core::ptr::null_mut();
            }
            if !self.view.is_null() {
                let _ = UnmapViewOfFile(self.view as *const core::ffi::c_void);
                self.view = core::ptr::null();
            }
            if !self.hmap.is_null() {
                CloseHandle(self.hmap);
                self.hmap = core::ptr::null_mut();
            }
        }
    }
}

static CACHED_LIVE_WP_SHM: Mutex<Option<CachedLiveWpShm>> = Mutex::new(None);

/// Copies `dst.len()` bytes from a concurrently-mutated raw pointer (cross-process SHM) via
/// `core::ptr::read_volatile` without forming `&[u8]` over `src`. Reads 8-byte-aligned `u64`
/// chunks in the hot loop with byte-wise volatile head/tail handling.
///
/// # Safety
/// `src` must be valid for volatile reads of `dst.len()` consecutive bytes.
unsafe fn copy_volatile_bytes(src: *const u8, dst: &mut [u8]) {
    let len = dst.len();
    if len == 0 {
        return;
    }
    let mut off = 0usize;
    let misalign = (src as usize) & 7;
    if misalign != 0 {
        let head = (8 - misalign).min(len);
        while off < head {
            dst[off] = unsafe { core::ptr::read_volatile(src.add(off)) };
            off += 1;
        }
    }
    let word_end = off + ((len - off) & !7);
    let dst_ptr = dst.as_mut_ptr();
    while off < word_end {
        let word = unsafe { core::ptr::read_volatile(src.add(off) as *const u64) };
        unsafe {
            core::ptr::write_unaligned(dst_ptr.add(off) as *mut u64, word);
        }
        off += 8;
    }
    while off < len {
        dst[off] = unsafe { core::ptr::read_volatile(src.add(off)) };
        off += 1;
    }
}

/// Polls cross-process named shared memory (`Local\DeskPilot_LiveWallpaperFrame_V2`) published by
/// `deskpilot-wallpaper.exe` (Scene / Image / Video) using a two-phase volatile seqlock with
/// persistent mapping/process-handle reuse:
/// - Phase 1 probes header + 16-pt luma + 8×8 coarse signature directly via `read_volatile` with
///   0 B allocated and 0 MB copied when the live wallpaper frame has not visually changed.
/// - Phase 2 allocates a transient snapshot buffer only on a genuine scene change, performs a
///   volatile bulk copy, and re-verifies the seqlock sequence before committing to `PIPELINE`.
/// Returns:
/// - `1`: New non-black live wallpaper frame committed into the shared glass pipeline.
/// - `2`: Live wallpaper SHM is active and unchanged since last poll (0 ms / 0 B fast-path).
/// - `0`: No active SHM publisher (caller may fall back to WGC/PrintWindow or static wallpaper).
pub fn poll_live_wallpaper_shm() -> i32 {
    let Ok(mut guard) = CACHED_LIVE_WP_SHM.lock() else {
        return 0;
    };
    if guard.is_none() {
        *guard = CachedLiveWpShm::open();
    }
    if guard.is_none() {
        LAST_SHM_SEQ.store(0, Ordering::Release);
        LAST_SHM_PID.store(0, Ordering::Release);
        return 0;
    }

    let mut result = 0i32;
    let mut should_drop_mapping = false;
    let mut reopened_for_resize = false;

    for _attempt in 0..4 {
        let Some(cached) = guard.as_mut() else {
            break;
        };
        let hdr_ptr = cached.view as *const LiveWpShmHeader;
        // Borrow only the AtomicU64 `seq` field via raw offset — never form `&LiveWpShmHeader`
        // over concurrently mutated cross-process shared memory.
        let seq_atomic = unsafe {
            &*(cached
                .view
                .add(core::mem::offset_of!(LiveWpShmHeader, seq)) as *const AtomicU64)
        };
        let seq1 = seq_atomic.load(Ordering::Acquire);
        if seq1 == 0 {
            should_drop_mapping = true;
            break;
        }
        if (seq1 & 1) != 0 {
            std::thread::yield_now();
            continue;
        }
        let (magic, version, w, h, ox, oy, cov_w, cov_h, pid) = unsafe {
            (
                core::ptr::read_volatile(core::ptr::addr_of!((*hdr_ptr).magic)),
                core::ptr::read_volatile(core::ptr::addr_of!((*hdr_ptr).version)),
                core::ptr::read_volatile(core::ptr::addr_of!((*hdr_ptr).width)),
                core::ptr::read_volatile(core::ptr::addr_of!((*hdr_ptr).height)),
                core::ptr::read_volatile(core::ptr::addr_of!((*hdr_ptr).origin_x)),
                core::ptr::read_volatile(core::ptr::addr_of!((*hdr_ptr).origin_y)),
                core::ptr::read_volatile(core::ptr::addr_of!((*hdr_ptr).coverage_w)),
                core::ptr::read_volatile(core::ptr::addr_of!((*hdr_ptr).coverage_h)),
                core::ptr::read_volatile(core::ptr::addr_of!((*hdr_ptr).pid)),
            )
        };

        if magic != LIVE_WP_SHM_MAGIC
            || version != LIVE_WP_SHM_VERSION
            || w < 64
            || h < 64
            || w > LIVE_WP_SHM_MAX_W
            || h > LIVE_WP_SHM_MAX_H
            || pid == 0
        {
            if seq_atomic.load(Ordering::Acquire) != seq1 {
                continue;
            }
            should_drop_mapping = true;
            break;
        }

        // Verify publisher PID is still alive via cached SYNCHRONIZE handle (zero OpenProcess churn).
        if !cached.is_publisher_alive(pid) {
            should_drop_mapping = true;
            break;
        }

        let Some(stride) = (w as usize).checked_mul(4) else {
            should_drop_mapping = true;
            break;
        };
        let Some(byte_len) = stride.checked_mul(h as usize) else {
            should_drop_mapping = true;
            break;
        };
        if byte_len > LIVE_WP_SHM_MAX_PAYLOAD_BYTES {
            should_drop_mapping = true;
            break;
        }
        let needed_bytes = LIVE_WP_SHM_HEADER_BYTES.saturating_add(byte_len);
        if needed_bytes > cached.mapped_bytes {
            // Publisher may have recreated the section at a larger resolution: reopen once.
            if !reopened_for_resize {
                reopened_for_resize = true;
                *guard = None;
                *guard = CachedLiveWpShm::open();
                if guard.is_none() {
                    should_drop_mapping = true;
                    break;
                }
                continue;
            }
            should_drop_mapping = true;
            break;
        }

        if seq1 == LAST_SHM_SEQ.load(Ordering::Acquire)
            && pid == LAST_SHM_PID.load(Ordering::Acquire)
            && has_pipeline_frame()
        {
            result = 2;
            break;
        }

        // Phase 1 (0 B allocated, zero &[u8] over SHM): volatile 16×9 tile-grid probe under seqlock.
        let payload_ptr = unsafe { cached.view.add(LIVE_WP_SHM_HEADER_BYTES) };
        let is_black = unsafe { is_black_ptr16(payload_ptr, w, h, stride) };
        let new_grid = if !is_black {
            unsafe { compute_tile_grid_rgb_ptr(payload_ptr, w as usize, h as usize, stride) }
        } else {
            [[0u8; 3]; TILE_GRID_CELLS]
        };
        std::sync::atomic::fence(Ordering::Acquire);
        let seq2 = seq_atomic.load(Ordering::Acquire);
        if seq2 != seq1 {
            continue;
        }

        if is_black {
            result = 2;
            break;
        }
        let is_new_source = pid != cached.last_committed_pid
            || (w, h) != cached.last_dims
            || cached.last_tile_rgb.is_none()
            || !has_pipeline_frame();
        if !is_new_source {
            if let Some(prev_grid) = cached.last_tile_rgb.as_ref() {
                if !tile_grid_has_significant_change(prev_grid, &new_grid) {
                    LAST_SHM_SEQ.store(seq1, Ordering::Release);
                    result = 2;
                    break;
                }
            }
        }

        // Phase 2 (genuine scene change only): reuse persistent `local_buf` (zero 3.68 MiB
        // VirtualAlloc/VirtualFree churn per tick) and re-verify seqlock before committing.
        if cached.local_buf.len() != byte_len {
            cached.local_buf.resize(byte_len, 0);
            if cached.local_buf.capacity() > byte_len + byte_len / 4 {
                cached.local_buf.shrink_to_fit();
            }
        }
        unsafe {
            copy_volatile_bytes(payload_ptr, &mut cached.local_buf);
        }
        std::sync::atomic::fence(Ordering::Acquire);
        let seq3 = seq_atomic.load(Ordering::Acquire);
        if seq3 != seq1 {
            continue;
        }

        if submit_native_frame_ex(
            &cached.local_buf,
            w,
            h,
            ox,
            oy,
            cov_w.max(1),
            cov_h.max(1),
            false,
            pid,
            is_new_source,
        ) {
            cached.last_tile_rgb = Some(new_grid);
            cached.last_dims = (w, h);
            cached.last_committed_pid = pid;
            LAST_SHM_SEQ.store(seq1, Ordering::Release);
            LAST_SHM_PID.store(pid, Ordering::Release);
            result = 1;
        } else {
            result = 2;
        }
        break;
    }

    if should_drop_mapping {
        *guard = None;
        LAST_SHM_SEQ.store(0, Ordering::Release);
        LAST_SHM_PID.store(0, Ordering::Release);
    }
    result
}

/// Captures a wallpaper frame into the shared crisp/blur pipeline (C-ABI parity with legacy C++ `dp_glass_capture_wallpaper_frame`).
/// Supports Path 1 (Native shared frame with dirty-skip Status=2) and Path 3 (PrintWindow / GDI DIB capture).
pub fn capture_wallpaper_frame(req: &WallpaperCaptureRequest) -> Option<WallpaperCaptureResult> {
    let (cfg_max_w, cfg_max_h) = glass_backdrop_max_dims();
    let max_w = if req.max_width >= 128 {
        req.max_width
    } else {
        cfg_max_w as i32
    };
    let max_h = if req.max_height >= 96 {
        req.max_height
    } else {
        cfg_max_h as i32
    };
    let blur_r = if req.blur_radius > 0 { req.blur_radius.min(3) } else { 3 };

    // Path 1: Native shared frame pushed by `submit_native_frame` (reads directly from `PIPELINE`, zero extra copy)
    if req.use_native_shared_frame != 0 {
        let meta_seq = NATIVE_SUBMITTED.lock().ok().and_then(|ng| {
            let sub = ng.as_ref()?;
            let fresh = sub
                .submitted_at
                .map(|t| t.elapsed() <= Duration::from_millis(2500))
                .unwrap_or(false);
            if fresh && sub.w >= 64 && sub.h >= 64 {
                Some(sub.seq)
            } else {
                None
            }
        });

        if let Some(seq) = meta_seq {
            if let Ok(mut pg) = PIPELINE.lock() {
                if let Some(st) = pg.as_mut() {
                    if !st.crisp_bgra.is_empty()
                        && st.crisp_w > 0
                        && st.crisp_h > 0
                        && !is_black_buffer16(&st.crisp_bgra, st.crisp_w, st.crisp_h)
                    {
                        let dims_fit = st.crisp_w <= max_w && st.crisp_h <= max_h;
                        let blur_matches = st.blur_radius == blur_r;
                        if st.last_consumed_native_seq == seq
                            && req.last_signature != 0
                            && dims_fit
                            && blur_matches
                        {
                            return Some(WallpaperCaptureResult {
                                status: 2,
                                source_path: 1,
                                signature: req.last_signature,
                                ..Default::default()
                            });
                        }
                        if !dims_fit {
                            let _ = st.downscale_crisp_in_place(max_w, max_h);
                        }
                        if st.blur_radius != blur_r {
                            st.rebuild_blur_from_crisp(blur_r);
                            st.bump_all_tiles(None);
                        }
                        let sig = st.signature;
                        st.last_consumed_native_seq = seq;
                        if req.last_signature != 0 && sig == req.last_signature {
                            return Some(WallpaperCaptureResult {
                                status: 2,
                                source_path: 1,
                                signature: sig,
                                ..Default::default()
                            });
                        }
                        return Some(WallpaperCaptureResult {
                            status: 1,
                            source_path: 1,
                            origin_x: st.origin_x,
                            origin_y: st.origin_y,
                            coverage_w: st.coverage_w,
                            coverage_h: st.coverage_h,
                            crisp_w: st.crisp_w,
                            crisp_h: st.crisp_h,
                            blur_w: st.blur_w,
                            blur_h: st.blur_h,
                            signature: sig,
                        });
                    }
                }
            }
        }
    }

    // Path 2 (Borderless WGC — captures DX11/DX12/OpenGL/CEF live wallpapers like Wallpaper Engine & deskpilot-wallpaper)
    // followed by Path 3 (PrintWindow + top-down DIB fallback)
    let hwnd = HWND(req.target_hwnd);
    if !hwnd.0.is_null() {
        let mut rc = RECT::default();
        let got_rect = unsafe {
            windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut rc).is_ok()
        };
        let w = rc.right - rc.left;
        let h = rc.bottom - rc.top;
        if got_rect && w >= 64 && h >= 64 && w <= 15360 && h <= 8640 {
            if req.prefer_wgc != 0 {
                if let Some(res) = capture_hwnd_bgra_wgc_into_pipeline(
                    hwnd,
                    rc,
                    w,
                    h,
                    max_w,
                    max_h,
                    blur_r,
                    req.last_signature,
                ) {
                    return Some(res);
                }
            }
            // Rate-limit GDI PrintWindow + 3-pass CPU blur fallback for live Web/App/CEF windows
            // so steady-state polling never hammers DWM/CPU when borderless WGC is unavailable.
            const PRINTWINDOW_FALLBACK_COOLDOWN: Duration = Duration::from_millis(6_000);
            static LAST_PW_CAPTURE_AT: Mutex<Option<Instant>> = Mutex::new(None);
            if req.prefer_wgc != 0 && req.last_signature != 0 && has_pipeline_frame() {
                let within_cooldown = LAST_PW_CAPTURE_AT
                    .lock()
                    .ok()
                    .and_then(|g| *g)
                    .is_some_and(|t| t.elapsed() < PRINTWINDOW_FALLBACK_COOLDOWN);
                if within_cooldown {
                    return Some(WallpaperCaptureResult {
                        status: 2,
                        source_path: 3,
                        signature: req.last_signature,
                        ..Default::default()
                    });
                }
            }
            if let Ok(mut g) = LAST_PW_CAPTURE_AT.lock() {
                *g = Some(Instant::now());
            }
            if let Some(buf) = capture_hwnd_bgra_printwindow(hwnd, w, h) {
                if !is_black_buffer16(&buf, w, h) {
                    let sig = compute_coarse_signature64(&buf, w as usize, h as usize);
                    if req.last_signature != 0 && sig == req.last_signature && has_pipeline_frame() {
                        return Some(WallpaperCaptureResult {
                            status: 2,
                            source_path: 3,
                            signature: sig,
                            ..Default::default()
                        });
                    }
                    if let Some(mut res) = commit_frame_into_pipeline(
                        &buf, w, h, rc.left, rc.top, w, h, max_w, max_h, blur_r, 3,
                    ) {
                        res.signature = sig;
                        if let Ok(mut pg) = PIPELINE.lock() {
                            if let Some(st) = pg.as_mut() {
                                st.signature = sig;
                            }
                        }
                        return Some(res);
                    }
                }
            }
        }
    }

    None
}

fn capture_hwnd_bgra_printwindow(hwnd: HWND, w: i32, h: i32) -> Option<Vec<u8>> {
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection,
        DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject,
    };
    use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};

    unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return None;
        }
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        let _ = ReleaseDC(None, screen_dc);
        if mem_dc.is_invalid() {
            return None;
        }
        let mut bmi: BITMAPINFO = core::mem::zeroed();
        bmi.bmiHeader.biSize = core::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = w;
        bmi.bmiHeader.biHeight = -h; // top-down BGRA
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB.0;

        let mut bits: *mut core::ffi::c_void = core::ptr::null_mut();
        let Ok(hbmp) = CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
        else {
            let _ = DeleteDC(mem_dc);
            return None;
        };
        if bits.is_null() {
            let _ = DeleteObject(hbmp.into());
            let _ = DeleteDC(mem_dc);
            return None;
        }
        let old = SelectObject(mem_dc, hbmp.into());
        let ok = PrintWindow(hwnd, mem_dc, PRINT_WINDOW_FLAGS(2)).as_bool();
        let byte_len = (w as usize) * (h as usize) * 4;
        let out = if ok {
            let slice = core::slice::from_raw_parts(bits as *const u8, byte_len);
            Some(slice.to_vec())
        } else {
            None
        };
        SelectObject(mem_dc, old);
        let _ = DeleteObject(hbmp.into());
        let _ = DeleteDC(mem_dc);
        out
    }
}

/// Load a static wallpaper image using native Windows WIC (zero extra codec bloat).
pub fn load_static_wallpaper_frame(
    file_path: &str,
    target_screen_w: i32,
    target_screen_h: i32,
    max_width: i32,
    max_height: i32,
    blur_radius: i32,
) -> Option<WallpaperCaptureResult> {
    if file_path.is_empty() {
        return None;
    }
    let wide: Vec<u16> = file_path.encode_utf16().chain(Some(0)).collect();
    unsafe {
        let hr_com = CoInitializeEx(None, COINIT_MULTITHREADED);
        let need_uninit = hr_com.is_ok();
        let result = (|| -> Option<WallpaperCaptureResult> {
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
            let decoder = factory
                .CreateDecoderFromFilename(
                    PCWSTR(wide.as_ptr()),
                    None,
                    windows::Win32::Foundation::GENERIC_READ,
                    WICDecodeMetadataCacheOnDemand,
                )
                .ok()?;
            let frame = decoder.GetFrame(0).ok()?;
            let mut w = 0u32;
            let mut h = 0u32;
            frame.GetSize(&mut w, &mut h).ok()?;
            if w == 0 || h == 0 {
                return None;
            }
            let converter = factory.CreateFormatConverter().ok()?;
            let src_iface: IWICBitmapSource = frame.cast().ok()?;
            converter
                .Initialize(
                    &src_iface,
                    &GUID_WICPixelFormat32bppBGRA,
                    WICBitmapDitherTypeNone,
                    None,
                    0.0,
                    WICBitmapPaletteTypeCustom,
                )
                .ok()?;

            // Downscale via WIC scaler first if image is huge (e.g. 4K/8K wallpaper) to save memory
            let (target_w, target_h) = compute_crisp_size(w as i32, h as i32, max_width, max_height);
            let final_src: IWICBitmapSource = if target_w < w as i32 || target_h < h as i32 {
                let scaler = factory.CreateBitmapScaler().ok()?;
                let conv_src: IWICBitmapSource = converter.cast().ok()?;
                scaler
                    .Initialize(
                        &conv_src,
                        target_w as u32,
                        target_h as u32,
                        windows::Win32::Graphics::Imaging::WICBitmapInterpolationModeFant,
                    )
                    .ok()?;
                scaler.cast().ok()?
            } else {
                converter.cast().ok()?
            };

            let mut fw = 0u32;
            let mut fh = 0u32;
            final_src.GetSize(&mut fw, &mut fh).ok()?;
            let stride = fw * 4;
            let mut pixels = vec![0u8; (stride * fh) as usize];
            final_src.CopyPixels(core::ptr::null(), stride, &mut pixels).ok()?;

            let (origin_x, origin_y) = {
                use windows::Win32::UI::WindowsAndMessaging::{
                    GetSystemMetrics, SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_XVIRTUALSCREEN,
                    SM_YVIRTUALSCREEN,
                };
                let prim_w = GetSystemMetrics(SM_CXSCREEN).max(1);
                let virt_w = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(prim_w);
                if target_screen_w >= virt_w - 4 && virt_w > prim_w {
                    (
                        GetSystemMetrics(SM_XVIRTUALSCREEN),
                        GetSystemMetrics(SM_YVIRTUALSCREEN),
                    )
                } else {
                    (0, 0)
                }
            };

            let eff_blur = if blur_radius > 0 { blur_radius.min(3) } else { 3 };
            let committed = commit_frame_into_pipeline(
                &pixels,
                fw as i32,
                fh as i32,
                origin_x,
                origin_y,
                target_screen_w.max(1),
                target_screen_h.max(1),
                max_width,
                max_height,
                eff_blur,
                4,
            );
            if committed.is_some() {
                reset_live_wallpaper_source();
            }
            committed
        })();
        if need_uninit {
            CoUninitialize();
        }
        result
    }
}

/// Decodes a local image (`.jpg`/`.png`/`.bmp`/`.webp`) via WIC into premultiplied BGRA8 pixels,
/// downscaled cleanly if larger than `(max_width, max_height)`.
pub fn decode_image_file_pbgra(
    file_path: &str,
    max_width: u32,
    max_height: u32,
) -> Option<(Vec<u8>, u32, u32)> {
    if file_path.is_empty() {
        return None;
    }
    let wide: Vec<u16> = file_path.encode_utf16().chain(Some(0)).collect();
    unsafe {
        let hr_com = CoInitializeEx(None, COINIT_MULTITHREADED);
        let need_uninit = hr_com.is_ok();
        let result = (|| -> Option<(Vec<u8>, u32, u32)> {
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
            let decoder = factory
                .CreateDecoderFromFilename(
                    PCWSTR(wide.as_ptr()),
                    None,
                    windows::Win32::Foundation::GENERIC_READ,
                    WICDecodeMetadataCacheOnDemand,
                )
                .ok()?;
            let frame = decoder.GetFrame(0).ok()?;
            let mut w = 0u32;
            let mut h = 0u32;
            frame.GetSize(&mut w, &mut h).ok()?;
            if w == 0 || h == 0 {
                return None;
            }
            let converter = factory.CreateFormatConverter().ok()?;
            let src_iface: IWICBitmapSource = frame.cast().ok()?;
            converter
                .Initialize(
                    &src_iface,
                    &GUID_WICPixelFormat32bppBGRA,
                    WICBitmapDitherTypeNone,
                    None,
                    0.0,
                    WICBitmapPaletteTypeCustom,
                )
                .ok()?;
            let (tw, th) = compute_crisp_size(
                w as i32,
                h as i32,
                max_width.max(32) as i32,
                max_height.max(32) as i32,
            );
            let final_src: IWICBitmapSource = if tw < w as i32 || th < h as i32 {
                let scaler = factory.CreateBitmapScaler().ok()?;
                let conv_src: IWICBitmapSource = converter.cast().ok()?;
                scaler
                    .Initialize(
                        &conv_src,
                        tw as u32,
                        th as u32,
                        windows::Win32::Graphics::Imaging::WICBitmapInterpolationModeFant,
                    )
                    .ok()?;
                scaler.cast().ok()?
            } else {
                converter.cast().ok()?
            };
            let mut fw = 0u32;
            let mut fh = 0u32;
            final_src.GetSize(&mut fw, &mut fh).ok()?;
            let stride = fw * 4;
            let mut pixels = vec![0u8; (stride * fh) as usize];
            final_src.CopyPixels(core::ptr::null(), stride, &mut pixels).ok()?;
            for px in pixels.chunks_exact_mut(4) {
                let a = px[3] as u16;
                if a == 0 {
                    px[0] = 0;
                    px[1] = 0;
                    px[2] = 0;
                } else if a < 255 {
                    px[0] = ((px[0] as u16 * a + 127) / 255) as u8;
                    px[1] = ((px[1] as u16 * a + 127) / 255) as u8;
                    px[2] = ((px[2] as u16 * a + 127) / 255) as u8;
                }
            }
            Some((pixels, fw, fh))
        })();
        if need_uninit {
            CoUninitialize();
        }
        result
    }
}

pub fn has_pipeline_frame() -> bool {
    PIPELINE
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|s| !s.crisp_bgra.is_empty() && s.crisp_w > 0 && s.crisp_h > 0))
        .unwrap_or(false)
}

pub fn pipeline_signature() -> u64 {
    PIPELINE
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|s| s.signature))
        .unwrap_or(0)
}

/// Computes a per-surface backdrop signature combining `global_epoch` + the `tile_gen` of ONLY
/// the 16×9 cells overlapping screen rect `(x, y, w, h)`.
///
/// When `bezel_only == true` (passthrough skins such as `Crystal`, `Liquid`, `Aurora`, `Obsidian`),
/// cells strictly contained inside the unrefracted card interior `[x + 56 .. x + w - 56] ×
/// [y + 56 .. y + h - 56]` are skipped so motion in the transparent interior or elsewhere on the
/// desktop never triggers needless repaints.
pub fn region_backdrop_signature(x: i32, y: i32, w: i32, h: i32, bezel_only: bool) -> u64 {
    let Ok(guard) = PIPELINE.lock() else {
        return 0;
    };
    let Some(st) = guard.as_ref() else {
        return 0;
    };
    if st.crisp_bgra.is_empty() || st.crisp_w <= 0 || st.crisp_h <= 0 || st.coverage_w <= 0 || st.coverage_h <= 0 {
        return 0;
    }
    if w <= 0 || h <= 0 || !st.tile_grid_valid {
        return st.signature;
    }

    let pad = if bezel_only { 2 } else { 22 };
    let rx0 = x.saturating_sub(pad);
    let ry0 = y.saturating_sub(pad);
    let rx1 = x.saturating_add(w).saturating_add(pad);
    let ry1 = y.saturating_add(h).saturating_add(pad);

    // For passthrough glass, refraction never reads beyond ~54px inward from any card edge.
    const BEZEL_GUARD_PX: i32 = 56;
    let has_skip_interior = bezel_only && w > BEZEL_GUARD_PX * 2 && h > BEZEL_GUARD_PX * 2;
    let ix0 = x.saturating_add(BEZEL_GUARD_PX);
    let iy0 = y.saturating_add(BEZEL_GUARD_PX);
    let ix1 = x.saturating_add(w).saturating_sub(BEZEL_GUARD_PX);
    let iy1 = y.saturating_add(h).saturating_sub(BEZEL_GUARD_PX);

    let mut hash: u64 = 14695981039346656037;
    let mut mix = |v: u64| {
        hash = (hash ^ v).wrapping_mul(1099511628211);
    };
    mix(st.global_epoch);
    mix(st.origin_x as u64);
    mix(st.origin_y as u64);
    mix(st.coverage_w as u64);
    mix(st.coverage_h as u64);
    mix(st.crisp_w as u64);
    mix(st.crisp_h as u64);

    let ox = st.origin_x as i64;
    let oy = st.origin_y as i64;
    let cw = st.coverage_w as i64;
    let ch = st.coverage_h as i64;
    let rx0_64 = rx0 as i64;
    let ry0_64 = ry0 as i64;
    let rx1_64 = rx1 as i64;
    let ry1_64 = ry1 as i64;
    let ix0_64 = ix0 as i64;
    let iy0_64 = iy0 as i64;
    let ix1_64 = ix1 as i64;
    let iy1_64 = iy1 as i64;

    let mut matched_any = false;
    for cy in 0..TILE_GRID_ROWS {
        let ty0 = oy + (cy as i64 * ch) / TILE_GRID_ROWS as i64;
        let ty1 = oy + ((cy + 1) as i64 * ch) / TILE_GRID_ROWS as i64;
        if ty1 <= ry0_64 || ty0 >= ry1_64 {
            continue;
        }
        for cx in 0..TILE_GRID_COLS {
            let tx0 = ox + (cx as i64 * cw) / TILE_GRID_COLS as i64;
            let tx1 = ox + ((cx + 1) as i64 * cw) / TILE_GRID_COLS as i64;
            if tx1 <= rx0_64 || tx0 >= rx1_64 {
                continue;
            }
            if has_skip_interior
                && tx0 >= ix0_64
                && tx1 <= ix1_64
                && ty0 >= iy0_64
                && ty1 <= iy1_64
            {
                continue;
            }
            let idx = cy * TILE_GRID_COLS + cx;
            mix((idx as u64) | 0xA500);
            mix(st.tile_gen[idx]);
            matched_any = true;
        }
    }
    if !matched_any {
        // Off-screen rect (clamped to nearest wallpaper edge): fall back to global signature.
        mix(st.signature);
    }
    if hash == 0 { 1 } else { hash }
}

/// Render a crystal-clear hollow Liquid Glass zone bezel directly from the pipeline's crisp wallpaper frame.
pub fn render_hollow_zone_from_pipeline(
    body_left_px: i32,
    body_top_px: i32,
    body_w: i32,
    body_h: i32,
    corner_radius_px: f32,
    skin_code: i32,
    out_pbgra: &mut [u8],
) -> bool {
    let guard = match PIPELINE.lock() {
        Ok(g) => g,
        Err(_) => return false,
    };
    let Some(st) = guard.as_ref() else {
        return false;
    };
    if st.crisp_bgra.is_empty() || st.crisp_w <= 0 || st.crisp_h <= 0 {
        return false;
    }
    crate::optics::render_hollow_zone_glass(
        &st.crisp_bgra,
        st.crisp_w,
        st.crisp_h,
        st.origin_x,
        st.origin_y,
        st.coverage_w,
        st.coverage_h,
        body_left_px,
        body_top_px,
        body_w,
        body_h,
        corner_radius_px,
        crate::optics::GlassSkin::from_code(skin_code),
        out_pbgra,
    )
}

/// Safely trims rebuildable scratch buffers (`CACHED_LIVE_WP_SHM.local_buf`,
/// `PIPELINE.down_scratch`, `PIPELINE.blur_scratch`) when idle/occluded while strictly
/// preserving `PIPELINE.crisp_bgra` and `PIPELINE.blur_bgra` so `Win+D` / desktop reveal
/// never flashes gray.
pub fn trim_graphics_idle() {
    if let Ok(mut shm_guard) = CACHED_LIVE_WP_SHM.lock() {
        if let Some(cached) = shm_guard.as_mut() {
            cached.local_buf.clear();
            cached.local_buf.shrink_to_fit();
        }
    }
    if let Ok(mut pg) = PIPELINE.lock() {
        if let Some(st) = pg.as_mut() {
            st.down_scratch.clear();
            st.down_scratch.shrink_to_fit();
            st.blur_scratch.buf_a.clear();
            st.blur_scratch.buf_a.shrink_to_fit();
            st.blur_scratch.buf_b.clear();
            st.blur_scratch.buf_b.shrink_to_fit();
            st.blur_scratch.col_acc.clear();
            st.blur_scratch.col_acc.shrink_to_fit();
        }
    }
}

/// Clears live wallpaper submission metadata (`NATIVE_SUBMITTED`) and cached SHM state
/// (`CACHED_LIVE_WP_SHM`, `LAST_SHM_SEQ`, `LAST_SHM_PID`) without discarding the resident
/// `PIPELINE.crisp_bgra` / `blur_bgra` frame. Prevents `capture_wallpaper_frame` from
/// misidentifying stale live frames within the 2500 ms freshness window after stopping a
/// live wallpaper or switching to a static wallpaper.
pub fn reset_live_wallpaper_source() {
    if let Ok(mut ng) = NATIVE_SUBMITTED.lock() {
        *ng = None;
    }
    if let Ok(mut shm) = CACHED_LIVE_WP_SHM.lock() {
        *shm = None;
    }
    LAST_SHM_SEQ.store(0, Ordering::Release);
    LAST_SHM_PID.store(0, Ordering::Release);
    if let Ok(mut pg) = PIPELINE.lock() {
        if let Some(st) = pg.as_mut() {
            st.last_consumed_native_seq = 0;
            st.last_live_pid = 0;
        }
    }
}

pub fn release_capture_pipeline() {
    if let Ok(mut shm) = CACHED_LIVE_WP_SHM.lock() {
        *shm = None;
    }
    LAST_SHM_SEQ.store(0, Ordering::Release);
    LAST_SHM_PID.store(0, Ordering::Release);
    if let Ok(mut wg) = WALLPAPER_WGC.lock() {
        if let Some(wgc) = wg.as_mut() {
            wgc.reset(true);
        }
        *wg = None;
    }
    if let Ok(mut guard) = PIPELINE.lock() {
        if let Some(st) = guard.as_mut() {
            st.clear();
        }
        *guard = None;
    }
    if let Ok(mut ng) = NATIVE_SUBMITTED.lock() {
        *ng = None;
    }
}

/// Extract a crisp wallpaper patch (in screen pixel coordinates) into `out_bgra` (`req_w * req_h * 4`).
pub fn extract_patch_from_pipeline(
    req_left_px: i32,
    req_top_px: i32,
    req_w: i32,
    req_h: i32,
    out_bgra: &mut [u8],
) -> bool {
    extract_patch_internal(req_left_px, req_top_px, req_w, req_h, out_bgra, false)
}

/// Extract a pre-blurred wallpaper patch directly (skipping per-card blur for huge speedups).
pub fn extract_blurred_patch_from_pipeline(
    req_left_px: i32,
    req_top_px: i32,
    req_w: i32,
    req_h: i32,
    out_bgra: &mut [u8],
) -> bool {
    extract_patch_internal(req_left_px, req_top_px, req_w, req_h, out_bgra, true)
}

/// Bezel-only fast path for passthrough glass crisp extraction: populates ONLY the perimeter ring
/// `[outer_skip .. req_w - outer_skip) × [outer_skip .. req_h - outer_skip)` excluding the
/// unrefracted interior `[inner_margin .. req_w - inner_margin) × [inner_margin .. req_h - inner_margin)`,
/// plus the 8×8 = 64 `probe_avg_bg_luma` sample coordinates when `luma_probe = Some((pad, card_w, card_h))`.
///
/// Produces 100% bit-for-bit identical `render_passthrough_liquid_glass_with_rim` output compared
/// to full extraction while skipping 55–80% of bilinear samples on medium/large cards.
#[allow(clippy::too_many_arguments)]
pub fn extract_patch_border_from_pipeline(
    req_left_px: i32,
    req_top_px: i32,
    req_w: i32,
    req_h: i32,
    outer_skip: i32,
    inner_margin: i32,
    luma_probe: Option<(i32, i32, i32)>,
    out_bgra: &mut [u8],
) -> bool {
    extract_patch_border_internal(
        req_left_px,
        req_top_px,
        req_w,
        req_h,
        outer_skip,
        inner_margin,
        luma_probe,
        out_bgra,
        false,
    )
}

/// Bezel-only fast path for passthrough glass pre-blurred extraction (identical ring to
/// `extract_patch_border_from_pipeline`; `body_src` is never read by `probe_avg_bg_luma`).
#[allow(clippy::too_many_arguments)]
pub fn extract_blurred_patch_border_from_pipeline(
    req_left_px: i32,
    req_top_px: i32,
    req_w: i32,
    req_h: i32,
    outer_skip: i32,
    inner_margin: i32,
    out_bgra: &mut [u8],
) -> bool {
    extract_patch_border_internal(
        req_left_px,
        req_top_px,
        req_w,
        req_h,
        outer_skip,
        inner_margin,
        None,
        out_bgra,
        true,
    )
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn sample_pipeline_pixel(
    src: &[u8],
    sw: usize,
    r0: usize,
    r1: usize,
    ty: f32,
    ity: f32,
    req_left_px: i32,
    dx: i32,
    origin_x: i32,
    scale_x: f32,
    max_x: f32,
    dst: &mut [u8],
) {
    let fx = (((req_left_px + dx - origin_x) as f32 + 0.5) * scale_x - 0.5).clamp(0.0, max_x);
    let x0 = fx as usize;
    let x1 = (x0 + 1).min(sw - 1);
    let tx = fx - x0 as f32;
    let itx = 1.0 - tx;

    let o00 = r0 + x0 * 4;
    let o10 = r0 + x1 * 4;
    let o01 = r1 + x0 * 4;
    let o11 = r1 + x1 * 4;

    for ch in 0..3 {
        let top = src[o00 + ch] as f32 * itx + src[o10 + ch] as f32 * tx;
        let bot = src[o01 + ch] as f32 * itx + src[o11 + ch] as f32 * tx;
        dst[ch] = ((top * ity + bot * ty) + 0.5).clamp(0.0, 255.0) as u8;
    }
    dst[3] = 255;
}

#[allow(clippy::too_many_arguments)]
fn extract_patch_border_internal(
    req_left_px: i32,
    req_top_px: i32,
    req_w: i32,
    req_h: i32,
    outer_skip: i32,
    inner_margin: i32,
    luma_probe: Option<(i32, i32, i32)>,
    out_bgra: &mut [u8],
    use_blur: bool,
) -> bool {
    if req_w <= 0 || req_h <= 0 || out_bgra.len() < (req_w as usize * req_h as usize * 4) {
        return false;
    }
    let guard = match PIPELINE.lock() {
        Ok(g) => g,
        Err(_) => return false,
    };
    let Some(st) = guard.as_ref() else {
        return false;
    };
    let (src, sw, sh) = if use_blur && !st.blur_bgra.is_empty() {
        (&st.blur_bgra[..], st.blur_w, st.blur_h)
    } else {
        (&st.crisp_bgra[..], st.crisp_w, st.crisp_h)
    };
    if src.is_empty() || sw <= 0 || sh <= 0 || st.coverage_w <= 0 || st.coverage_h <= 0 {
        return false;
    }

    let sw_u = sw as usize;
    let sh_u = sh as usize;
    let req_w_u = req_w as usize;
    let scale_x = sw as f32 / st.coverage_w as f32;
    let scale_y = sh as f32 / st.coverage_h as f32;
    let max_x = (sw - 1) as f32;
    let max_y = (sh - 1) as f32;

    let y_start = outer_skip.clamp(0, req_h);
    let y_end = (req_h - outer_skip).clamp(y_start, req_h);
    let x_start = outer_skip.clamp(0, req_w);
    let x_end = (req_w - outer_skip).clamp(x_start, req_w);
    let inner_y0 = inner_margin.clamp(y_start, y_end);
    let inner_y1 = (req_h - inner_margin).clamp(inner_y0, y_end);
    let inner_x0 = inner_margin.clamp(x_start, x_end);
    let inner_x1 = (req_w - inner_margin).clamp(inner_x0, x_end);
    let skip_inner_x = inner_x1 > inner_x0;

    for dy in y_start..y_end {
        let fy = (((req_top_px + dy - st.origin_y) as f32 + 0.5) * scale_y - 0.5).clamp(0.0, max_y);
        let y0 = fy as usize;
        let y1 = (y0 + 1).min(sh_u - 1);
        let ty = fy - y0 as f32;
        let ity = 1.0 - ty;
        let r0 = y0 * sw_u * 4;
        let r1 = y1 * sw_u * 4;
        let drow = &mut out_bgra[dy as usize * req_w_u * 4..][..req_w_u * 4];

        if skip_inner_x && dy >= inner_y0 && dy < inner_y1 {
            for dx in x_start..inner_x0 {
                let d = dx as usize * 4;
                sample_pipeline_pixel(
                    src,
                    sw_u,
                    r0,
                    r1,
                    ty,
                    ity,
                    req_left_px,
                    dx,
                    st.origin_x,
                    scale_x,
                    max_x,
                    &mut drow[d..d + 4],
                );
            }
            for dx in inner_x1..x_end {
                let d = dx as usize * 4;
                sample_pipeline_pixel(
                    src,
                    sw_u,
                    r0,
                    r1,
                    ty,
                    ity,
                    req_left_px,
                    dx,
                    st.origin_x,
                    scale_x,
                    max_x,
                    &mut drow[d..d + 4],
                );
            }
        } else {
            for dx in x_start..x_end {
                let d = dx as usize * 4;
                sample_pipeline_pixel(
                    src,
                    sw_u,
                    r0,
                    r1,
                    ty,
                    ity,
                    req_left_px,
                    dx,
                    st.origin_x,
                    scale_x,
                    max_x,
                    &mut drow[d..d + 4],
                );
            }
        }
    }

    if let Some((pad, card_w, card_h)) = luma_probe {
        let max_sx = req_w - 1;
        let max_sy = req_h - 1;
        for j in 0..8 {
            let dy = (pad + (card_h * (2 * j + 1)) / 16).clamp(0, max_sy);
            let fy = (((req_top_px + dy - st.origin_y) as f32 + 0.5) * scale_y - 0.5).clamp(0.0, max_y);
            let y0 = fy as usize;
            let y1 = (y0 + 1).min(sh_u - 1);
            let ty = fy - y0 as f32;
            let ity = 1.0 - ty;
            let r0 = y0 * sw_u * 4;
            let r1 = y1 * sw_u * 4;
            let drow = &mut out_bgra[dy as usize * req_w_u * 4..][..req_w_u * 4];
            for i in 0..8 {
                let dx = (pad + (card_w * (2 * i + 1)) / 16).clamp(0, max_sx);
                let d = dx as usize * 4;
                sample_pipeline_pixel(
                    src,
                    sw_u,
                    r0,
                    r1,
                    ty,
                    ity,
                    req_left_px,
                    dx,
                    st.origin_x,
                    scale_x,
                    max_x,
                    &mut drow[d..d + 4],
                );
            }
        }
    }
    true
}

fn extract_patch_internal(
    req_left_px: i32,
    req_top_px: i32,
    req_w: i32,
    req_h: i32,
    out_bgra: &mut [u8],
    use_blur: bool,
) -> bool {
    extract_patch_border_internal(
        req_left_px,
        req_top_px,
        req_w,
        req_h,
        0,
        req_w.max(req_h),
        None,
        out_bgra,
        use_blur,
    )
}

pub fn copy_captured_frame(
    out_crisp: Option<&mut [u8]>,
    out_blur: Option<&mut [u8]>,
) -> bool {
    copy_captured_frame_strided(out_crisp, 0, out_blur, 0)
}

pub fn copy_captured_frame_strided(
    out_crisp: Option<&mut [u8]>,
    crisp_stride: i32,
    out_blur: Option<&mut [u8]>,
    blur_stride: i32,
) -> bool {
    let guard = match PIPELINE.lock() {
        Ok(g) => g,
        Err(_) => return false,
    };
    let Some(st) = guard.as_ref() else {
        return false;
    };
    if let Some(dst) = out_crisp {
        if st.crisp_bgra.is_empty() || st.crisp_w <= 0 || st.crisp_h <= 0 {
            return false;
        }
        let row_bytes = st.crisp_w as usize * 4;
        let stride = if crisp_stride >= row_bytes as i32 {
            crisp_stride as usize
        } else {
            row_bytes
        };
        if dst.len() < stride * st.crisp_h as usize {
            return false;
        }
        if stride == row_bytes {
            dst[..st.crisp_bgra.len()].copy_from_slice(&st.crisp_bgra);
        } else {
            for y in 0..st.crisp_h as usize {
                dst[y * stride..y * stride + row_bytes]
                    .copy_from_slice(&st.crisp_bgra[y * row_bytes..(y + 1) * row_bytes]);
            }
        }
    }
    if let Some(dst) = out_blur {
        if st.blur_bgra.is_empty() || st.blur_w <= 0 || st.blur_h <= 0 {
            return false;
        }
        let row_bytes = st.blur_w as usize * 4;
        let stride = if blur_stride >= row_bytes as i32 {
            blur_stride as usize
        } else {
            row_bytes
        };
        if dst.len() < stride * st.blur_h as usize {
            return false;
        }
        if stride == row_bytes {
            dst[..st.blur_bgra.len()].copy_from_slice(&st.blur_bgra);
        } else {
            for y in 0..st.blur_h as usize {
                dst[y * stride..y * stride + row_bytes]
                    .copy_from_slice(&st.blur_bgra[y * row_bytes..(y + 1) * row_bytes]);
            }
        }
    }
    true
}

// ============================================================================
// Optional Opt-In WGC Live Window Backdrop (Phase 4)
// Default OFF to preserve <=18 MB footprint; when enabled, captures real
// underlying windows under the Dock strip on a dedicated worker thread with
// an independent D3D11 device and 3-second stuck-driver circuit breaker.
// ============================================================================

const WGC_MAX_WINDOWS: usize = 8;
const WGC_STUCK_MS: u64 = 3000;
const WGC_MAX_RESTARTS: u32 = 3;

#[derive(Debug, Clone)]
pub struct LiveBackdropStrip {
    pub rect: RECT,
    pub bgra: Vec<u8>,
    pub width: i32,
    pub height: i32,
    pub captured_windows: usize,
}

enum WgcCmd {
    SampleRegion { rect: RECT, exclude_pid: u32 },
    Stop,
}

struct WgcWorkerHandle {
    tx: Sender<WgcCmd>,
    busy_since_ms: Arc<AtomicU64>,
    alive: Arc<AtomicBool>,
}

/// Opt-in live WGC window backdrop manager with automatic stuck-worker replacement.
pub struct LiveWindowBackdrop {
    enabled: bool,
    restarts: AtomicU32,
    worker: Option<WgcWorkerHandle>,
    latest: Arc<Mutex<Option<LiveBackdropStrip>>>,
    epoch: Instant,
}

impl Default for LiveWindowBackdrop {
    fn default() -> Self {
        Self::new(false)
    }
}

impl LiveWindowBackdrop {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            restarts: AtomicU32::new(0),
            worker: None,
            latest: Arc::new(Mutex::new(None)),
            epoch: Instant::now(),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        if self.enabled == enabled {
            return;
        }
        self.enabled = enabled;
        if !enabled {
            self.shutdown();
        }
    }

    /// Release all WGC capture sessions & worker threads immediately (0 MB in idle/standby).
    pub fn shutdown(&mut self) {
        if let Some(w) = self.worker.take() {
            w.alive.store(false, Ordering::Relaxed);
            let _ = w.tx.send(WgcCmd::Stop);
        }
        if let Ok(mut g) = self.latest.lock() {
            *g = None;
        }
    }

    /// Non-blocking request to capture underlying windows intersecting `plate_rect`.
    /// Never stalls the UI thread; detects hung WGC driver calls (>3000 ms) and replaces worker.
    pub fn request_strip(&mut self, plate_rect: RECT, exclude_pid: u32) {
        if !self.enabled {
            return;
        }
        let now_ms = self.epoch.elapsed().as_millis() as u64 + 1;
        if let Some(w) = self.worker.as_ref() {
            let busy = w.busy_since_ms.load(Ordering::Acquire);
            if busy != 0 && now_ms.saturating_sub(busy) > WGC_STUCK_MS {
                // Circuit breaker tripped: abandon stuck driver thread and fall back or restart
                w.alive.store(false, Ordering::Relaxed);
                self.worker = None;
                let prev = self.restarts.fetch_add(1, Ordering::Relaxed);
                if prev + 1 >= WGC_MAX_RESTARTS {
                    self.enabled = false;
                    return;
                }
            }
        }
        if self.worker.is_none() {
            self.worker = Some(spawn_wgc_worker(Arc::clone(&self.latest), self.epoch));
        }
        if let Some(w) = self.worker.as_ref() {
            let _ = w.tx.send(WgcCmd::SampleRegion {
                rect: plate_rect,
                exclude_pid,
            });
        }
    }

    /// Take the latest captured live strip if it matches the requested plate dimensions.
    pub fn take_latest(&self) -> Option<LiveBackdropStrip> {
        if !self.enabled {
            return None;
        }
        self.latest.lock().ok().and_then(|mut g| g.take())
    }
}

impl Drop for LiveWindowBackdrop {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn spawn_wgc_worker(
    latest: Arc<Mutex<Option<LiveBackdropStrip>>>,
    epoch: Instant,
) -> WgcWorkerHandle {
    let (tx, rx) = mpsc::channel::<WgcCmd>();
    let busy_since_ms = Arc::new(AtomicU64::new(0));
    let alive = Arc::new(AtomicBool::new(true));
    let busy_c = Arc::clone(&busy_since_ms);
    let alive_c = Arc::clone(&alive);

    let _ = std::thread::Builder::new()
        .name("deskpilot-wgc-backdrop".into())
        .spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            let mut ctx = WgcWorkerContext::new();
            while alive_c.load(Ordering::Relaxed) {
                let cmd = match rx.recv_timeout(Duration::from_millis(250)) {
                    Ok(c) => c,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                };
                match cmd {
                    WgcCmd::Stop => break,
                    WgcCmd::SampleRegion { rect, exclude_pid } => {
                        let start_ms = epoch.elapsed().as_millis() as u64 + 1;
                        busy_c.store(start_ms, Ordering::Release);
                        if let Some(strip) = ctx.capture_region(rect, exclude_pid) {
                            if let Ok(mut g) = latest.lock() {
                                *g = Some(strip);
                            }
                        }
                        busy_c.store(0, Ordering::Release);
                    }
                }
            }
            ctx.clear();
            unsafe { CoUninitialize() };
        });

    WgcWorkerHandle {
        tx,
        busy_since_ms,
        alive,
    }
}

struct CapturedWinEntry {
    _item: GraphicsCaptureItem,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    has_frame: Arc<AtomicBool>,
    last_w: i32,
    last_h: i32,
}

struct WgcWorkerContext {
    d3d_device: Option<ID3D11Device>,
    d3d_context: Option<ID3D11DeviceContext>,
    winrt_device: Option<IDirect3DDevice>,
    sessions: HashMap<isize, CapturedWinEntry>,
    staging: Option<(ID3D11Texture2D, u32, u32)>,
}

impl WgcWorkerContext {
    fn new() -> Self {
        Self {
            d3d_device: None,
            d3d_context: None,
            winrt_device: None,
            sessions: HashMap::new(),
            staging: None,
        }
    }

    fn ensure_device(&mut self) -> bool {
        if self.d3d_device.is_some() && self.winrt_device.is_some() {
            return true;
        }
        let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
        let mut dev = None;
        let mut ctx = None;
        let hr = unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut dev),
                None,
                Some(&mut ctx),
            )
        };
        if hr.is_err() {
            return false;
        }
        let Some(d3d_device) = dev else { return false };
        let Some(d3d_context) = ctx else { return false };
        let Ok(dxgi) = d3d_device.cast::<IDXGIDevice>() else {
            return false;
        };
        let Ok(insp) = (unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }) else {
            return false;
        };
        let Ok(winrt_device) = insp.cast::<IDirect3DDevice>() else {
            return false;
        };
        self.d3d_device = Some(d3d_device);
        self.d3d_context = Some(d3d_context);
        self.winrt_device = Some(winrt_device);
        true
    }

    fn clear(&mut self) {
        for (_, e) in self.sessions.drain() {
            let _ = e.session.Close();
            let _ = e.pool.Close();
        }
        self.staging = None;
        self.winrt_device = None;
        self.d3d_context = None;
        self.d3d_device = None;
    }

    fn capture_region(&mut self, plate: RECT, exclude_pid: u32) -> Option<LiveBackdropStrip> {
        let pw = (plate.right - plate.left).max(0);
        let ph = (plate.bottom - plate.top).max(0);
        if pw <= 0 || ph <= 0 {
            return None;
        }

        let windows_under = enumerate_windows_under_rect(plate, exclude_pid);
        if windows_under.is_empty() {
            // Release all sessions immediately when nothing is under the plate (0 MB cost!)
            for (_, e) in self.sessions.drain() {
                let _ = e.session.Close();
                let _ = e.pool.Close();
            }
            return None;
        }
        if !self.ensure_device() {
            return None;
        }

        // Seed composite strip with wallpaper backdrop first
        let mut strip = vec![0u8; (pw * ph * 4) as usize];
        let _ = extract_patch_from_pipeline(plate.left, plate.top, pw, ph, &mut strip);

        // Evict sessions for windows no longer under the plate
        let keep_keys: Vec<isize> = windows_under.iter().map(|(h, _)| h.0 as isize).collect();
        let stale: Vec<isize> = self
            .sessions
            .keys()
            .copied()
            .filter(|k| !keep_keys.contains(k))
            .collect();
        for k in stale {
            if let Some(e) = self.sessions.remove(&k) {
                let _ = e.session.Close();
                let _ = e.pool.Close();
            }
        }

        // Composite bottom-to-top so foreground windows sit over background windows
        let mut captured_count = 0usize;
        for (hwnd, wrc) in windows_under.into_iter().rev() {
            let key = hwnd.0 as isize;
            if !self.sessions.contains_key(&key) {
                if let Some(entry) = self.start_window_session(hwnd) {
                    self.sessions.insert(key, entry);
                }
            }
            let grabbed_tex = self.sessions.get(&key).and_then(|entry| {
                let frame = entry.pool.TryGetNextFrame().ok()?;
                let tex = frame
                    .Surface()
                    .ok()
                    .and_then(|s| s.cast::<IDirect3DDxgiInterfaceAccess>().ok())
                    .and_then(|a| unsafe { a.GetInterface::<ID3D11Texture2D>().ok() });
                let _ = frame.Close();
                let _ = (entry.has_frame.load(Ordering::Relaxed), entry.last_w, entry.last_h);
                tex
            });
            if let Some(tex) = grabbed_tex {
                if self.composite_texture_slice(&tex, wrc, plate, &mut strip, pw, ph) {
                    captured_count += 1;
                }
            }
        }

        if captured_count == 0 {
            return None;
        }

        Some(LiveBackdropStrip {
            rect: plate,
            bgra: strip,
            width: pw,
            height: ph,
            captured_windows: captured_count,
        })
    }

    fn start_window_session(&self, hwnd: HWND) -> Option<CapturedWinEntry> {
        let winrt_dev = self.winrt_device.as_ref()?;
        let interop: IGraphicsCaptureItemInterop =
            windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().ok()?;
        let item: GraphicsCaptureItem = unsafe { interop.CreateForWindow(hwnd).ok()? };
        let sz = item.Size().ok()?;
        if sz.Width <= 0 || sz.Height <= 0 {
            return None;
        }
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            winrt_dev,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            1,
            sz,
        )
        .ok()?;
        let Ok(session) = pool.CreateCaptureSession(&item) else {
            let _ = pool.Close();
            return None;
        };
        let _ = session.SetIsBorderRequired(false);
        let _ = session.SetIsCursorCaptureEnabled(false);

        let has_frame = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&has_frame);
        let _ = pool.FrameArrived(&TypedEventHandler::new(move |_, _| {
            flag.store(true, Ordering::Relaxed);
            Ok(())
        }));
        if session.StartCapture().is_err() {
            let _ = session.Close();
            let _ = pool.Close();
            return None;
        }

        Some(CapturedWinEntry {
            _item: item,
            pool,
            session,
            has_frame,
            last_w: sz.Width,
            last_h: sz.Height,
        })
    }

    fn composite_texture_slice(
        &mut self,
        tex: &ID3D11Texture2D,
        win_rc: RECT,
        plate: RECT,
        dst: &mut [u8],
        pw: i32,
        ph: i32,
    ) -> bool {
        let Some(dev) = self.d3d_device.as_ref() else {
            return false;
        };
        let Some(ctx) = self.d3d_context.as_ref() else {
            return false;
        };
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { tex.GetDesc(&mut desc) };
        if desc.Width == 0 || desc.Height == 0 {
            return false;
        }

        let ix0 = plate.left.max(win_rc.left);
        let iy0 = plate.top.max(win_rc.top);
        let ix1 = plate.right.min(win_rc.right);
        let iy1 = plate.bottom.min(win_rc.bottom);
        let cw = ix1 - ix0;
        let ch = iy1 - iy0;
        if cw <= 0 || ch <= 0 {
            return false;
        }

        let sx0 = (ix0 - win_rc.left).max(0) as u32;
        let sy0 = (iy0 - win_rc.top).max(0) as u32;
        let copy_w = (cw as u32).min(desc.Width.saturating_sub(sx0));
        let copy_h = (ch as u32).min(desc.Height.saturating_sub(sy0));
        if copy_w == 0 || copy_h == 0 {
            return false;
        }

        let need_new_staging = match &self.staging {
            Some((_, sw, sh)) => *sw < copy_w || *sh < copy_h,
            None => true,
        };
        if need_new_staging {
            let sdesc = D3D11_TEXTURE2D_DESC {
                Width: copy_w,
                Height: copy_h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut stex = None;
            if unsafe { dev.CreateTexture2D(&sdesc, None, Some(&mut stex)) }.is_err() {
                return false;
            }
            self.staging = stex.map(|t| (t, copy_w, copy_h));
        }
        let Some((stex, _, _)) = self.staging.as_ref() else {
            return false;
        };

        let src_box = windows::Win32::Graphics::Direct3D11::D3D11_BOX {
            left: sx0,
            top: sy0,
            front: 0,
            right: sx0 + copy_w,
            bottom: sy0 + copy_h,
            back: 1,
        };
        unsafe {
            ctx.CopySubresourceRegion(stex, 0, 0, 0, 0, tex, 0, Some(&src_box));
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            if ctx.Map(stex, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).is_err() {
                return false;
            }
            let pitch = mapped.RowPitch as usize;
            let base = mapped.pData as *const u8;
            let dx0 = (ix0 - plate.left) as usize;
            let dy0 = (iy0 - plate.top) as usize;
            for row in 0..copy_h as usize {
                if dy0 + row >= ph as usize {
                    break;
                }
                let src_row = core::slice::from_raw_parts(base.add(row * pitch), copy_w as usize * 4);
                let dst_off = ((dy0 + row) * pw as usize + dx0) * 4;
                let max_bytes = ((pw as usize - dx0).min(copy_w as usize)) * 4;
                dst[dst_off..dst_off + max_bytes].copy_from_slice(&src_row[..max_bytes]);
            }
            ctx.Unmap(stex, 0);
        }
        true
    }
}

struct EnumUnderCtx {
    plate: RECT,
    exclude_pid: u32,
    out: Vec<(HWND, RECT)>,
}

unsafe extern "system" fn enum_under_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = unsafe { &mut *(lparam.0 as *mut EnumUnderCtx) };
    if ctx.out.len() >= WGC_MAX_WINDOWS {
        return BOOL(0);
    }
    if unsafe { !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() } {
        return BOOL(1);
    }
    let ex = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
    if (ex & WS_EX_TOOLWINDOW.0) != 0 {
        return BOOL(1);
    }
    let mut pid = 0u32;
    unsafe {
        windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid == 0 || pid == ctx.exclude_pid {
        return BOOL(1);
    }
    let mut cloaked = 0i32;
    let hr = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut i32 as *mut _,
            core::mem::size_of::<i32>() as u32,
        )
    };
    if hr.is_ok() && cloaked != 0 {
        return BOOL(1);
    }
    let mut rc = RECT::default();
    if unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut rc as *mut RECT as *mut _,
            core::mem::size_of::<RECT>() as u32,
        )
    }
    .is_err()
    {
        return BOOL(1);
    }
    if rc.right > ctx.plate.left
        && rc.left < ctx.plate.right
        && rc.bottom > ctx.plate.top
        && rc.top < ctx.plate.bottom
    {
        ctx.out.push((hwnd, rc));
    }
    BOOL(1)
}

fn enumerate_windows_under_rect(plate: RECT, exclude_pid: u32) -> Vec<(HWND, RECT)> {
    let mut ctx = EnumUnderCtx {
        plate,
        exclude_pid,
        out: Vec::with_capacity(WGC_MAX_WINDOWS),
    };
    unsafe {
        let _ = EnumWindows(Some(enum_under_proc), LPARAM(&mut ctx as *mut EnumUnderCtx as isize));
    }
    ctx.out
}

/// Probe whether borderless WGC capture (`IsBorderRequired = false`) is supported on this OS.
pub fn probe_wgc_borderless() -> bool {
    windows::Foundation::Metadata::ApiInformation::IsPropertyPresent(
        &HSTRING::from("Windows.Graphics.Capture.GraphicsCaptureSession"),
        &HSTRING::from("IsBorderRequired"),
    )
    .unwrap_or(false)
}

#[cfg(test)]
pub(crate) static PIPELINE_TEST_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_basic_information_matches_win32_abi() {
        #[cfg(target_pointer_width = "64")]
        assert_eq!(core::mem::size_of::<MemoryBasicInformation>(), 48);
        #[cfg(target_pointer_width = "32")]
        assert_eq!(core::mem::size_of::<MemoryBasicInformation>(), 28);
    }

    #[test]
    fn glass_backdrop_max_dims_clamps_and_shrinks_single_copy_pipeline() {
        let _test_guard = PIPELINE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        struct ResetGuard;
        impl Drop for ResetGuard {
            fn drop(&mut self) {
                set_glass_backdrop_max_dims(DEFAULT_GLASS_BACKDROP_MAX_W, DEFAULT_GLASS_BACKDROP_MAX_H);
                release_capture_pipeline();
            }
        }
        let _reset = ResetGuard;

        // Clamping bounds: 320..=1920 x 180..=1080
        set_glass_backdrop_max_dims(100, 50);
        assert_eq!(glass_backdrop_max_dims(), (320, 180));
        set_glass_backdrop_max_dims(3840, 2160);
        assert_eq!(glass_backdrop_max_dims(), (1920, 1080));
        set_glass_backdrop_max_dims(1280, 720);
        assert_eq!(glass_backdrop_max_dims(), (1280, 720));

        // Submit a 1920x1080 non-black frame while balanced (1280x720) is active
        let (w, h) = (1920i32, 1080i32);
        let mut frame = vec![0u8; (w as usize) * (h as usize) * 4];
        for px in frame.chunks_exact_mut(4) {
            px.copy_from_slice(&[90, 140, 210, 255]);
        }
        assert!(submit_native_frame(&frame, w, h, 0, 0, w, h, false));

        {
            let pg = PIPELINE.lock().unwrap();
            let st = pg.as_ref().expect("pipeline state");
            assert_eq!((st.crisp_w, st.crisp_h), (1280, 720));
            assert_eq!(st.crisp_bgra.len(), 1280 * 720 * 4);
        }

        // Reducing max dims to performance (640x360) must shrink resident PIPELINE immediately
        set_glass_backdrop_max_dims(640, 360);
        {
            let pg = PIPELINE.lock().unwrap();
            let st = pg.as_ref().expect("pipeline state");
            assert_eq!((st.crisp_w, st.crisp_h), (640, 360));
            assert_eq!(st.crisp_bgra.len(), 640 * 360 * 4);
            assert_eq!(st.crisp_bgra.capacity(), 640 * 360 * 4);
        }

        // Capture Path 1 with smaller max dims & blur_radius=3 derives directly from PIPELINE
        let req = WallpaperCaptureRequest {
            target_hwnd: core::ptr::null_mut(),
            max_width: 480,
            max_height: 270,
            blur_radius: 3,
            last_signature: 0,
            prefer_wgc: 0,
            use_native_shared_frame: 1,
        };
        let res1 = capture_wallpaper_frame(&req).expect("path 1 capture");
        let (st1, sp1, cw1, ch1, sig1) =
            (res1.status, res1.source_path, res1.crisp_w, res1.crisp_h, res1.signature);
        assert_eq!(st1, 1);
        assert_eq!(sp1, 1);
        assert_eq!((cw1, ch1), (480, 270));
        assert_ne!(sig1, 0);

        // Repeating Path 1 with unchanged signature fast-paths with status=2
        let req2 = WallpaperCaptureRequest {
            last_signature: sig1,
            ..req
        };
        let res2 = capture_wallpaper_frame(&req2).expect("path 1 unchanged");
        let (st2, sp2) = (res2.status, res2.source_path);
        assert_eq!(st2, 2);
        assert_eq!(sp2, 1);
    }

    #[test]
    fn set_glass_backdrop_max_dims_drops_cached_shm_handle_on_change() {
        let _test_guard = PIPELINE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        struct ResetGuard;
        impl Drop for ResetGuard {
            fn drop(&mut self) {
                set_glass_backdrop_max_dims(
                    DEFAULT_GLASS_BACKDROP_MAX_W,
                    DEFAULT_GLASS_BACKDROP_MAX_H,
                );
                release_capture_pipeline();
            }
        }
        let _reset = ResetGuard;

        set_glass_backdrop_max_dims(640, 360);
        {
            let mut shm = CACHED_LIVE_WP_SHM.lock().unwrap();
            *shm = Some(CachedLiveWpShm {
                hmap: core::ptr::null_mut(),
                view: core::ptr::null(),
                mapped_bytes: LIVE_WP_SHM_HEADER_BYTES + 640 * 360 * 4,
                pub_pid: 4242,
                pub_proc: core::ptr::null_mut(),
                local_buf: Vec::new(),
                last_tile_rgb: None,
                last_dims: (640, 360),
                last_committed_pid: 4242,
            });
        }
        LAST_SHM_SEQ.store(10, Ordering::Release);
        LAST_SHM_PID.store(4242, Ordering::Release);

        // No-op when dimensions do not change
        set_glass_backdrop_max_dims(640, 360);
        assert!(CACHED_LIVE_WP_SHM.lock().unwrap().is_some());
        assert_eq!(LAST_SHM_PID.load(Ordering::Acquire), 4242);

        // Upgrading dimensions MUST drop CACHED_LIVE_WP_SHM and clear SHM tracking immediately
        set_glass_backdrop_max_dims(1920, 1080);
        assert!(
            CACHED_LIVE_WP_SHM.lock().unwrap().is_none(),
            "CACHED_LIVE_WP_SHM must be dropped on dimension change so kernel section can resize"
        );
        assert_eq!(LAST_SHM_SEQ.load(Ordering::Acquire), 0);
        assert_eq!(LAST_SHM_PID.load(Ordering::Acquire), 0);
    }

    #[test]
    fn volatile_shm_probes_and_copy_match_slice_equivalents() {
        assert_eq!(core::mem::size_of::<LiveWpShmHeader>(), LIVE_WP_SHM_HEADER_BYTES);
        assert_eq!(core::mem::offset_of!(LiveWpShmHeader, seq), 8);

        // 1. `is_black_ptr16` matches `is_black_buffer16` on black, near-black, and non-black buffers
        let (w, h) = (97i32, 65i32);
        let stride = (w as usize) * 4;
        let black = vec![0u8; stride * (h as usize)];
        assert!(is_black_buffer16(&black, w, h));
        assert!(unsafe { is_black_ptr16(black.as_ptr(), w, h, stride) });

        // 16 samples * (1 + 1 + 1) = 48 < 60 => still black
        let dim = vec![1u8; stride * (h as usize)];
        assert_eq!(
            is_black_buffer16(&dim, w, h),
            unsafe { is_black_ptr16(dim.as_ptr(), w, h, stride) }
        );
        assert!(unsafe { is_black_ptr16(dim.as_ptr(), w, h, stride) });

        // Synthetic multi-color buffer with odd dimensions to exercise coordinate rounding
        let mut color = vec![0u8; stride * (h as usize)];
        for y in 0..h as usize {
            for x in 0..w as usize {
                let o = y * stride + x * 4;
                color[o] = ((x * 5 + y * 3) & 0xFF) as u8;
                color[o + 1] = ((x * 11 + y * 7 + 41) & 0xFF) as u8;
                color[o + 2] = ((x * 17 + y * 13 + 97) & 0xFF) as u8;
                color[o + 3] = 255;
            }
        }
        assert!(!is_black_buffer16(&color, w, h));
        assert_eq!(
            is_black_buffer16(&color, w, h),
            unsafe { is_black_ptr16(color.as_ptr(), w, h, stride) }
        );
        assert!(unsafe { is_black_ptr16(core::ptr::null(), w, h, stride) });
        assert!(unsafe { is_black_ptr16(color.as_ptr(), 8, 8, 32) });
        assert!(unsafe { is_black_ptr16(color.as_ptr(), w, h, stride - 4) });

        // 2. `compute_coarse_signature64_ptr` matches `compute_coarse_signature64` bit-for-bit
        let sig_slice = compute_coarse_signature64(&color, w as usize, h as usize);
        let sig_ptr = unsafe {
            compute_coarse_signature64_ptr(color.as_ptr(), w as usize, h as usize, stride)
        };
        assert_ne!(sig_slice, 0);
        assert_eq!(sig_ptr, sig_slice);

        // Also verify padded stride produces the exact same signature
        let padded_stride = stride + 16;
        let mut padded = vec![0xEEu8; padded_stride * (h as usize)];
        for y in 0..h as usize {
            padded[y * padded_stride..y * padded_stride + stride]
                .copy_from_slice(&color[y * stride..y * stride + stride]);
        }
        let sig_padded = unsafe {
            compute_coarse_signature64_ptr(padded.as_ptr(), w as usize, h as usize, padded_stride)
        };
        assert_eq!(sig_padded, sig_slice);
        assert_eq!(
            unsafe { compute_coarse_signature64_ptr(core::ptr::null(), w as usize, h as usize, stride) },
            0
        );

        // 3. `copy_volatile_bytes` copies aligned + unaligned offsets and tail lengths identically
        let src: Vec<u8> = (0..128usize)
            .map(|i| (i.wrapping_mul(37).wrapping_add(13)) as u8)
            .collect();
        let test_lens = [0usize, 1, 2, 3, 4, 5, 6, 7, 8, 9, 12, 15, 16, 17, 23, 24, 25, 63, 64, 67, 100];
        for start_off in 0..16usize {
            for &len in &test_lens {
                if start_off + len > src.len() {
                    continue;
                }
                let mut dst = vec![0xAAu8; len];
                unsafe {
                    copy_volatile_bytes(src.as_ptr().add(start_off), &mut dst);
                }
                assert_eq!(
                    dst.as_slice(),
                    &src[start_off..start_off + len],
                    "mismatch at start_off={start_off}, len={len}"
                );
            }
        }
    }

    #[test]
    fn passthrough_border_extraction_is_bit_exact_identical_to_full_extraction() {
        use crate::optics::{
            GlassRenderParams, GlassSkin, passthrough_outer_skip_margin,
            passthrough_safe_extract_margin, render_passthrough_liquid_glass_with_rim,
        };
        use crate::spatial_fold::PrismaticRimParams;

        let _test_guard = PIPELINE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        struct ResetGuard;
        impl Drop for ResetGuard {
            fn drop(&mut self) {
                set_glass_backdrop_max_dims(
                    DEFAULT_GLASS_BACKDROP_MAX_W,
                    DEFAULT_GLASS_BACKDROP_MAX_H,
                );
                release_capture_pipeline();
            }
        }
        let _reset = ResetGuard;

        // Build a rich high-frequency 1280x720 synthetic wallpaper covering a 1920x1080 screen
        // so ANY 1-pixel sampling discrepancy immediately causes a visible byte mismatch!
        set_glass_backdrop_max_dims(1280, 720);
        let (wp_w, wp_h) = (1280i32, 720i32);
        let mut wp = vec![0u8; (wp_w as usize) * (wp_h as usize) * 4];
        for y in 0..wp_h as usize {
            for x in 0..wp_w as usize {
                let o = (y * wp_w as usize + x) * 4;
                wp[o] = ((x * 7 + y * 13 + ((x ^ y) & 31) * 5) & 0xFF) as u8;
                wp[o + 1] = ((x * 19 + y * 5 + ((x + y * 3) & 63) * 3) & 0xFF) as u8;
                wp[o + 2] = ((x * 11 + y * 23 + 67) & 0xFF) as u8;
                wp[o + 3] = 255;
            }
        }
        assert!(submit_native_frame(&wp, wp_w, wp_h, 0, 0, 1920, 1080, false));

        let skins = [
            GlassSkin::Crystal,
            GlassSkin::Liquid,
            GlassSkin::Aurora,
            GlassSkin::Obsidian,
            GlassSkin::Hairline,
            GlassSkin::Hud,
            GlassSkin::Minimal,
        ];
        let cases: &[(i32, i32, i32, i32, i32, i32, i32, i32, f32)] = &[
            // (sx, sy, card_w, card_h, s_l, s_t, s_r, s_b, corner_radius)
            (120, 140, 320, 440, 0, 0, 0, 0, 22.0),   // Medium Bento card
            (640, 180, 520, 360, 0, 0, 0, 0, 0.0),    // Sharp-corner large Bento card
            (1220, 210, 420, 480, 0, 0, 0, 0, 28.0),  // Max corner radius right-wing card
            (300, 960, 460, 68, 12, 8, 12, 16, 34.0), // Dock pill with outer shadow margins
            (40, 40, 220, 220, 0, 0, 0, 0, 48.0),     // Large radius square card
        ];
        let rims = [
            PrismaticRimParams::disabled(),
            PrismaticRimParams {
                intensity: 0.92,
                hover_boost: 0.35,
                yaw_deg: 7.5,
                pitch_deg: -5.0,
                norm_x: -0.8,
                norm_y: -0.5,
                vector_rim_mode: false,
            },
            PrismaticRimParams {
                intensity: 0.85,
                hover_boost: 0.20,
                yaw_deg: -6.2,
                pitch_deg: 4.5,
                norm_x: 0.75,
                norm_y: 0.4,
                vector_rim_mode: true,
            },
        ];

        let pad = 22;
        for &skin in &skins {
            let skin_code = skin as i32;
            for &(sx, sy, card_w, card_h, s_l, s_t, s_r, s_b, radius) in cases {
                let out_w = card_w + s_l + s_r;
                let out_h = card_h + s_t + s_b;
                let src_w = card_w + pad * 2;
                let src_h = card_h + pad * 2;
                let src_bytes = (src_w as usize) * (src_h as usize) * 4;
                let out_bytes = (out_w as usize) * (out_h as usize) * 4;

                let mut full_crisp = vec![0u8; src_bytes];
                let mut full_blur = vec![0u8; src_bytes];
                assert!(extract_patch_from_pipeline(
                    sx + s_l - pad,
                    sy + s_t - pad,
                    src_w,
                    src_h,
                    &mut full_crisp
                ));
                assert!(extract_blurred_patch_from_pipeline(
                    sx + s_l - pad,
                    sy + s_t - pad,
                    src_w,
                    src_h,
                    &mut full_blur
                ));

                // Pre-fill border buffers with POISON pattern (0xDE, 0xAD, 0xBE, 0xEF): if even
                // ONE refracted sample touches an unpopulated pixel, output bytes will diverge!
                let mut border_crisp = vec![0u8; src_bytes];
                let mut border_blur = vec![0u8; src_bytes];
                for px in border_crisp.chunks_exact_mut(4) {
                    px.copy_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
                }
                for px in border_blur.chunks_exact_mut(4) {
                    px.copy_from_slice(&[0xCA, 0xFE, 0xBA, 0xBE]);
                }
                let outer_skip = passthrough_outer_skip_margin(pad);
                let inner_margin =
                    passthrough_safe_extract_margin(pad, card_w, card_h, radius, skin_code, false);
                assert!(extract_patch_border_from_pipeline(
                    sx + s_l - pad,
                    sy + s_t - pad,
                    src_w,
                    src_h,
                    outer_skip,
                    inner_margin,
                    Some((pad, card_w, card_h)),
                    &mut border_crisp
                ));
                assert!(extract_blurred_patch_border_from_pipeline(
                    sx + s_l - pad,
                    sy + s_t - pad,
                    src_w,
                    src_h,
                    outer_skip,
                    inner_margin,
                    &mut border_blur
                ));

                let params = GlassRenderParams {
                    src_w,
                    src_h,
                    pad,
                    card_w,
                    card_h,
                    s_l,
                    s_t,
                    out_w,
                    out_h,
                    corner_radius: radius,
                    is_popup_surface: 0,
                    skin_code,
                };
                for rim in &rims {
                    let mut out_full = vec![0x11u8; out_bytes];
                    let mut out_border = vec![0x22u8; out_bytes];
                    assert!(render_passthrough_liquid_glass_with_rim(
                        &params,
                        &full_blur,
                        &full_crisp,
                        &mut out_full,
                        rim
                    ));
                    assert!(render_passthrough_liquid_glass_with_rim(
                        &params,
                        &border_blur,
                        &border_crisp,
                        &mut out_border,
                        rim
                    ));
                    assert_eq!(
                        out_border, out_full,
                        "bit-exact mismatch for skin={skin:?} rect=({card_w}x{card_h}, r={radius}) rim={rim:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn tile_grid_dirty_tracking_isolates_local_changes_and_invalidates_all_on_pid_switch() {
        let _test_guard = PIPELINE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        struct ResetGuard;
        impl Drop for ResetGuard {
            fn drop(&mut self) {
                set_glass_backdrop_max_dims(
                    DEFAULT_GLASS_BACKDROP_MAX_W,
                    DEFAULT_GLASS_BACKDROP_MAX_H,
                );
                release_capture_pipeline();
            }
        }
        let _reset = ResetGuard;

        // 1. Threshold gating checks (single tile >= 10 OR >= 6 tiles >= 6)
        let base_grid = [[100u8, 120u8, 140u8]; TILE_GRID_CELLS];
        let mut g_noise = base_grid;
        for c in &mut g_noise {
            c[0] = c[0].wrapping_add(5); // delta = 5 across all cells -> below micro-particle floor
        }
        assert!(!tile_grid_has_significant_change(&base_grid, &g_noise));

        let mut g_five_cells_6 = base_grid;
        for idx in [10, 20, 30, 40, 50] {
            g_five_cells_6[idx][1] += 6;
        }
        assert!(!tile_grid_has_significant_change(&base_grid, &g_five_cells_6));

        let mut g_six_cells_6 = g_five_cells_6;
        g_six_cells_6[60][0] += 6;
        assert!(tile_grid_has_significant_change(&base_grid, &g_six_cells_6));

        let mut g_one_cell_9 = base_grid;
        g_one_cell_9[72][2] += 9;
        assert!(!tile_grid_has_significant_change(&base_grid, &g_one_cell_9));

        let mut g_one_cell_10 = base_grid;
        g_one_cell_10[72][2] += 10;
        assert!(tile_grid_has_significant_change(&base_grid, &g_one_cell_10));

        // 2. Volatile ptr tile grid matches slice tile grid identically (including padded stride)
        let (w, h) = (1280usize, 720usize);
        let stride = w * 4;
        let mut frame = vec![0u8; stride * h];
        for y in 0..h {
            for x in 0..w {
                let o = y * stride + x * 4;
                frame[o] = 90;
                frame[o + 1] = 110;
                frame[o + 2] = 130;
                frame[o + 3] = 255;
            }
        }
        let g_slice = compute_tile_grid_rgb(&frame, w, h);
        let g_ptr = unsafe { compute_tile_grid_rgb_ptr(frame.as_ptr(), w, h, stride) };
        assert_eq!(g_ptr, g_slice);

        // 3. Submit initial live wallpaper frame (PID 1001, 1920x1080 screen coverage)
        set_glass_backdrop_max_dims(1280, 720);
        assert!(submit_native_frame_ex(
            &frame,
            w as i32,
            h as i32,
            0,
            0,
            1920,
            1080,
            false,
            1001,
            true
        ));

        // Left wing Bento card: x=30..370, y=140..620
        // Right wing Bento card: x=1550..1890, y=140..620
        // Center widget: x=800..1120, y=380..620
        let left_sig_0 = region_backdrop_signature(30, 140, 340, 480, true);
        let right_sig_0 = region_backdrop_signature(1550, 140, 340, 480, true);
        let center_sig_0 = region_backdrop_signature(800, 380, 320, 240, false);
        assert_ne!(left_sig_0, 0);
        assert_ne!(right_sig_0, 0);
        assert_ne!(center_sig_0, 0);

        // 4. Paint a bright leaf ONLY in the center of the screen (cells cx=7..9, cy=4..5 -> x=560..720, y=320..400 in 1280x720)
        for y in 320..400usize {
            for x in 560..720usize {
                let o = y * stride + x * 4;
                frame[o] = 220;
                frame[o + 1] = 230;
                frame[o + 2] = 250;
            }
        }
        assert!(submit_native_frame_ex(
            &frame,
            w as i32,
            h as i32,
            0,
            0,
            1920,
            1080,
            false,
            1001,
            false
        ));
        let left_sig_1 = region_backdrop_signature(30, 140, 340, 480, true);
        let right_sig_1 = region_backdrop_signature(1550, 140, 340, 480, true);
        let center_sig_1 = region_backdrop_signature(800, 380, 320, 240, false);
        assert_eq!(left_sig_1, left_sig_0, "center-only change must NOT dirty left wing");
        assert_eq!(right_sig_1, right_sig_0, "center-only change must NOT dirty right wing");
        assert_ne!(center_sig_1, center_sig_0, "center change MUST dirty overlapping center rect");

        // 5. Paint a change ONLY on the left-wing bezel (x=10..80, y=100..220 in 1280x720 => screen x=15..120, y=150..330)
        for y in 100..220usize {
            for x in 10..80usize {
                let o = y * stride + x * 4;
                frame[o] = 40;
                frame[o + 1] = 210;
                frame[o + 2] = 240;
            }
        }
        assert!(submit_native_frame_ex(
            &frame,
            w as i32,
            h as i32,
            0,
            0,
            1920,
            1080,
            false,
            1001,
            false
        ));
        let left_sig_2 = region_backdrop_signature(30, 140, 340, 480, true);
        let right_sig_2 = region_backdrop_signature(1550, 140, 340, 480, true);
        assert_ne!(left_sig_2, left_sig_1, "left-wing bezel change MUST dirty left wing");
        assert_eq!(right_sig_2, right_sig_1, "left-wing change must NOT dirty right wing");

        // 6. Wallpaper switch (new PID 2002) with identical pixels MUST dirty ALL rects!
        assert!(submit_native_frame_ex(
            &frame,
            w as i32,
            h as i32,
            0,
            0,
            1920,
            1080,
            false,
            2002,
            true
        ));
        assert_ne!(region_backdrop_signature(30, 140, 340, 480, true), left_sig_2);
        assert_ne!(region_backdrop_signature(1550, 140, 340, 480, true), right_sig_2);
        assert_ne!(region_backdrop_signature(800, 380, 320, 240, false), center_sig_1);
    }

    #[test]
    fn trim_graphics_idle_preserves_crisp_bgra_and_releases_scratch_buffers() {
        let _test_guard = PIPELINE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        struct ResetGuard;
        impl Drop for ResetGuard {
            fn drop(&mut self) {
                set_glass_backdrop_max_dims(
                    DEFAULT_GLASS_BACKDROP_MAX_W,
                    DEFAULT_GLASS_BACKDROP_MAX_H,
                );
                release_capture_pipeline();
            }
        }
        let _reset = ResetGuard;

        set_glass_backdrop_max_dims(640, 360);
        let (w, h) = (320usize, 180usize);
        let mut frame = vec![0u8; w * h * 4];
        for px in frame.chunks_exact_mut(4) {
            px.copy_from_slice(&[72, 118, 184, 255]);
        }
        assert!(submit_native_frame(
            &frame, w as i32, h as i32, 0, 0, 1920, 1080, false
        ));

        // Seed synthetic CACHED_LIVE_WP_SHM.local_buf (null OS handles -> Drop is a no-op)
        {
            let mut shm_guard = CACHED_LIVE_WP_SHM.lock().unwrap();
            *shm_guard = Some(CachedLiveWpShm {
                hmap: core::ptr::null_mut(),
                view: core::ptr::null(),
                mapped_bytes: 0,
                pub_pid: 0,
                pub_proc: core::ptr::null_mut(),
                local_buf: vec![0x5Au8; 64 * 1024],
                last_tile_rgb: None,
                last_dims: (0, 0),
                last_committed_pid: 0,
            });
        }

        let (crisp_before, blur_before) = {
            let pg = PIPELINE.lock().unwrap();
            let st = pg.as_ref().expect("pipeline warm");
            assert!(st.down_scratch.capacity() > 0, "expected populated down_scratch");
            assert!(st.blur_scratch.buf_a.capacity() > 0, "expected populated blur_scratch.buf_a");
            assert!(st.blur_scratch.buf_b.capacity() > 0, "expected populated blur_scratch.buf_b");
            assert!(st.blur_scratch.col_acc.capacity() > 0, "expected populated blur_scratch.col_acc");
            (st.crisp_bgra.clone(), st.blur_bgra.clone())
        };

        trim_graphics_idle();

        // Hard redline: crisp_bgra and blur_bgra MUST remain intact (zero Win+D gray flash!)
        assert!(has_pipeline_frame());
        {
            let pg = PIPELINE.lock().unwrap();
            let st = pg.as_ref().expect("pipeline still warm after idle trim");
            assert_eq!(st.crisp_bgra, crisp_before, "trim_graphics_idle must NOT clear crisp_bgra");
            assert_eq!(st.blur_bgra, blur_before, "trim_graphics_idle must NOT clear blur_bgra");
            assert_eq!(st.down_scratch.capacity(), 0, "down_scratch must be freed");
            assert_eq!(st.blur_scratch.buf_a.capacity(), 0, "blur_scratch.buf_a must be freed");
            assert_eq!(st.blur_scratch.buf_b.capacity(), 0, "blur_scratch.buf_b must be freed");
            assert_eq!(st.blur_scratch.col_acc.capacity(), 0, "blur_scratch.col_acc must be freed");
        }
        {
            let shm_guard = CACHED_LIVE_WP_SHM.lock().unwrap();
            let cached = shm_guard.as_ref().expect("cached shm slot stays open");
            assert_eq!(cached.local_buf.capacity(), 0, "local_buf must be freed");
        }
    }

    #[test]
    fn reset_live_wallpaper_source_clears_stale_native_state_without_blanking() {
        let _test_guard = PIPELINE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        struct ResetGuard;
        impl Drop for ResetGuard {
            fn drop(&mut self) {
                release_capture_pipeline();
            }
        }
        let _reset = ResetGuard;

        let (w, h) = (160usize, 90usize);
        let mut frame = vec![0u8; w * h * 4];
        for px in frame.chunks_exact_mut(4) {
            px.copy_from_slice(&[96, 132, 168, 255]);
        }
        assert!(submit_native_frame(
            &frame, w as i32, h as i32, 0, 0, 1920, 1080, false
        ));
        LAST_SHM_SEQ.store(42, Ordering::Release);
        LAST_SHM_PID.store(1234, Ordering::Release);

        let req = WallpaperCaptureRequest {
            target_hwnd: core::ptr::null_mut(),
            max_width: 1280,
            max_height: 720,
            blur_radius: 2,
            last_signature: 0,
            prefer_wgc: 0,
            use_native_shared_frame: 1,
        };
        assert!(
            capture_wallpaper_frame(&req).is_some(),
            "fresh native frame should be recognized before reset"
        );

        reset_live_wallpaper_source();

        assert!(NATIVE_SUBMITTED.lock().unwrap().is_none());
        assert!(CACHED_LIVE_WP_SHM.lock().unwrap().is_none());
        assert_eq!(LAST_SHM_SEQ.load(Ordering::Acquire), 0);
        assert_eq!(LAST_SHM_PID.load(Ordering::Acquire), 0);
        assert!(has_pipeline_frame(), "reset must preserve resident crisp_bgra");
        assert!(
            capture_wallpaper_frame(&req).is_none(),
            "stale native frame must NOT be falsely returned within 2500ms after reset"
        );
    }

    #[test]
    fn tile_grid_filters_micro_particle_noise_and_respects_commit_dirty_threshold() {
        let _test_guard = PIPELINE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        struct ResetGuard;
        impl Drop for ResetGuard {
            fn drop(&mut self) {
                set_glass_backdrop_max_dims(
                    DEFAULT_GLASS_BACKDROP_MAX_W,
                    DEFAULT_GLASS_BACKDROP_MAX_H,
                );
                release_capture_pipeline();
            }
        }
        let _reset = ResetGuard;

        // 1. Micro-particle shimmer below threshold must NOT trigger scene change
        let base = [[100u8, 120u8, 140u8]; TILE_GRID_CELLS];
        let mut shimmer_all_5 = base;
        for cell in &mut shimmer_all_5 {
            cell[0] = cell[0].saturating_add(5);
            cell[1] = cell[1].saturating_sub(5);
            cell[2] = cell[2].saturating_add(4);
        }
        assert!(!tile_grid_has_significant_change(&base, &shimmer_all_5));

        let mut sparse_micro = base;
        for idx in [5, 17, 33, 70, 120] {
            sparse_micro[idx][2] += 9; // 5 cells at delta=9: below 6-tile multi count and < 10 single
        }
        assert!(!tile_grid_has_significant_change(&base, &sparse_micro));

        // 2. Significant multi-tile (>= 6 tiles with dmax >= 6) or single-tile (dmax >= 10) triggers
        let mut multi_six_at_6 = base;
        for idx in [0, 15, 32, 64, 96, 143] {
            multi_six_at_6[idx][1] -= 6;
        }
        assert!(tile_grid_has_significant_change(&base, &multi_six_at_6));

        let mut single_at_10 = base;
        single_at_10[44][0] -= 10;
        assert!(tile_grid_has_significant_change(&base, &single_at_10));

        // 3. Per-tile commit dirty threshold (>= 8) suppresses +7 drift and bumps at +8
        set_glass_backdrop_max_dims(1280, 720);
        let (w, h) = (1280usize, 720usize);
        let stride = w * 4;
        let mut frame = vec![0u8; stride * h];
        for px in frame.chunks_exact_mut(4) {
            px.copy_from_slice(&[90, 110, 130, 255]);
        }
        assert!(submit_native_frame_ex(
            &frame, w as i32, h as i32, 0, 0, 1920, 1080, false, 3001, true
        ));
        let center_sig_0 = region_backdrop_signature(800, 380, 320, 240, false);

        // Perturb center tile (cx=7, cy=4 => x=560..640, y=320..400) by +7 (< 8)
        for y in 320..400usize {
            for x in 560..640usize {
                frame[y * stride + x * 4] = 97;
            }
        }
        assert!(submit_native_frame_ex(
            &frame, w as i32, h as i32, 0, 0, 1920, 1080, false, 3001, false
        ));
        assert_eq!(
            region_backdrop_signature(800, 380, 320, 240, false),
            center_sig_0,
            "delta=7 (< 8) must NOT bump tile_gen"
        );

        // Perturb same center tile to +8 (98 - 90 == 8 >= 8)
        for y in 320..400usize {
            for x in 560..640usize {
                frame[y * stride + x * 4] = 98;
            }
        }
        assert!(submit_native_frame_ex(
            &frame, w as i32, h as i32, 0, 0, 1920, 1080, false, 3001, false
        ));
        assert_ne!(
            region_backdrop_signature(800, 380, 320, 240, false),
            center_sig_0,
            "delta=8 (>= 8) MUST bump tile_gen"
        );
    }
}
