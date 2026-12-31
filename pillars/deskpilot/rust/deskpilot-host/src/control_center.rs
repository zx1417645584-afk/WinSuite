//! Pure-Rust Optical Liquid Glass Control Center Popup anchored above the Dock:
//! - True `deskpilot-glass` Snell optical refraction + 4-stage Rolled Bevel + 3D Fresnel fallback
//! - Live Windows Wi-Fi SSID / Ethernet status (`wlanapi.dll` / `iphlpapi.dll`) + native network flyout
//! - Live Bluetooth radio status (`BluetoothAPIs.dll`) + `ms-settings:bluetooth`
//! - Night Light (`ms-settings:nightlight`) & System Settings (`ms-settings:`) tiles
//! - Hardware DDC/CI Monitor Brightness pill slider (`dxva2.dll`, single-flight coalesced I2C writes)
//! - CoreAudio Master Volume pill slider + Mute toggle (`IMMDeviceEnumerator` + `IAudioEndpointVolume`)
//! - 4 DeskPilot Quick Actions (隐图标 / 轮盘 / 截屏译 / 主面板)
//! - Live SMTC Now-Playing media card (`Prev / PlayPause / Next` via `NativeCoreSmtc`)

use std::cell::RefCell;
use std::ffi::{CStr, c_void};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use deskpilot_glass::{
    OverlayBitmapLayer, OverlayEllipse, OverlayLine, OverlayPrimitive, OverlayRichText,
    OverlayRoundedRect, OverlayTextAlign,
};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{IMMDeviceEnumerator, MMDeviceEnumerator, eMultimedia, eRender};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows_sys::Win32::Foundation::{FreeLibrary, HANDLE, HMODULE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    HMONITOR, MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint, ValidateRect,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, VK_ESCAPE};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, FindWindowExW, GetClientRect, GetWindowRect,
    HWND_TOPMOST, IsWindowVisible, KillTimer, PostMessageW, RegisterClassExW, SW_SHOW,
    SWP_NOACTIVATE, SWP_SHOWWINDOW, SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow,
    WM_ACTIVATE, WM_APP, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_PAINT, WM_RBUTTONUP, WM_TIMER, WNDCLASSEXW, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

use crate::config::{DesktopGridMetrics, resolve_current_wallpaper_path};
use crate::desktop::{is_desktop_icons_visible, to_wide_z};
use crate::glass::{
    DESKTOP_TEXT_PRIMARY, DESKTOP_TEXT_SECONDARY, GlassSkin, LivePopupBackdrop, NativeGlassLib,
    PopupEntranceAnim, begin_smooth_interaction, capture_popup_backdrop, end_smooth_interaction,
    push_desktop_glass_text, render_popup_glass_plate_with_live,
    resolve_concentric_inner_radius_px, resolve_unified_outer_radius_px,
};
use crate::ipc;
use crate::launcher;
use crate::providers::query_windows_night_light_enabled;
use crate::smtc::{
    NativeCoreSmtc, SMTC_CMD_NEXT, SMTC_CMD_PLAY_PAUSE, SMTC_CMD_PREV, SmtcSnapshot,
};
use crate::widgets::base::{MediaGlyphKind, push_media_transport_glyph};

const WA_INACTIVE: usize = 0;
const WM_CC_PROBE_DONE: u32 = WM_APP + 0x411;
const TIMER_CC_MEDIA_REFRESH: usize = 0x7401;
const TIMER_CC_ENTRANCE: usize = 0x7402;
const TIMER_CC_MEDIA_FEEDBACK: usize = 0x7403;
const LIVE_BACKDROP_PAD: i32 = 22;

const BASE_CARD_W: f32 = 344.0;
const PROBE_CACHE_TTL_SECS: u64 = 12;

/// Applies an anti-aliased rounded-corner SDF alpha mask to premultiplied 32bpp PBGRA pixels.
/// Scales `(b, g, r, a)` by pixel coverage while strictly maintaining `b, g, r <= a`.
/// Designed to run ONCE per `track_key` on <= 96x96 SMTC album art (0 per-frame cost).
pub(crate) fn apply_rounded_corner_mask_pbgra(
    src: &[u8],
    w: u32,
    h: u32,
    radius_px: f32,
) -> Vec<u8> {
    let expected = (w as usize).saturating_mul(h as usize).saturating_mul(4);
    if w == 0 || h == 0 || src.len() < expected {
        return Vec::new();
    }
    let mut out = src[..expected].to_vec();
    let fw = w as f32;
    let fh = h as f32;
    let r = radius_px.clamp(0.0, fw.min(fh) * 0.5);
    if r <= 0.0 {
        for px in out.chunks_exact_mut(4) {
            let a = px[3];
            if px[0] > a {
                px[0] = a;
            }
            if px[1] > a {
                px[1] = a;
            }
            if px[2] > a {
                px[2] = a;
            }
        }
        return out;
    }
    let hx = fw * 0.5 - r;
    let hy = fh * 0.5 - r;
    let cx = fw * 0.5;
    let cy = fh * 0.5;
    let stride = (w as usize) * 4;

    for y in 0..h as usize {
        let dy = ((y as f32 + 0.5) - cy).abs() - hy;
        let row = &mut out[y * stride..(y + 1) * stride];
        for x in 0..w as usize {
            let px = &mut row[x * 4..x * 4 + 4];
            let dx = ((x as f32 + 0.5) - cx).abs() - hx;
            if dx > 0.0 && dy > 0.0 {
                let dist = dx.hypot(dy) - r;
                if dist >= 0.5 {
                    px.copy_from_slice(&[0, 0, 0, 0]);
                    continue;
                }
                if dist > -0.5 {
                    let cov = (0.5 - dist).clamp(0.0, 1.0);
                    let a = ((px[3] as f32) * cov + 0.5).clamp(0.0, 255.0) as u8;
                    px[0] = ((px[0] as f32) * cov + 0.5).clamp(0.0, a as f32) as u8;
                    px[1] = ((px[1] as f32) * cov + 0.5).clamp(0.0, a as f32) as u8;
                    px[2] = ((px[2] as f32) * cov + 0.5).clamp(0.0, a as f32) as u8;
                    px[3] = a;
                    continue;
                }
            }
            let a = px[3];
            if px[0] > a {
                px[0] = a;
            }
            if px[1] > a {
                px[1] = a;
            }
            if px[2] > a {
                px[2] = a;
            }
        }
    }
    out
}

/// Per-track cached rounded-corner premultiplied PBGRA album cover for Control Center, Island & Media Widget.
#[derive(Debug, Default)]
pub(crate) struct RoundedAlbumArtCache {
    track_key: String,
    width: u32,
    height: u32,
    radius_ratio_milli: u16,
    pbgra: Vec<u8>,
}

impl RoundedAlbumArtCache {
    pub(crate) fn is_empty(&self) -> bool {
        self.pbgra.is_empty() && self.track_key.is_empty()
    }

    pub(crate) fn clear(&mut self) {
        if !self.pbgra.is_empty() || !self.track_key.is_empty() {
            self.track_key.clear();
            self.track_key.shrink_to_fit();
            self.width = 0;
            self.height = 0;
            self.radius_ratio_milli = 0;
            self.pbgra.clear();
            self.pbgra.shrink_to_fit();
        }
    }

    pub(crate) fn sync(&mut self, has_session: bool, radius_ratio: f32) -> bool {
        if !has_session {
            let had = !self.is_empty();
            self.clear();
            return had;
        }
        let Some(art) = deskpilot_core::smtc_query_album_art() else {
            let had = !self.is_empty();
            self.clear();
            return had;
        };
        let expected = (art.width as usize)
            .saturating_mul(art.height as usize)
            .saturating_mul(4);
        if art.width == 0 || art.height == 0 || art.pbgra.len() < expected {
            let had = !self.is_empty();
            self.clear();
            return had;
        }
        let ratio_milli = (radius_ratio.clamp(0.0, 0.5) * 1000.0).round() as u16;
        if self.track_key == art.track_key
            && self.width == art.width
            && self.height == art.height
            && self.radius_ratio_milli == ratio_milli
            && !self.pbgra.is_empty()
        {
            return false;
        }
        let radius_px = (art.width.min(art.height) as f32) * radius_ratio.clamp(0.0, 0.5);
        self.pbgra =
            apply_rounded_corner_mask_pbgra(&art.pbgra[..expected], art.width, art.height, radius_px);
        self.track_key = art.track_key;
        self.width = art.width;
        self.height = art.height;
        self.radius_ratio_milli = ratio_milli;
        true
    }

    pub(crate) fn raw_parts(&self) -> Option<(*const u8, usize, u32, u32)> {
        if self.pbgra.is_empty() || self.width == 0 || self.height == 0 {
            return None;
        }
        Some((self.pbgra.as_ptr(), self.pbgra.len(), self.width, self.height))
    }

    pub(crate) fn as_layer(
        &self,
        left: f32,
        top: f32,
        right: f32,
        bottom: f32,
    ) -> Option<OverlayBitmapLayer<'_>> {
        if self.pbgra.is_empty() || self.width == 0 || self.height == 0 {
            return None;
        }
        Some(OverlayBitmapLayer {
            pbgra: &self.pbgra,
            src_w: self.width,
            src_h: self.height,
            src_rect: None,
            dst_left: left,
            dst_top: top,
            dst_right: right,
            dst_bottom: bottom,
            opacity: 1.0,
        })
    }
}

/// Blends an adaptive cool-slate readability scrim strictly inside premultiplied alpha when
/// the live foreground backdrop (or fallback glass plate) is very bright, preserving crisp white text.
fn apply_control_center_readability_veil(
    plate_pbgra: &mut [u8],
    live: Option<&LivePopupBackdrop>,
    skin: GlassSkin,
) {
    let luma = if let Some(b) = live {
        b.luma as f32
    } else {
        let mut sum = 0.0f64;
        let mut cnt = 0u64;
        for px in plate_pbgra.chunks_exact(4).step_by(11) {
            if px[3] >= 200 {
                let y = 0.114 * px[0] as f64 + 0.587 * px[1] as f64 + 0.299 * px[2] as f64;
                sum += y;
                cnt += 1;
            }
        }
        if cnt > 0 { (sum / cnt as f64) as f32 } else { 0.0 }
    };

    let base_floor = match skin {
        GlassSkin::Obsidian => 0.48,
        GlassSkin::Frosted => 0.54,
        _ => 0.56,
    };
    let bright_boost = ((luma - 110.0) / 145.0).clamp(0.0, 1.0) * 0.22;
    let veil = (base_floor + bright_boost).clamp(0.48, 0.76);
    if veil <= 0.005 {
        return;
    }
    let inv = 1.0 - veil;
    for px in plate_pbgra.chunks_exact_mut(4) {
        let a = px[3];
        if a == 0 {
            continue;
        }
        let af = a as f32 / 255.0;
        let max_c = a as f32;
        px[0] = (px[0] as f32 * inv + 42.0 * veil * af).min(max_c) as u8;
        px[1] = (px[1] as f32 * inv + 23.0 * veil * af).min(max_c) as u8;
        px[2] = (px[2] as f32 * inv + 15.0 * veil * af).min(max_c) as u8;
    }
}

#[derive(Debug, Clone)]
pub struct LiveNetworkStatus {
    pub connected: bool,
    pub is_wifi: bool,
    pub name: String,
    pub detail: String,
}

impl Default for LiveNetworkStatus {
    fn default() -> Self {
        Self {
            connected: false,
            is_wifi: false,
            name: "网络".to_string(),
            detail: "检测中...".to_string(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct LiveBluetoothStatus {
    pub supported: bool,
    pub enabled: bool,
    pub detail: String,
}

impl Default for LiveBluetoothStatus {
    fn default() -> Self {
        Self {
            supported: false,
            enabled: false,
            detail: "检测中...".to_string(),
        }
    }
}

#[derive(Debug, Clone)]
struct HardwareProbeCache {
    net: LiveNetworkStatus,
    bt: LiveBluetoothStatus,
    brightness: i32, // -1 if unsupported
    night_light: Option<bool>,
    updated_at: Instant,
}

static HARDWARE_CACHE: Mutex<Option<HardwareProbeCache>> = Mutex::new(None);
static BRIGHTNESS_TARGET: AtomicI32 = AtomicI32::new(-1);
static BRIGHTNESS_WAKE: OnceLock<(Mutex<bool>, Condvar)> = OnceLock::new();
static BRIGHTNESS_WORKER_STARTED: AtomicBool = AtomicBool::new(false);

fn query_effective_desktop_icons_hidden() -> bool {
    if crate::spatial_zones::SpatialZoneManager::active_count() > 0 {
        // When 3D spatial icon zones are active, native SysListView32 icons are intentionally
        // hidden to prevent duplicates; effective QuickHide state follows whether any
        // `DeskPilot.RustHost.SpatialZone` window is currently visible.
        let cls = to_wide_z("DeskPilot.RustHost.SpatialZone");
        let mut prev: HWND = null_mut();
        let mut any_visible = false;
        unsafe {
            loop {
                let h = FindWindowExW(null_mut(), prev, cls.as_ptr(), null());
                if h.is_null() {
                    break;
                }
                if IsWindowVisible(h) != 0 {
                    any_visible = true;
                    break;
                }
                prev = h;
            }
        }
        !any_visible
    } else {
        !is_desktop_icons_visible()
    }
}

fn get_cached_hardware_snapshot() -> (LiveNetworkStatus, LiveBluetoothStatus, i32, Option<bool>, bool) {
    if let Ok(guard) = HARDWARE_CACHE.lock() {
        if let Some(c) = guard.as_ref() {
            let fresh = c.updated_at.elapsed() < Duration::from_secs(PROBE_CACHE_TTL_SECS);
            return (c.net.clone(), c.bt.clone(), c.brightness, c.night_light, fresh);
        }
    }
    (
        LiveNetworkStatus::default(),
        LiveBluetoothStatus::default(),
        -1,
        None,
        false,
    )
}

// --- Dynamic Win32 Probes: Wi-Fi / Ethernet / Bluetooth / DDC-CI / CoreAudio ---

#[repr(C)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

#[repr(C)]
struct WlanInterfaceInfo {
    guid: Guid,
    desc: [u16; 256],
    state: u32,
}

#[repr(C)]
struct WlanInterfaceInfoList {
    num_items: u32,
    index: u32,
    items: [WlanInterfaceInfo; 1],
}

#[repr(C)]
struct Dot11Ssid {
    len: u32,
    ssid: [u8; 32],
}

#[repr(C)]
struct WlanAssociationAttributes {
    dot11_ssid: Dot11Ssid,
    dot11_bss_type: u32,
    dot11_bssid: [u8; 6],
    dot11_phy_type: u32,
    u_dot11_phy_index: u32,
    wlan_signal_quality: u32,
    ul_rx_rate: u32,
    ul_tx_rate: u32,
}

#[repr(C)]
struct WlanConnectionAttributes {
    is_state: u32,
    wlan_connection_mode: u32,
    profile_name: [u16; 256],
    wlan_association_attributes: WlanAssociationAttributes,
    // remaining security attributes omitted safely
}

fn load_proc<T>(dll: &str, sym: &[u8]) -> Option<(HMODULE, T)> {
    unsafe {
        let w = to_wide_z(dll);
        let hmod = LoadLibraryW(w.as_ptr());
        if hmod.is_null() {
            return None;
        }
        let cstr = CStr::from_bytes_with_nul(sym).ok()?;
        let p = GetProcAddress(hmod, cstr.as_ptr() as *const u8);
        let Some(fp) = p else {
            FreeLibrary(hmod);
            return None;
        };
        let f: T = core::mem::transmute_copy(&fp);
        Some((hmod, f))
    }
}

fn probe_wifi_ssid() -> Option<String> {
    type FnWlanOpenHandle = unsafe extern "system" fn(u32, *const c_void, *mut u32, *mut HANDLE) -> u32;
    type FnWlanCloseHandle = unsafe extern "system" fn(HANDLE, *const c_void) -> u32;
    type FnWlanEnumInterfaces =
        unsafe extern "system" fn(HANDLE, *const c_void, *mut *mut WlanInterfaceInfoList) -> u32;
    type FnWlanQueryInterface = unsafe extern "system" fn(
        HANDLE,
        *const Guid,
        u32,
        *const c_void,
        *mut u32,
        *mut *mut c_void,
        *mut u32,
    ) -> u32;
    type FnWlanFreeMemory = unsafe extern "system" fn(*mut c_void);

    unsafe {
        let w = to_wide_z("wlanapi.dll");
        let hmod = LoadLibraryW(w.as_ptr());
        if hmod.is_null() {
            return None;
        }
        let sym_open = GetProcAddress(hmod, b"WlanOpenHandle\0".as_ptr());
        let sym_close = GetProcAddress(hmod, b"WlanCloseHandle\0".as_ptr());
        let sym_enum = GetProcAddress(hmod, b"WlanEnumInterfaces\0".as_ptr());
        let sym_query = GetProcAddress(hmod, b"WlanQueryInterface\0".as_ptr());
        let sym_free = GetProcAddress(hmod, b"WlanFreeMemory\0".as_ptr());
        let (Some(p_open), Some(p_close), Some(p_enum), Some(p_query), Some(p_free)) =
            (sym_open, sym_close, sym_enum, sym_query, sym_free)
        else {
            FreeLibrary(hmod);
            return None;
        };
        let f_open: FnWlanOpenHandle = core::mem::transmute(p_open);
        let f_close: FnWlanCloseHandle = core::mem::transmute(p_close);
        let f_enum: FnWlanEnumInterfaces = core::mem::transmute(p_enum);
        let f_query: FnWlanQueryInterface = core::mem::transmute(p_query);
        let f_free: FnWlanFreeMemory = core::mem::transmute(p_free);

        let mut neg_ver = 0u32;
        let mut client: HANDLE = null_mut();
        if f_open(2, null(), &mut neg_ver, &mut client) != 0 || client.is_null() {
            FreeLibrary(hmod);
            return None;
        }

        let mut found_ssid: Option<String> = None;
        let mut list_ptr: *mut WlanInterfaceInfoList = null_mut();
        if f_enum(client, null(), &mut list_ptr) == 0 && !list_ptr.is_null() {
            let count = (*list_ptr).num_items as usize;
            let items_ptr = (*list_ptr).items.as_ptr();
            for i in 0..count.min(8) {
                let iface = &*items_ptr.add(i);
                if iface.state == 1 {
                    let mut data_sz = 0u32;
                    let mut data_ptr: *mut c_void = null_mut();
                    let mut val_type = 0u32;
                    // wlan_intf_opcode_current_connection = 7
                    if f_query(
                        client,
                        &iface.guid,
                        7,
                        null(),
                        &mut data_sz,
                        &mut data_ptr,
                        &mut val_type,
                    ) == 0
                        && !data_ptr.is_null()
                        && data_sz as usize >= core::mem::size_of::<WlanConnectionAttributes>()
                    {
                        let conn = &*(data_ptr as *const WlanConnectionAttributes);
                        let slen = (conn.wlan_association_attributes.dot11_ssid.len as usize).min(32);
                        if slen > 0 {
                            let s = String::from_utf8_lossy(
                                &conn.wlan_association_attributes.dot11_ssid.ssid[..slen],
                            )
                            .trim()
                            .to_string();
                            if !s.is_empty() {
                                found_ssid = Some(s);
                            }
                        }
                        f_free(data_ptr);
                        if found_ssid.is_some() {
                            break;
                        }
                    }
                    if found_ssid.is_none() {
                        found_ssid = Some("Wi-Fi".to_string());
                    }
                }
            }
            f_free(list_ptr as *mut c_void);
        }
        f_close(client, null());
        FreeLibrary(hmod);
        found_ssid
    }
}

fn probe_network_status() -> LiveNetworkStatus {
    if let Some(ssid) = probe_wifi_ssid() {
        return LiveNetworkStatus {
            connected: true,
            is_wifi: true,
            name: "WLAN".to_string(),
            detail: ssid,
        };
    }

    // Fallback: check active Ethernet / non-loopback network adapters via iphlpapi.dll
    type FnGetAdaptersAddresses =
        unsafe extern "system" fn(u32, u32, *const c_void, *mut u8, *mut u32) -> u32;
    if let Some((hmod, f_get)) =
        load_proc::<FnGetAdaptersAddresses>("iphlpapi.dll", b"GetAdaptersAddresses\0")
    {
        unsafe {
            let flags = 0x0002 | 0x0004 | 0x0008; // SKIP_ANYCAST | SKIP_MULTICAST | SKIP_DNS_SERVER
            let mut buf_len = 16 * 1024u32;
            let mut buf = vec![0u8; buf_len as usize];
            let rc = f_get(0, flags, null(), buf.as_mut_ptr(), &mut buf_len);
            let ok = if rc == 111 {
                buf.resize(buf_len as usize, 0);
                f_get(0, flags, null(), buf.as_mut_ptr(), &mut buf_len) == 0
            } else {
                rc == 0
            };
            let mut any_connected = false;
            let mut adapter_name = String::new();
            if ok && buf_len >= 108 {
                // Walk IP_ADAPTER_ADDRESSES_LH singly-linked list cleanly on x64:
                // offset 8:   Next (*const IP_ADAPTER_ADDRESSES_LH)
                // offset 72:  FriendlyName (*const u16)
                // offset 100: IfType (u32, 24 = IF_TYPE_SOFTWARE_LOOPBACK)
                // offset 104: OperStatus (u32, 1 = IfOperStatusUp)
                let mut cur_ptr = buf.as_ptr();
                let base_ptr = buf.as_ptr() as usize;
                let end_ptr = base_ptr + buf_len as usize;
                let mut steps = 0usize;
                while !cur_ptr.is_null() && steps < 64 {
                    let addr = cur_ptr as usize;
                    if addr < base_ptr || addr + 108 > end_ptr {
                        break;
                    }
                    let next_ptr = *(cur_ptr.add(8) as *const *const u8);
                    let if_type = *(cur_ptr.add(100) as *const u32);
                    let oper_status = *(cur_ptr.add(104) as *const u32);
                    if oper_status == 1 && if_type != 24 {
                        any_connected = true;
                        let friendly_ptr = *(cur_ptr.add(72) as *const *const u16);
                        if !friendly_ptr.is_null() {
                            let mut nlen = 0usize;
                            while nlen < 64 && *friendly_ptr.add(nlen) != 0 {
                                nlen += 1;
                            }
                            if nlen > 0 {
                                adapter_name =
                                    String::from_utf16_lossy(core::slice::from_raw_parts(friendly_ptr, nlen));
                            }
                        }
                        break;
                    }
                    cur_ptr = next_ptr;
                    steps += 1;
                }
            }
            FreeLibrary(hmod);
            if any_connected {
                return LiveNetworkStatus {
                    connected: true,
                    is_wifi: false,
                    name: if adapter_name.is_empty() {
                        "以太网".to_string()
                    } else {
                        adapter_name
                    },
                    detail: "已连接".to_string(),
                };
            }
        }
    }

    LiveNetworkStatus {
        connected: false,
        is_wifi: false,
        name: "网络".to_string(),
        detail: "未连接".to_string(),
    }
}

#[repr(C)]
struct BluetoothFindRadioParams {
    dw_size: u32,
}

fn probe_bluetooth_status() -> LiveBluetoothStatus {
    type FnFindFirst =
        unsafe extern "system" fn(*const BluetoothFindRadioParams, *mut HANDLE) -> HANDLE;
    type FnFindClose = unsafe extern "system" fn(HANDLE) -> i32;
    type FnIsConnectable = unsafe extern "system" fn(HANDLE) -> i32;
    type FnIsDiscoverable = unsafe extern "system" fn(HANDLE) -> i32;

    unsafe {
        let w = to_wide_z("BluetoothAPIs.dll");
        let hmod = LoadLibraryW(w.as_ptr());
        if hmod.is_null() {
            return LiveBluetoothStatus {
                supported: false,
                enabled: false,
                detail: "不可用".to_string(),
            };
        }
        let p_first = GetProcAddress(hmod, b"BluetoothFindFirstRadio\0".as_ptr());
        let p_close = GetProcAddress(hmod, b"BluetoothFindRadioClose\0".as_ptr());
        let p_conn = GetProcAddress(hmod, b"BluetoothIsConnectable\0".as_ptr());
        let p_disc = GetProcAddress(hmod, b"BluetoothIsDiscoverable\0".as_ptr());
        let (Some(p_first), Some(p_close)) = (p_first, p_close) else {
            FreeLibrary(hmod);
            return LiveBluetoothStatus {
                supported: false,
                enabled: false,
                detail: "不可用".to_string(),
            };
        };
        let f_first: FnFindFirst = core::mem::transmute(p_first);
        let f_close: FnFindClose = core::mem::transmute(p_close);
        let f_conn: Option<FnIsConnectable> = p_conn.map(|p| core::mem::transmute(p));
        let f_disc: Option<FnIsDiscoverable> = p_disc.map(|p| core::mem::transmute(p));

        let params = BluetoothFindRadioParams {
            dw_size: core::mem::size_of::<BluetoothFindRadioParams>() as u32,
        };
        let mut hradio: HANDLE = null_mut();
        let hfind = f_first(&params, &mut hradio);
        let out = if !hfind.is_null() && !hradio.is_null() {
            let conn = f_conn.map(|f| f(hradio) != 0).unwrap_or(true);
            let disc = f_disc.map(|f| f(hradio) != 0).unwrap_or(false);
            let enabled = conn || disc;
            windows_sys::Win32::Foundation::CloseHandle(hradio);
            f_close(hfind);
            LiveBluetoothStatus {
                supported: true,
                enabled,
                detail: if enabled {
                    "已开启".to_string()
                } else {
                    "已关闭".to_string()
                },
            }
        } else {
            if !hfind.is_null() {
                f_close(hfind);
            }
            LiveBluetoothStatus {
                supported: false,
                enabled: false,
                detail: "未检测到".to_string(),
            }
        };
        FreeLibrary(hmod);
        out
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PhysicalMonitor {
    h_physical_monitor: HANDLE,
    sz_physical_monitor_description: [u16; 128],
}

fn primary_hmonitor() -> HMONITOR {
    unsafe { MonitorFromPoint(POINT { x: 1, y: 1 }, MONITOR_DEFAULTTOPRIMARY) }
}

fn probe_monitor_brightness_percent() -> i32 {
    type FnGetNum = unsafe extern "system" fn(HMONITOR, *mut u32) -> i32;
    type FnGetPhys = unsafe extern "system" fn(HMONITOR, u32, *mut PhysicalMonitor) -> i32;
    type FnGetBright =
        unsafe extern "system" fn(HANDLE, *mut u32, *mut u32, *mut u32) -> i32;
    type FnDestroyPhys = unsafe extern "system" fn(u32, *const PhysicalMonitor) -> i32;

    unsafe {
        let w = to_wide_z("dxva2.dll");
        let hmod = LoadLibraryW(w.as_ptr());
        if hmod.is_null() {
            return -1;
        }
        let p_num = GetProcAddress(hmod, b"GetNumberOfPhysicalMonitorsFromHMONITOR\0".as_ptr());
        let p_phys = GetProcAddress(hmod, b"GetPhysicalMonitorsFromHMONITOR\0".as_ptr());
        let p_get = GetProcAddress(hmod, b"GetMonitorBrightness\0".as_ptr());
        let p_des = GetProcAddress(hmod, b"DestroyPhysicalMonitors\0".as_ptr());
        let (Some(p_num), Some(p_phys), Some(p_get), Some(p_des)) =
            (p_num, p_phys, p_get, p_des)
        else {
            FreeLibrary(hmod);
            return -1;
        };
        let f_num: FnGetNum = core::mem::transmute(p_num);
        let f_phys: FnGetPhys = core::mem::transmute(p_phys);
        let f_get: FnGetBright = core::mem::transmute(p_get);
        let f_des: FnDestroyPhys = core::mem::transmute(p_des);

        let hmon = primary_hmonitor();
        let mut count = 0u32;
        let mut pct = -1i32;
        if f_num(hmon, &mut count) != 0 && count > 0 {
            let mut arr = vec![
                PhysicalMonitor {
                    h_physical_monitor: null_mut(),
                    sz_physical_monitor_description: [0u16; 128],
                };
                count.min(8) as usize
            ];
            if f_phys(hmon, arr.len() as u32, arr.as_mut_ptr()) != 0 {
                let mut min_b = 0u32;
                let mut cur_b = 0u32;
                let mut max_b = 0u32;
                if f_get(arr[0].h_physical_monitor, &mut min_b, &mut cur_b, &mut max_b) != 0
                    && max_b > min_b
                {
                    let ratio = (cur_b.saturating_sub(min_b)) as f64 / (max_b - min_b) as f64;
                    pct = (ratio * 100.0).round().clamp(0.0, 100.0) as i32;
                }
                f_des(arr.len() as u32, arr.as_ptr());
            }
        }
        FreeLibrary(hmod);
        pct
    }
}

fn write_monitor_brightness_percent(percent: i32) {
    type FnGetNum = unsafe extern "system" fn(HMONITOR, *mut u32) -> i32;
    type FnGetPhys = unsafe extern "system" fn(HMONITOR, u32, *mut PhysicalMonitor) -> i32;
    type FnGetBright =
        unsafe extern "system" fn(HANDLE, *mut u32, *mut u32, *mut u32) -> i32;
    type FnSetBright = unsafe extern "system" fn(HANDLE, u32) -> i32;
    type FnDestroyPhys = unsafe extern "system" fn(u32, *const PhysicalMonitor) -> i32;

    let clamped = percent.clamp(0, 100);
    unsafe {
        let w = to_wide_z("dxva2.dll");
        let hmod = LoadLibraryW(w.as_ptr());
        if hmod.is_null() {
            return;
        }
        let p_num = GetProcAddress(hmod, b"GetNumberOfPhysicalMonitorsFromHMONITOR\0".as_ptr());
        let p_phys = GetProcAddress(hmod, b"GetPhysicalMonitorsFromHMONITOR\0".as_ptr());
        let p_get = GetProcAddress(hmod, b"GetMonitorBrightness\0".as_ptr());
        let p_set = GetProcAddress(hmod, b"SetMonitorBrightness\0".as_ptr());
        let p_des = GetProcAddress(hmod, b"DestroyPhysicalMonitors\0".as_ptr());
        let (Some(p_num), Some(p_phys), Some(p_get), Some(p_set), Some(p_des)) =
            (p_num, p_phys, p_get, p_set, p_des)
        else {
            FreeLibrary(hmod);
            return;
        };
        let f_num: FnGetNum = core::mem::transmute(p_num);
        let f_phys: FnGetPhys = core::mem::transmute(p_phys);
        let f_get: FnGetBright = core::mem::transmute(p_get);
        let f_set: FnSetBright = core::mem::transmute(p_set);
        let f_des: FnDestroyPhys = core::mem::transmute(p_des);

        let hmon = primary_hmonitor();
        let mut count = 0u32;
        if f_num(hmon, &mut count) != 0 && count > 0 {
            let mut arr = vec![
                PhysicalMonitor {
                    h_physical_monitor: null_mut(),
                    sz_physical_monitor_description: [0u16; 128],
                };
                count.min(8) as usize
            ];
            if f_phys(hmon, arr.len() as u32, arr.as_mut_ptr()) != 0 {
                for pm in &arr {
                    let mut min_b = 0u32;
                    let mut cur_b = 0u32;
                    let mut max_b = 0u32;
                    if f_get(pm.h_physical_monitor, &mut min_b, &mut cur_b, &mut max_b) != 0
                        && max_b > min_b
                    {
                        let target = min_b
                            + (((max_b - min_b) as f64) * (clamped as f64 / 100.0)).round() as u32;
                        let _ = f_set(pm.h_physical_monitor, target.clamp(min_b, max_b));
                    }
                }
                f_des(arr.len() as u32, arr.as_ptr());
            }
        }
        FreeLibrary(hmod);
    }
}

fn queue_monitor_brightness_percent(percent: i32) {
    let clamped = percent.clamp(0, 100);
    BRIGHTNESS_TARGET.store(clamped, Ordering::Release);
    let pair = BRIGHTNESS_WAKE.get_or_init(|| (Mutex::new(false), Condvar::new()));
    if !BRIGHTNESS_WORKER_STARTED.swap(true, Ordering::AcqRel) {
        let _ = thread::Builder::new()
            .name("dp-cc-brightness".into())
            .spawn(move || loop {
                {
                    let (lock, cv) = pair;
                    let mut pending = lock.lock().unwrap_or_else(|e| e.into_inner());
                    while !*pending {
                        pending = cv.wait(pending).unwrap_or_else(|e| e.into_inner());
                    }
                    *pending = false;
                }
                loop {
                    let val = BRIGHTNESS_TARGET.swap(-1, Ordering::AcqRel);
                    if val < 0 {
                        break;
                    }
                    write_monitor_brightness_percent(val);
                    if let Ok(mut guard) = HARDWARE_CACHE.lock() {
                        if let Some(c) = guard.as_mut() {
                            c.brightness = val;
                        }
                    }
                }
            });
    }
    let (lock, cv) = pair;
    if let Ok(mut pending) = lock.lock() {
        *pending = true;
        cv.notify_one();
    }
}

fn get_master_endpoint_volume() -> Option<IAudioEndpointVolume> {
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let device = enumerator
            .GetDefaultAudioEndpoint(eRender, eMultimedia)
            .ok()?;
        device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok()
    }
}

fn query_master_audio_state() -> (i32, bool) {
    let Some(ep) = get_master_endpoint_volume() else {
        return (50, false);
    };
    unsafe {
        let scalar = ep.GetMasterVolumeLevelScalar().unwrap_or(0.5);
        let muted = ep.GetMute().map(|b| b.as_bool()).unwrap_or(false);
        ((scalar * 100.0).round().clamp(0.0, 100.0) as i32, muted)
    }
}

fn set_master_volume_percent(val: i32, unmute: bool) {
    if let Some(ep) = get_master_endpoint_volume() {
        let scalar = (val.clamp(0, 100) as f32) / 100.0;
        unsafe {
            let _ = ep.SetMasterVolumeLevelScalar(scalar, null());
            if unmute {
                let _ = ep.SetMute(false, null());
            }
        }
    }
}

fn set_master_mute(mute: bool) {
    if let Some(ep) = get_master_endpoint_volume() {
        unsafe {
            let _ = ep.SetMute(mute, null());
        }
    }
}

// --- Pure Layout & Hit-Testing ---

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CcHitTarget {
    TileWifi,
    TileBluetooth,
    TileNightLight,
    TileSettings,
    BrightnessSlider,
    VolumeMuteBtn,
    VolumeSlider,
    ActionToggleIcons,
    ActionRadial,
    ActionTranslate,
    ActionConsole,
    MediaPrev,
    MediaPlayPause,
    MediaNext,
}

#[derive(Debug, Clone, Copy)]
struct CcHitRect {
    id: CcHitTarget,
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

impl CcHitRect {
    fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.left && x <= self.right && y >= self.top && y <= self.bottom
    }
}

pub fn compute_slider_percent_from_x(x: f32, track_left: f32, track_right: f32) -> i32 {
    let w = (track_right - track_left).max(1.0);
    (((x - track_left) / w) * 100.0)
        .round()
        .clamp(0.0, 100.0) as i32
}

pub fn compute_control_center_height(show_brightness: bool, dpi_y: f32) -> i32 {
    let s = if dpi_y > 0.1 { dpi_y } else { 1.0 };
    let base_h = if show_brightness { 456.0 } else { 384.0 };
    (base_h * s).round() as i32
}

pub fn compute_control_center_rect(
    anchor_right_x: i32,
    anchor_top_y: i32,
    show_brightness: bool,
    metrics: &DesktopGridMetrics,
) -> (i32, i32, i32, i32) {
    let dx = if metrics.dpi_scale_x > 0.1 { metrics.dpi_scale_x } else { 1.0 };
    let dy = if metrics.dpi_scale_y > 0.1 { metrics.dpi_scale_y } else { 1.0 };
    let w = (BASE_CARD_W * dx).round() as i32;
    let h = compute_control_center_height(show_brightness, dy);
    let min_x = metrics.work_left + 10;
    let max_x = (metrics.work_left + metrics.work_w - w - 10).max(min_x);
    let x = (anchor_right_x - w).clamp(min_x, max_x);
    let min_y = metrics.work_top + 10;
    let max_y = (metrics.work_top + metrics.work_h - h - 10).max(min_y);
    let y = (anchor_top_y - h - (10.0 * dy).round() as i32).clamp(min_y, max_y);
    (x, y, w, h)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DragSliderKind {
    None,
    Brightness,
    Volume,
}

struct ControlCenterInner {
    hwnd: HWND,
    dcomp_host: *mut c_void,
    glass: Arc<NativeGlassLib>,
    smtc: Option<Arc<NativeCoreSmtc>>,
    skin_name: String,
    metrics: DesktopGridMetrics,
    anchor_right_x: i32,
    anchor_top_y: i32,
    shown_at: Instant,

    net: LiveNetworkStatus,
    bt: LiveBluetoothStatus,
    brightness: i32,
    night_light: Option<bool>,
    desktop_icons_hidden: bool,
    volume: i32,
    muted: bool,
    media: SmtcSnapshot,
    album_art: RoundedAlbumArtCache,

    hovered: Option<CcHitTarget>,
    dragging: DragSliderKind,
    brightness_track: (f32, f32),
    volume_track: (f32, f32),
    hit_rects: Vec<CcHitRect>,
    live_backdrop: Option<LivePopupBackdrop>,
    entrance: PopupEntranceAnim,
    entrance_timer_active: bool,
    smooth_boost_active: bool,
    backdrop_buf: Vec<u8>,
    backdrop_key: (i32, i32, i32, i32, i32, i32),

    on_toggle_icons: Option<Arc<dyn Fn() + Send + Sync>>,
    on_open_radial: Option<Arc<dyn Fn() + Send + Sync>>,
    on_screenshot_translate: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl ControlCenterInner {
    fn show_brightness(&self) -> bool {
        self.brightness >= 0
    }

    fn entrance_pivot(&self) -> (f32, f32) {
        let mut rc: RECT = unsafe { core::mem::zeroed() };
        if !self.hwnd.is_null() && unsafe { GetClientRect(self.hwnd, &mut rc) } != 0 {
            let w = (rc.right - rc.left).max(1) as f32;
            let h = (rc.bottom - rc.top).max(1) as f32;
            (w * 0.5, h * 0.85)
        } else {
            (BASE_CARD_W * 0.5, 360.0 * 0.85)
        }
    }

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
        let (px, py) = self.entrance_pivot();
        self.entrance = PopupEntranceAnim::new(0.955, 10.0, 140);
        self.entrance.begin(0);
        self.entrance.apply_start_raw(self.dcomp_host, px, py);
        self.set_smooth_boost(true);
    }

    fn stop_entrance_anim(&mut self) {
        if self.entrance_timer_active && !self.hwnd.is_null() {
            unsafe {
                KillTimer(self.hwnd, TIMER_CC_ENTRANCE);
            }
        }
        self.entrance_timer_active = false;
        self.entrance.cancel_raw(self.dcomp_host);
        self.set_smooth_boost(false);
    }

    fn reposition_for_current_height(&mut self) {
        if self.hwnd.is_null() {
            return;
        }
        let (x, y, w, h) = compute_control_center_rect(
            self.anchor_right_x,
            self.anchor_top_y,
            self.show_brightness(),
            &self.metrics,
        );
        unsafe {
            SetWindowPos(self.hwnd, HWND_TOPMOST, x, y, w, h, SWP_SHOWWINDOW);
        }
    }

    fn render_and_present(&mut self) {
        if self.hwnd.is_null() || self.dcomp_host.is_null() {
            return;
        }
        let mut rc: RECT = unsafe { core::mem::zeroed() };
        let (w, h) = if unsafe { GetClientRect(self.hwnd, &mut rc) } != 0 {
            ((rc.right - rc.left).max(1), (rc.bottom - rc.top).max(1))
        } else {
            return;
        };
        let mut wrc: RECT = unsafe { core::mem::zeroed() };
        let (sx, sy) = if unsafe { GetWindowRect(self.hwnd, &mut wrc) } != 0 {
            (wrc.left, wrc.top)
        } else {
            (0, 0)
        };

        if self.live_backdrop.is_none() && !self.glass.has_wallpaper_frame() {
            if let Some(wp) = resolve_current_wallpaper_path() {
                let _ = self
                    .glass
                    .load_static_wallpaper(&wp, self.metrics.screen_w, self.metrics.screen_h);
            }
        }

        let skin = GlassSkin::from_name(&self.skin_name);
        let skin_code = skin as i32;
        let dx = if self.metrics.dpi_scale_x > 0.1 { self.metrics.dpi_scale_x } else { 1.0 };
        let dy = if self.metrics.dpi_scale_y > 0.1 { self.metrics.dpi_scale_y } else { 1.0 };
        let dpi_min = dx.min(dy);
        let cfg_radius = crate::spatial_zones::SpatialZoneManager::current_visual()
            .bento_card_corner_radius;
        let radius = resolve_unified_outer_radius_px(cfg_radius, dpi_min, w as f32, h as f32);

        let key = (sx, sy, w, h, skin_code, cfg_radius);
        let needed = (w as usize) * (h as usize) * 4;
        if self.backdrop_buf.len() != needed {
            self.backdrop_buf.resize(needed, 0);
            self.backdrop_key = (0, 0, 0, 0, -1, -1);
        }
        if self.backdrop_key != key {
            if let Some(mut plate) = render_popup_glass_plate_with_live(
                skin,
                sx,
                sy,
                w as u32,
                h as u32,
                radius,
                0,
                self.live_backdrop.as_ref(),
            ) {
                apply_control_center_readability_veil(&mut plate, self.live_backdrop.as_ref(), skin);
                self.backdrop_buf = plate;
                self.backdrop_key = key;
            }
        }

        const CC_PILL_FILL: u32 = 0x1EFF_FFFF;
        const CC_PILL_HOVER_FILL: u32 = 0x30FF_FFFF;
        const CC_PILL_BORDER: u32 = 0x2EFF_FFFF;
        const CC_PILL_HOVER_BORDER: u32 = 0x56FF_FFFF;
        const CC_ACCENT_SUB: u32 = 0xFF93_C5FD;
        const CC_MUTED_RED: u32 = 0xFFFC_A5A5;

        let fw = w as f32;
        let pad_x = 18.0 * dx;
        let inner_w = fw - pad_x * 2.0;

        let mut prims = Vec::with_capacity(64);
        prims.push(OverlayPrimitive::Bitmap(OverlayBitmapLayer {
            pbgra: &self.backdrop_buf,
            src_w: w as u32,
            src_h: h as u32,
            src_rect: None,
            dst_left: 0.0,
            dst_top: 0.0,
            dst_right: fw,
            dst_bottom: h as f32,
            opacity: 1.0,
        }));

        // Title header
        let mut y = 16.0 * dy;
        push_desktop_glass_text(
            &mut prims,
            OverlayRichText {
                text: "控制中心".to_string(),
                left: pad_x + 2.0,
                top: y,
                right: fw - pad_x,
                bottom: y + 20.0 * dy,
                font_size: 13.5 * dy,
                bold: true,
                color_argb: DESKTOP_TEXT_PRIMARY,
                align: OverlayTextAlign::Leading,
                valign_top: false,
                wrap: false,
                ellipsis: false,
            },
            dy,
        );
        y += 30.0 * dy;

        self.hit_rects.clear();

        // 1. 2x2 Connectivity & System Tiles
        let gap = 8.0 * dx;
        let tile_w = (inner_w - gap) * 0.5;
        let tile_h = 54.0 * dy;
        let (night_sub, night_active) = match self.night_light {
            Some(true) => ("已开启", true),
            Some(false) => ("已关闭", false),
            None => ("显示与色温", false),
        };
        let tiles = [
            (
                CcHitTarget::TileWifi,
                0usize,
                0usize,
                if self.net.is_wifi { "📶" } else { "🌐" },
                self.net.name.as_str(),
                self.net.detail.as_str(),
                self.net.connected,
            ),
            (
                CcHitTarget::TileBluetooth,
                0usize,
                1usize,
                "ᛒ",
                "蓝牙",
                if self.bt.supported {
                    self.bt.detail.as_str()
                } else {
                    "未检测到"
                },
                self.bt.supported && self.bt.enabled,
            ),
            (
                CcHitTarget::TileNightLight,
                1usize,
                0usize,
                "☾",
                "夜间护眼",
                night_sub,
                night_active,
            ),
            (
                CcHitTarget::TileSettings,
                1usize,
                1usize,
                "⚙",
                "系统设置",
                "Windows 面板",
                false,
            ),
        ];

        let tile_radius = resolve_concentric_inner_radius_px(radius, 6.0 * dpi_min, tile_w, tile_h);
        for (target, row, col, glyph, title, sub, active) in tiles {
            let tl = pad_x + (col as f32) * (tile_w + gap);
            let tt = y + (row as f32) * (tile_h + 8.0 * dy);
            let tr = tl + tile_w;
            let tb = tt + tile_h;
            let is_hov = self.hovered == Some(target);
            self.hit_rects.push(CcHitRect {
                id: target,
                left: tl,
                top: tt,
                right: tr,
                bottom: tb,
            });
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: tl,
                top: tt,
                right: tr,
                bottom: tb,
                radius: tile_radius,
                fill_argb: if is_hov {
                    CC_PILL_HOVER_FILL
                } else {
                    CC_PILL_FILL
                },
                border_argb: if is_hov {
                    CC_PILL_HOVER_BORDER
                } else {
                    CC_PILL_BORDER
                },
                border_width: 1.0,
            }));
            let circ_r = 14.0 * dx;
            let cx = tl + 12.0 * dx + circ_r;
            let cy = (tt + tb) * 0.5;
            prims.push(OverlayPrimitive::Ellipse(OverlayEllipse {
                cx,
                cy,
                rx: circ_r,
                ry: circ_r,
                fill_argb: if active {
                    0xEB3B_82F6
                } else {
                    CC_PILL_FILL
                },
                border_argb: if active {
                    0x7093_C5FD
                } else {
                    CC_PILL_BORDER
                },
                border_width: 1.0,
            }));
            let glyph_text = OverlayRichText {
                text: glyph.to_string(),
                left: cx - circ_r,
                top: cy - circ_r,
                right: cx + circ_r,
                bottom: cy + circ_r,
                font_size: 13.0 * dy,
                bold: true,
                color_argb: if active { 0xFFFF_FFFF } else { DESKTOP_TEXT_PRIMARY },
                align: OverlayTextAlign::Center,
                valign_top: false,
                wrap: false,
                ellipsis: false,
            };
            if active {
                prims.push(OverlayPrimitive::Text(glyph_text));
            } else {
                push_desktop_glass_text(&mut prims, glyph_text, dy);
            }
            let text_l = cx + circ_r + 10.0 * dx;
            push_desktop_glass_text(
                &mut prims,
                OverlayRichText {
                    text: title.to_string(),
                    left: text_l,
                    top: tt + 8.0 * dy,
                    right: tr - 8.0 * dx,
                    bottom: tt + 27.0 * dy,
                    font_size: 12.0 * dy,
                    bold: true,
                    color_argb: DESKTOP_TEXT_PRIMARY,
                    align: OverlayTextAlign::Leading,
                    valign_top: false,
                    wrap: false,
                    ellipsis: true,
                },
                dy,
            );
            push_desktop_glass_text(
                &mut prims,
                OverlayRichText {
                    text: sub.to_string(),
                    left: text_l,
                    top: tt + 27.0 * dy,
                    right: tr - 8.0 * dx,
                    bottom: tb - 6.0 * dy,
                    font_size: 10.5 * dy,
                    bold: false,
                    color_argb: if active {
                        CC_ACCENT_SUB
                    } else {
                        DESKTOP_TEXT_SECONDARY
                    },
                    align: OverlayTextAlign::Leading,
                    valign_top: false,
                    wrap: false,
                    ellipsis: true,
                },
                dy,
            );
        }
        y += tile_h * 2.0 + 18.0 * dy;

        // 2. Brightness Slider Card (visible when DDC/CI is supported)
        let card_h = 62.0 * dy;
        let slider_card_radius =
            resolve_concentric_inner_radius_px(radius, 6.0 * dpi_min, inner_w, card_h);
        if self.show_brightness() {
            let bl = pad_x;
            let bt = y;
            let br = pad_x + inner_w;
            let bb = bt + card_h;
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: bl,
                top: bt,
                right: br,
                bottom: bb,
                radius: slider_card_radius,
                fill_argb: CC_PILL_FILL,
                border_argb: CC_PILL_BORDER,
                border_width: 1.0,
            }));
            push_desktop_glass_text(
                &mut prims,
                OverlayRichText {
                    text: "显示器亮度".to_string(),
                    left: bl + 14.0 * dx,
                    top: bt + 7.0 * dy,
                    right: br - 60.0 * dx,
                    bottom: bt + 25.0 * dy,
                    font_size: 11.5 * dy,
                    bold: true,
                    color_argb: DESKTOP_TEXT_PRIMARY,
                    align: OverlayTextAlign::Leading,
                    valign_top: false,
                    wrap: false,
                    ellipsis: false,
                },
                dy,
            );
            push_desktop_glass_text(
                &mut prims,
                OverlayRichText {
                    text: format!("{}%", self.brightness.clamp(0, 100)),
                    left: br - 58.0 * dx,
                    top: bt + 7.0 * dy,
                    right: br - 14.0 * dx,
                    bottom: bt + 25.0 * dy,
                    font_size: 11.5 * dy,
                    bold: true,
                    color_argb: CC_ACCENT_SUB,
                    align: OverlayTextAlign::Trailing,
                    valign_top: false,
                    wrap: false,
                    ellipsis: false,
                },
                dy,
            );
            let tr_l = bl + 38.0 * dx;
            let tr_r = br - 14.0 * dx;
            let tr_t = bt + 31.0 * dy;
            let tr_b = bt + 51.0 * dy;
            self.brightness_track = (tr_l, tr_r);
            self.hit_rects.push(CcHitRect {
                id: CcHitTarget::BrightnessSlider,
                left: tr_l - 6.0,
                top: tr_t - 4.0,
                right: tr_r + 6.0,
                bottom: tr_b + 4.0,
            });
            push_desktop_glass_text(
                &mut prims,
                OverlayRichText {
                    text: "☀".to_string(),
                    left: bl + 10.0 * dx,
                    top: tr_t - 1.0,
                    right: tr_l - 4.0 * dx,
                    bottom: tr_b + 1.0,
                    font_size: 14.0 * dy,
                    bold: false,
                    color_argb: DESKTOP_TEXT_PRIMARY,
                    align: OverlayTextAlign::Center,
                    valign_top: false,
                    wrap: false,
                    ellipsis: false,
                },
                dy,
            );
            Self::push_pill_slider(
                &mut prims,
                tr_l,
                tr_t,
                tr_r,
                tr_b,
                self.brightness.clamp(0, 100),
                false,
                slider_card_radius,
                dpi_min,
            );
            y += card_h + 10.0 * dy;
        } else {
            self.brightness_track = (0.0, 0.0);
        }

        // 3. Volume Slider Card (CoreAudio)
        {
            let vl = pad_x;
            let vt = y;
            let vr = pad_x + inner_w;
            let vb = vt + card_h;
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: vl,
                top: vt,
                right: vr,
                bottom: vb,
                radius: slider_card_radius,
                fill_argb: CC_PILL_FILL,
                border_argb: CC_PILL_BORDER,
                border_width: 1.0,
            }));
            push_desktop_glass_text(
                &mut prims,
                OverlayRichText {
                    text: "系统音量".to_string(),
                    left: vl + 14.0 * dx,
                    top: vt + 7.0 * dy,
                    right: vr - 60.0 * dx,
                    bottom: vt + 25.0 * dy,
                    font_size: 11.5 * dy,
                    bold: true,
                    color_argb: DESKTOP_TEXT_PRIMARY,
                    align: OverlayTextAlign::Leading,
                    valign_top: false,
                    wrap: false,
                    ellipsis: false,
                },
                dy,
            );
            let vol_disp = if self.muted { 0 } else { self.volume.clamp(0, 100) };
            push_desktop_glass_text(
                &mut prims,
                OverlayRichText {
                    text: if self.muted {
                        "静音".to_string()
                    } else {
                        format!("{}%", vol_disp)
                    },
                    left: vr - 62.0 * dx,
                    top: vt + 7.0 * dy,
                    right: vr - 14.0 * dx,
                    bottom: vt + 25.0 * dy,
                    font_size: 11.5 * dy,
                    bold: true,
                    color_argb: if self.muted {
                        CC_MUTED_RED
                    } else {
                        CC_ACCENT_SUB
                    },
                    align: OverlayTextAlign::Trailing,
                    valign_top: false,
                    wrap: false,
                    ellipsis: false,
                },
                dy,
            );
            let mute_l = vl + 10.0 * dx;
            let mute_r = vl + 34.0 * dx;
            let tr_t = vt + 31.0 * dy;
            let tr_b = vt + 51.0 * dy;
            self.hit_rects.push(CcHitRect {
                id: CcHitTarget::VolumeMuteBtn,
                left: mute_l - 2.0,
                top: tr_t - 2.0,
                right: mute_r + 2.0,
                bottom: tr_b + 2.0,
            });
            let mute_hov = self.hovered == Some(CcHitTarget::VolumeMuteBtn);
            if mute_hov {
                prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                    left: mute_l,
                    top: tr_t,
                    right: mute_r,
                    bottom: tr_b,
                    radius: resolve_concentric_inner_radius_px(
                        slider_card_radius,
                        4.0 * dpi_min,
                        mute_r - mute_l,
                        tr_b - tr_t,
                    ),
                    fill_argb: CC_PILL_HOVER_FILL,
                    border_argb: 0x0000_0000,
                    border_width: 0.0,
                }));
            }
            push_desktop_glass_text(
                &mut prims,
                OverlayRichText {
                    text: if self.muted || vol_disp == 0 {
                        "🔇"
                    } else {
                        "🔊"
                    }
                    .to_string(),
                    left: mute_l,
                    top: tr_t - 1.0,
                    right: mute_r,
                    bottom: tr_b + 1.0,
                    font_size: 13.5 * dy,
                    bold: false,
                    color_argb: DESKTOP_TEXT_PRIMARY,
                    align: OverlayTextAlign::Center,
                    valign_top: false,
                    wrap: false,
                    ellipsis: false,
                },
                dy,
            );
            let tr_l = mute_r + 6.0 * dx;
            let tr_r = vr - 14.0 * dx;
            self.volume_track = (tr_l, tr_r);
            self.hit_rects.push(CcHitRect {
                id: CcHitTarget::VolumeSlider,
                left: tr_l - 6.0,
                top: tr_t - 4.0,
                right: tr_r + 6.0,
                bottom: tr_b + 4.0,
            });
            Self::push_pill_slider(
                &mut prims,
                tr_l,
                tr_t,
                tr_r,
                tr_b,
                vol_disp,
                self.muted,
                slider_card_radius,
                dpi_min,
            );
            y += card_h + 10.0 * dy;
        }

        // 4. 4-Column Quick Actions
        let act_gap = 7.0 * dx;
        let act_w = (inner_w - act_gap * 3.0) / 4.0;
        let act_h = 54.0 * dy;
        let act_radius = resolve_concentric_inner_radius_px(radius, 6.0 * dpi_min, act_w, act_h);
        let icons_label = if self.desktop_icons_hidden { "显图标" } else { "隐图标" };
        let actions = [
            (CcHitTarget::ActionToggleIcons, "👁", icons_label, self.desktop_icons_hidden),
            (CcHitTarget::ActionRadial, "✦", "轮盘", false),
            (CcHitTarget::ActionTranslate, "译", "截屏译", false),
            (CcHitTarget::ActionConsole, "⊞", "主面板", false),
        ];
        for (idx, (target, icon, label, active)) in actions.iter().enumerate() {
            let al = pad_x + (idx as f32) * (act_w + act_gap);
            let at = y;
            let ar = al + act_w;
            let ab = at + act_h;
            let is_hov = self.hovered == Some(*target);
            self.hit_rects.push(CcHitRect {
                id: *target,
                left: al,
                top: at,
                right: ar,
                bottom: ab,
            });
            let (fill_argb, border_argb) = if *active {
                if is_hov {
                    (0xE83B_82F6, 0x9993_C5FD)
                } else {
                    (0xCC3B_82F6, 0x7893_C5FD)
                }
            } else if is_hov {
                (CC_PILL_HOVER_FILL, CC_PILL_HOVER_BORDER)
            } else {
                (CC_PILL_FILL, CC_PILL_BORDER)
            };
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: al,
                top: at,
                right: ar,
                bottom: ab,
                radius: act_radius,
                fill_argb,
                border_argb,
                border_width: 1.0,
            }));
            let icon_text = OverlayRichText {
                text: (*icon).to_string(),
                left: al,
                top: at + 7.0 * dy,
                right: ar,
                bottom: at + 30.0 * dy,
                font_size: 15.0 * dy,
                bold: true,
                color_argb: if *active { 0xFFFF_FFFF } else { DESKTOP_TEXT_PRIMARY },
                align: OverlayTextAlign::Center,
                valign_top: false,
                wrap: false,
                ellipsis: false,
            };
            let label_text = OverlayRichText {
                text: (*label).to_string(),
                left: al + 2.0,
                top: at + 31.0 * dy,
                right: ar - 2.0,
                bottom: ab - 5.0 * dy,
                font_size: 11.0 * dy,
                bold: true,
                color_argb: if *active { 0xFFFF_FFFF } else { DESKTOP_TEXT_SECONDARY },
                align: OverlayTextAlign::Center,
                valign_top: false,
                wrap: false,
                ellipsis: false,
            };
            if *active {
                prims.push(OverlayPrimitive::Text(icon_text));
                prims.push(OverlayPrimitive::Text(label_text));
            } else {
                push_desktop_glass_text(&mut prims, icon_text, dy);
                push_desktop_glass_text(&mut prims, label_text, dy);
            }
        }
        y += act_h + 10.0 * dy;

        // 5. SMTC Media Control Card
        let med_l = pad_x;
        let med_t = y;
        let med_r = pad_x + inner_w;
        let med_b = (med_t + 58.0 * dy).min(h as f32 - 14.0 * dy);
        let med_h = (med_b - med_t).max(1.0);
        let media_card_radius =
            resolve_concentric_inner_radius_px(radius, 6.0 * dpi_min, inner_w, med_h);
        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
            left: med_l,
            top: med_t,
            right: med_r,
            bottom: med_b,
            radius: media_card_radius,
            fill_argb: CC_PILL_FILL,
            border_argb: CC_PILL_BORDER,
            border_width: 1.0,
        }));
        let cov_sz = (med_b - med_t - 16.0 * dy).clamp(32.0 * dy, 42.0 * dy);
        let cov_l = med_l + 10.0 * dx;
        let cov_t = (med_t + med_b - cov_sz) * 0.5;
        let cov_r = cov_l + cov_sz;
        let cov_b = cov_t + cov_sz;
        let cov_rad =
            resolve_concentric_inner_radius_px(media_card_radius, 4.0 * dpi_min, cov_sz, cov_sz);
        let cov_ratio = if cov_sz > 0.5 {
            (cov_rad / cov_sz).clamp(0.0, 0.5)
        } else {
            0.0
        };
        self.album_art.sync(self.media.has_session, cov_ratio);
        if let Some(art_layer) = self.album_art.as_layer(cov_l, cov_t, cov_r, cov_b) {
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: cov_l,
                top: cov_t,
                right: cov_r,
                bottom: cov_b,
                radius: cov_rad,
                fill_argb: 0xD814_1B2D,
                border_argb: 0,
                border_width: 0.0,
            }));
            prims.push(OverlayPrimitive::Bitmap(art_layer));
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: cov_l,
                top: cov_t,
                right: cov_r,
                bottom: cov_b,
                radius: cov_rad,
                fill_argb: 0,
                border_argb: 0x4CFF_FFFF,
                border_width: 1.0,
            }));
        } else {
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: cov_l,
                top: cov_t,
                right: cov_r,
                bottom: cov_b,
                radius: cov_rad,
                fill_argb: if self.media.is_playing {
                    0x4838_BDF8
                } else {
                    CC_PILL_FILL
                },
                border_argb: CC_PILL_BORDER,
                border_width: 1.0,
            }));
            push_desktop_glass_text(
                &mut prims,
                OverlayRichText {
                    text: if self.media.is_playing { "♫" } else { "♪" }.to_string(),
                    left: cov_l,
                    top: cov_t,
                    right: cov_r,
                    bottom: cov_b,
                    font_size: 16.5 * dy,
                    bold: true,
                    color_argb: if self.media.is_playing {
                        0xFF7D_D3FC
                    } else {
                        DESKTOP_TEXT_SECONDARY
                    },
                    align: OverlayTextAlign::Center,
                    valign_top: false,
                    wrap: false,
                    ellipsis: false,
                },
                dy,
            );
        }
        let m_title = if self.media.has_session && !self.media.title.is_empty() {
            self.media.title.clone()
        } else {
            "媒体控制".to_string()
        };
        let m_sub = if self.media.has_session && !self.media.artist.is_empty() {
            self.media.artist.clone()
        } else if self.media.has_session {
            if self.media.is_playing {
                "正在播放".to_string()
            } else {
                "已暂停".to_string()
            }
        } else {
            "等待系统媒体会话".to_string()
        };
        let btns_total_w = 104.0 * dx;
        let text_l = cov_r + 10.0 * dx;
        push_desktop_glass_text(
            &mut prims,
            OverlayRichText {
                text: m_title,
                left: text_l,
                top: med_t + 10.0 * dy,
                right: med_r - btns_total_w - 8.0 * dx,
                bottom: med_t + 30.0 * dy,
                font_size: 12.0 * dy,
                bold: true,
                color_argb: DESKTOP_TEXT_PRIMARY,
                align: OverlayTextAlign::Leading,
                valign_top: false,
                wrap: false,
                ellipsis: true,
            },
            dy,
        );
        push_desktop_glass_text(
            &mut prims,
            OverlayRichText {
                text: m_sub,
                left: text_l,
                top: med_t + 30.0 * dy,
                right: med_r - btns_total_w - 8.0 * dx,
                bottom: med_b - 8.0 * dy,
                font_size: 10.5 * dy,
                bold: false,
                color_argb: DESKTOP_TEXT_SECONDARY,
                align: OverlayTextAlign::Leading,
                valign_top: false,
                wrap: false,
                ellipsis: true,
            },
            dy,
        );

        let btn_w = 30.0 * dx;
        let btn_h = 30.0 * dy;
        let btn_cy = (med_t + med_b) * 0.5;
        let btn_y0 = btn_cy - btn_h * 0.5;
        let btn_y1 = btn_cy + btn_h * 0.5;
        let media_btn_rad =
            resolve_concentric_inner_radius_px(media_card_radius, 4.0 * dpi_min, btn_w, btn_h);
        let play_kind = if self.media.is_playing {
            MediaGlyphKind::Pause
        } else {
            MediaGlyphKind::Play
        };
        let media_btns = [
            (CcHitTarget::MediaPrev, MediaGlyphKind::Prev),
            (CcHitTarget::MediaPlayPause, play_kind),
            (CcHitTarget::MediaNext, MediaGlyphKind::Next),
        ];
        let glyph_sz = 11.0 * dx.min(dy);
        for (i, (target, kind)) in media_btns.iter().enumerate() {
            let bl = med_r - 12.0 * dx - ((3 - i) as f32) * (btn_w + 3.0 * dx);
            let br = bl + btn_w;
            let is_hov = self.hovered == Some(*target);
            self.hit_rects.push(CcHitRect {
                id: *target,
                left: bl,
                top: btn_y0,
                right: br,
                bottom: btn_y1,
            });
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: bl,
                top: btn_y0,
                right: br,
                bottom: btn_y1,
                radius: media_btn_rad,
                fill_argb: if is_hov {
                    CC_PILL_HOVER_FILL
                } else {
                    CC_PILL_FILL
                },
                border_argb: if is_hov {
                    0x62FF_FFFF
                } else {
                    CC_PILL_BORDER
                },
                border_width: 1.0,
            }));
            push_media_transport_glyph(
                &mut prims,
                *kind,
                (bl + br) * 0.5,
                btn_cy,
                glyph_sz,
                DESKTOP_TEXT_PRIMARY,
            );
        }

        let _ = self
            .glass
            .dcomp_present_primitives(self.dcomp_host, w, h, radius, &prims);
    }

    #[allow(clippy::too_many_arguments)]
    fn push_pill_slider(
        prims: &mut Vec<OverlayPrimitive<'_>>,
        left: f32,
        top: f32,
        right: f32,
        bottom: f32,
        percent: i32,
        muted: bool,
        outer_card_radius: f32,
        dpi: f32,
    ) {
        let th = (bottom - top).max(12.0);
        let half_h = th * 0.5;
        let rad = resolve_concentric_inner_radius_px(
            outer_card_radius,
            2.0 * dpi,
            (right - left).max(1.0),
            th,
        );
        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
            left,
            top,
            right,
            bottom,
            radius: rad,
            fill_argb: 0x2CFF_FFFF,
            border_argb: 0x40FF_FFFF,
            border_width: 1.0,
        }));
        let p = (percent.clamp(0, 100) as f32) / 100.0;
        let fill_w = ((right - left) * p).max(th);
        let fill_r = (left + fill_w).min(right);
        if p > 0.01 && !muted {
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left,
                top,
                right: fill_r,
                bottom,
                radius: rad,
                fill_argb: 0xEEFF_FFFF,
                border_argb: 0xFFFF_FFFF,
                border_width: 0.8,
            }));
            // Subtle specular line along top edge of active capsule
            prims.push(OverlayPrimitive::Line(OverlayLine {
                x1: left + rad * 0.6,
                y1: top + 1.5,
                x2: (fill_r - rad * 0.6).max(left + rad * 0.6),
                y2: top + 1.5,
                color_argb: 0xFFFF_FFFF,
                stroke_width: 1.0,
            }));
        }
        let knob_cx = if muted {
            left + half_h
        } else {
            (fill_r - half_h).clamp(left + half_h, right - half_h)
        };
        let knob_cy = (top + bottom) * 0.5;
        let knob_r = (half_h - 2.0).max(4.0);
        prims.push(OverlayPrimitive::Ellipse(OverlayEllipse {
            cx: knob_cx,
            cy: knob_cy,
            rx: knob_r,
            ry: knob_r,
            fill_argb: if muted { 0xFFD1_D5DB } else { 0xFFFF_FFFF },
            border_argb: 0x440F_172A,
            border_width: 1.0,
        }));
    }

    fn hit_test(&self, x: f32, y: f32) -> Option<CcHitTarget> {
        self.hit_rects
            .iter()
            .rev()
            .find(|r| r.contains(x, y))
            .map(|r| r.id)
    }
}

impl Drop for ControlCenterInner {
    fn drop(&mut self) {
        self.stop_entrance_anim();
        if !self.hwnd.is_null() {
            unsafe {
                KillTimer(self.hwnd, TIMER_CC_MEDIA_REFRESH);
                KillTimer(self.hwnd, TIMER_CC_MEDIA_FEEDBACK);
            }
        }
        self.live_backdrop = None;
        self.backdrop_buf.clear();
        self.backdrop_buf.shrink_to_fit();
        self.backdrop_key = (0, 0, 0, 0, -1, -1);
        self.album_art.clear();
        if !self.dcomp_host.is_null() {
            self.glass.destroy_dcomp_host(self.dcomp_host);
            self.dcomp_host = null_mut();
        }
        if !self.hwnd.is_null() {
            unsafe { DestroyWindow(self.hwnd) };
            self.hwnd = null_mut();
        }
    }
}

thread_local! {
    static ACTIVE_CC: RefCell<Option<ControlCenterInner>> = const { RefCell::new(None) };
}

unsafe extern "system" fn cc_wnd_proc(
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
        WM_ACTIVATE => {
            if (wparam & 0xFFFF) == WA_INACTIVE {
                let should_close = ACTIVE_CC.with(|cell| {
                    cell.try_borrow()
                        .ok()
                        .is_some_and(|g| {
                            g.as_ref()
                                .is_some_and(|cc| cc.shown_at.elapsed() >= Duration::from_millis(260))
                        })
                });
                if should_close {
                    ControlCenterManager::close();
                }
            }
            0
        }
        WM_KEYDOWN => {
            if wparam as u16 == VK_ESCAPE {
                ControlCenterManager::close();
            }
            0
        }
        WM_RBUTTONUP => {
            ControlCenterManager::close();
            0
        }
        WM_MOUSEMOVE => {
            let lx = (lparam & 0xFFFF) as i16 as f32;
            let ly = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            ACTIVE_CC.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return;
                };
                if let Some(cc) = guard.as_mut() {
                    match cc.dragging {
                        DragSliderKind::Brightness => {
                            let val = compute_slider_percent_from_x(
                                lx,
                                cc.brightness_track.0,
                                cc.brightness_track.1,
                            );
                            if cc.brightness != val {
                                cc.brightness = val;
                                queue_monitor_brightness_percent(val);
                                cc.render_and_present();
                            }
                        }
                        DragSliderKind::Volume => {
                            let val = compute_slider_percent_from_x(
                                lx,
                                cc.volume_track.0,
                                cc.volume_track.1,
                            );
                            let unmute = cc.muted && val > 0;
                            if unmute {
                                cc.muted = false;
                            }
                            if cc.volume != val || unmute {
                                cc.volume = val;
                                set_master_volume_percent(val, unmute);
                                cc.render_and_present();
                            }
                        }
                        DragSliderKind::None => {
                            let hit = cc.hit_test(lx, ly);
                            if hit != cc.hovered {
                                cc.hovered = hit;
                                cc.render_and_present();
                            }
                        }
                    }
                }
            });
            0
        }
        WM_LBUTTONDOWN => {
            let lx = (lparam & 0xFFFF) as i16 as f32;
            let ly = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            let mut captured = false;
            ACTIVE_CC.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return;
                };
                if let Some(cc) = guard.as_mut() {
                    match cc.hit_test(lx, ly) {
                        Some(CcHitTarget::BrightnessSlider) => {
                            cc.dragging = DragSliderKind::Brightness;
                            let val = compute_slider_percent_from_x(
                                lx,
                                cc.brightness_track.0,
                                cc.brightness_track.1,
                            );
                            cc.brightness = val;
                            queue_monitor_brightness_percent(val);
                            cc.render_and_present();
                            captured = true;
                        }
                        Some(CcHitTarget::VolumeSlider) => {
                            cc.dragging = DragSliderKind::Volume;
                            let val = compute_slider_percent_from_x(
                                lx,
                                cc.volume_track.0,
                                cc.volume_track.1,
                            );
                            let unmute = cc.muted && val > 0;
                            if unmute {
                                cc.muted = false;
                            }
                            cc.volume = val;
                            set_master_volume_percent(val, unmute);
                            cc.render_and_present();
                            captured = true;
                        }
                        _ => {}
                    }
                }
            });
            if captured {
                unsafe { SetCapture(hwnd) };
            }
            0
        }
        WM_LBUTTONUP => {
            let lx = (lparam & 0xFFFF) as i16 as f32;
            let ly = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            let mut was_drag = false;
            let mut clicked: Option<CcHitTarget> = None;
            ACTIVE_CC.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return;
                };
                if let Some(cc) = guard.as_mut() {
                    if cc.dragging != DragSliderKind::None {
                        cc.dragging = DragSliderKind::None;
                        was_drag = true;
                        return;
                    }
                    clicked = cc.hit_test(lx, ly);
                }
            });
            if was_drag {
                unsafe { ReleaseCapture() };
                return 0;
            }
            if let Some(target) = clicked {
                match target {
                    CcHitTarget::TileWifi => {
                        ControlCenterManager::close();
                        if !launcher::launch_detached("ms-availablenetworks:", None, None) {
                            let _ = launcher::launch_detached("ms-settings:network", None, None);
                        }
                    }
                    CcHitTarget::TileBluetooth => {
                        ControlCenterManager::close();
                        let _ = launcher::launch_detached("ms-settings:bluetooth", None, None);
                    }
                    CcHitTarget::TileNightLight => {
                        ControlCenterManager::close();
                        let _ = launcher::launch_detached("ms-settings:nightlight", None, None);
                    }
                    CcHitTarget::TileSettings => {
                        ControlCenterManager::close();
                        let _ = launcher::launch_detached("ms-settings:", None, None);
                    }
                    CcHitTarget::VolumeMuteBtn => {
                        ACTIVE_CC.with(|cell| {
                            if let Ok(mut guard) = cell.try_borrow_mut() {
                                if let Some(cc) = guard.as_mut() {
                                    cc.muted = !cc.muted;
                                    set_master_mute(cc.muted);
                                    cc.render_and_present();
                                }
                            }
                        });
                    }
                    CcHitTarget::ActionToggleIcons => {
                        let cb = ACTIVE_CC.with(|cell| {
                            cell.try_borrow()
                                .ok()
                                .and_then(|g| g.as_ref().and_then(|c| c.on_toggle_icons.clone()))
                        });
                        ControlCenterManager::close();
                        if let Some(f) = cb {
                            f();
                        }
                    }
                    CcHitTarget::ActionRadial => {
                        let cb = ACTIVE_CC.with(|cell| {
                            cell.try_borrow()
                                .ok()
                                .and_then(|g| g.as_ref().and_then(|c| c.on_open_radial.clone()))
                        });
                        ControlCenterManager::close();
                        if let Some(f) = cb {
                            f();
                        }
                    }
                    CcHitTarget::ActionTranslate => {
                        let cb = ACTIVE_CC.with(|cell| {
                            cell.try_borrow()
                                .ok()
                                .and_then(|g| g.as_ref().and_then(|c| c.on_screenshot_translate.clone()))
                        });
                        ControlCenterManager::close();
                        if let Some(f) = cb {
                            f();
                        }
                    }
                    CcHitTarget::ActionConsole => {
                        ControlCenterManager::close();
                        ipc::open_console_tab_on_demand(0);
                    }
                    CcHitTarget::MediaPrev => {
                        ACTIVE_CC.with(|cell| {
                            if let Ok(mut guard) = cell.try_borrow_mut() {
                                if let Some(cc) = guard.as_mut() {
                                    if let Some(s) = cc.smtc.as_ref() {
                                        s.send_command(SMTC_CMD_PREV);
                                        cc.media = s.query_snapshot();
                                        cc.render_and_present();
                                        if !cc.hwnd.is_null() {
                                            unsafe {
                                                SetTimer(cc.hwnd, TIMER_CC_MEDIA_FEEDBACK, 220, None);
                                            }
                                        }
                                    }
                                }
                            }
                        });
                    }
                    CcHitTarget::MediaPlayPause => {
                        ACTIVE_CC.with(|cell| {
                            if let Ok(mut guard) = cell.try_borrow_mut() {
                                if let Some(cc) = guard.as_mut() {
                                    if let Some(s) = cc.smtc.as_ref() {
                                        s.send_command(SMTC_CMD_PLAY_PAUSE);
                                        cc.media = s.query_snapshot();
                                        cc.render_and_present();
                                        if !cc.hwnd.is_null() {
                                            unsafe {
                                                SetTimer(cc.hwnd, TIMER_CC_MEDIA_FEEDBACK, 220, None);
                                            }
                                        }
                                    }
                                }
                            }
                        });
                    }
                    CcHitTarget::MediaNext => {
                        ACTIVE_CC.with(|cell| {
                            if let Ok(mut guard) = cell.try_borrow_mut() {
                                if let Some(cc) = guard.as_mut() {
                                    if let Some(s) = cc.smtc.as_ref() {
                                        s.send_command(SMTC_CMD_NEXT);
                                        cc.media = s.query_snapshot();
                                        cc.render_and_present();
                                        if !cc.hwnd.is_null() {
                                            unsafe {
                                                SetTimer(cc.hwnd, TIMER_CC_MEDIA_FEEDBACK, 220, None);
                                            }
                                        }
                                    }
                                }
                            }
                        });
                    }
                    CcHitTarget::BrightnessSlider | CcHitTarget::VolumeSlider => {}
                }
            }
            0
        }
        WM_CC_PROBE_DONE => {
            let (net, bt, bright, night_light, _) = get_cached_hardware_snapshot();
            ACTIVE_CC.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return;
                };
                if let Some(cc) = guard.as_mut() {
                    let prev_show_b = cc.show_brightness();
                    cc.net = net;
                    cc.bt = bt;
                    cc.night_light = night_light;
                    if cc.dragging != DragSliderKind::Brightness {
                        cc.brightness = bright;
                    }
                    if cc.show_brightness() != prev_show_b {
                        cc.reposition_for_current_height();
                    }
                    cc.render_and_present();
                }
            });
            0
        }
        WM_TIMER => {
            if wparam == TIMER_CC_ENTRANCE {
                ACTIVE_CC.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(cc) = guard.as_mut() {
                            let (px, py) = cc.entrance_pivot();
                            let now_ms = cc.shown_at.elapsed().as_millis() as u64;
                            if !cc.entrance.step_host_raw(cc.dcomp_host, now_ms, px, py) {
                                cc.stop_entrance_anim();
                            }
                        } else {
                            unsafe {
                                KillTimer(hwnd, TIMER_CC_ENTRANCE);
                            }
                        }
                    }
                });
                return 0;
            }
            if wparam == TIMER_CC_MEDIA_FEEDBACK {
                unsafe {
                    KillTimer(hwnd, TIMER_CC_MEDIA_FEEDBACK);
                }
                ACTIVE_CC.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(cc) = guard.as_mut() {
                            if let Some(s) = cc.smtc.as_ref() {
                                cc.media = s.query_snapshot();
                            }
                            cc.render_and_present();
                        }
                    }
                });
                return 0;
            }
            if wparam == TIMER_CC_MEDIA_REFRESH {
                ACTIVE_CC.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(cc) = guard.as_mut() {
                            if let Some(s) = cc.smtc.as_ref() {
                                cc.media = s.query_snapshot();
                            }
                            cc.desktop_icons_hidden = query_effective_desktop_icons_hidden();
                            if cc.dragging != DragSliderKind::Volume {
                                let (v, m) = query_master_audio_state();
                                cc.volume = v;
                                cc.muted = m;
                            }
                            cc.render_and_present();
                        }
                    }
                });
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

pub struct ControlCenterManager;

impl ControlCenterManager {
    pub fn is_open() -> bool {
        ACTIVE_CC.with(|cell| cell.try_borrow().ok().is_some_and(|g| g.is_some()))
    }

    pub fn update_skin(skin_name: &str) {
        ACTIVE_CC.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                if let Some(cc) = guard.as_mut() {
                    if !cc.skin_name.eq_ignore_ascii_case(skin_name) {
                        cc.skin_name = skin_name.to_string();
                        cc.backdrop_key = (0, 0, 0, 0, -1, -1);
                        cc.render_and_present();
                    }
                }
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub fn toggle_above(
        anchor_right_x: i32,
        anchor_top_y: i32,
        skin_name: &str,
        metrics: &DesktopGridMetrics,
        glass: Option<&Arc<NativeGlassLib>>,
        smtc: Option<&Arc<NativeCoreSmtc>>,
        on_toggle_icons: Option<Arc<dyn Fn() + Send + Sync>>,
        on_open_radial: Option<Arc<dyn Fn() + Send + Sync>>,
        on_screenshot_translate: Option<Arc<dyn Fn() + Send + Sync>>,
    ) {
        if Self::is_open() {
            Self::close();
            return;
        }
        let Some(glass_arc) = glass else {
            return;
        };

        let (net, bt, bright, night_light, cache_fresh) = get_cached_hardware_snapshot();
        let desktop_icons_hidden = query_effective_desktop_icons_hidden();
        let (vol, muted) = query_master_audio_state();
        let media = smtc.map(|s| s.query_snapshot()).unwrap_or_default();
        let (x, y, w, h) =
            compute_control_center_rect(anchor_right_x, anchor_top_y, bright >= 0, metrics);

        unsafe {
            let hinst = GetModuleHandleW(null());
            let cls = to_wide_z("DeskPilot.RustHost.ControlCenter");
            let wc = WNDCLASSEXW {
                cbSize: core::mem::size_of::<WNDCLASSEXW>() as u32,
                style: 0,
                lpfnWndProc: Some(cc_wnd_proc),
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

            let hwnd = CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                cls.as_ptr(),
                cls.as_ptr(),
                WS_POPUP,
                x,
                y,
                w,
                h,
                null_mut(),
                null_mut(),
                hinst,
                null(),
            );
            if hwnd.is_null() {
                return;
            }
            let dcomp_host = glass_arc.create_dcomp_host(hwnd);
            if dcomp_host.is_null() {
                DestroyWindow(hwnd);
                return;
            }

            // Capture live foreground screen BEFORE showing so refraction samples the real window behind us.
            let live_backdrop = capture_popup_backdrop(
                x - LIVE_BACKDROP_PAD,
                y - LIVE_BACKDROP_PAD,
                (w + LIVE_BACKDROP_PAD * 2).max(1) as u32,
                (h + LIVE_BACKDROP_PAD * 2).max(1) as u32,
            );
            let shown_at = Instant::now();
            let mut inner = ControlCenterInner {
                hwnd,
                dcomp_host,
                glass: Arc::clone(glass_arc),
                smtc: smtc.cloned(),
                skin_name: skin_name.to_string(),
                metrics: *metrics,
                anchor_right_x,
                anchor_top_y,
                shown_at,
                net,
                bt,
                brightness: bright,
                night_light,
                desktop_icons_hidden,
                volume: vol,
                muted,
                media,
                album_art: RoundedAlbumArtCache::default(),
                hovered: None,
                dragging: DragSliderKind::None,
                brightness_track: (0.0, 0.0),
                volume_track: (0.0, 0.0),
                hit_rects: Vec::new(),
                live_backdrop,
                entrance: PopupEntranceAnim::new(0.955, 10.0, 140),
                entrance_timer_active: false,
                smooth_boost_active: false,
                backdrop_buf: Vec::new(),
                backdrop_key: (0, 0, 0, 0, -1, -1),
                on_toggle_icons,
                on_open_radial,
                on_screenshot_translate,
            };

            // Position & commit first DComp glass frame while STILL HIDDEN, apply entrance start, THEN show.
            SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE);
            inner.render_and_present();
            inner.start_entrance_anim();
            inner.shown_at = Instant::now();
            ShowWindow(hwnd, SW_SHOW);
            SetForegroundWindow(hwnd);
            SetTimer(hwnd, TIMER_CC_ENTRANCE, 8, None);
            inner.entrance_timer_active = true;
            SetTimer(hwnd, TIMER_CC_MEDIA_REFRESH, 1500, None);

            let prev = ACTIVE_CC.with(|cell| {
                cell.try_borrow_mut().ok().and_then(|mut g| g.replace(inner))
            });
            drop(prev);

            if !cache_fresh {
                let hwnd_raw = hwnd as usize;
                let _ = thread::Builder::new()
                    .name("dp-cc-probe".into())
                    .spawn(move || {
                        let net = probe_network_status();
                        let bt = probe_bluetooth_status();
                        let brightness = probe_monitor_brightness_percent();
                        let night_light = query_windows_night_light_enabled();
                        if let Ok(mut guard) = HARDWARE_CACHE.lock() {
                            *guard = Some(HardwareProbeCache {
                                net,
                                bt,
                                brightness,
                                night_light,
                                updated_at: Instant::now(),
                            });
                        }
                        if hwnd_raw != 0 {
                            PostMessageW(hwnd_raw as HWND, WM_CC_PROBE_DONE, 0, 0);
                        }
                    });
            }
        }
    }

    pub fn close() {
        let old = ACTIVE_CC.with(|cell| {
            cell.try_borrow_mut().ok().and_then(|mut g| g.take())
        });
        drop(old);
    }

    pub fn destroy() {
        Self::close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slider_percent_clamps_smoothly_across_track_edges() {
        assert_eq!(compute_slider_percent_from_x(0.0, 40.0, 240.0), 0);
        assert_eq!(compute_slider_percent_from_x(40.0, 40.0, 240.0), 0);
        assert_eq!(compute_slider_percent_from_x(140.0, 40.0, 240.0), 50);
        assert_eq!(compute_slider_percent_from_x(240.0, 40.0, 240.0), 100);
        assert_eq!(compute_slider_percent_from_x(999.0, 40.0, 240.0), 100);
    }

    #[test]
    fn control_center_anchor_stays_inside_work_area() {
        let m = DesktopGridMetrics {
            screen_w: 1920,
            screen_h: 1080,
            work_left: 0,
            work_top: 40,
            work_w: 1920,
            work_h: 1040,
            dpi_scale_x: 1.0,
            dpi_scale_y: 1.0,
            cell_w: 76,
            cell_h: 98,
            grid_origin_x: 14,
            grid_origin_y: 42,
            icon_bounds_offset_x: -14,
            icon_bounds_offset_y: 3,
            icon_bounds_w: 76,
            icon_bounds_h: 89,
            listview_screen_origin_x: 0,
            listview_screen_origin_y: 0,
            top_external_bar_bottom: 0,
        };
        let (x, y, w, h) = compute_control_center_rect(1200, 990, true, &m);
        assert_eq!(w, 344);
        assert_eq!(h, 456);
        assert_eq!(x, 1200 - 344);
        assert_eq!(y, 990 - 456 - 10);

        // Edge clamp near top-left
        let (cx, cy, _, ch) = compute_control_center_rect(100, 200, false, &m);
        assert_eq!(ch, 384);
        assert!(cx >= m.work_left + 10);
        assert!(cy >= m.work_top + 10);
    }

    #[test]
    fn apply_rounded_corner_mask_pbgra_masks_four_corners_and_preserves_premultiplied_invariant() {
        let (w, h) = (32u32, 32u32);
        let mut src = vec![0u8; (w * h * 4) as usize];
        for px in src.chunks_exact_mut(4) {
            px.copy_from_slice(&[200, 150, 100, 255]);
        }
        let rounded = apply_rounded_corner_mask_pbgra(&src, w, h, 8.0);
        assert_eq!(rounded.len(), src.len());

        let px_at = |x: u32, y: u32| -> &[u8] {
            let off = ((y * w + x) * 4) as usize;
            &rounded[off..off + 4]
        };
        // All 4 outer corners must be fully transparent
        assert_eq!(px_at(0, 0), &[0, 0, 0, 0]);
        assert_eq!(px_at(w - 1, 0), &[0, 0, 0, 0]);
        assert_eq!(px_at(0, h - 1), &[0, 0, 0, 0]);
        assert_eq!(px_at(w - 1, h - 1), &[0, 0, 0, 0]);
        // Center must remain opaque and untouched
        assert_eq!(px_at(w / 2, h / 2), &[200, 150, 100, 255]);
        // Premultiplied alpha invariant (b, g, r <= a) must hold on every pixel
        for px in rounded.chunks_exact(4) {
            assert!(
                px[0] <= px[3] && px[1] <= px[3] && px[2] <= px[3],
                "premultiplied invariant violated: {:?}",
                px
            );
        }
        // Invalid dimensions return empty buffer safely
        assert!(apply_rounded_corner_mask_pbgra(&src, 0, 32, 8.0).is_empty());
        assert!(apply_rounded_corner_mask_pbgra(&src[..16], 32, 32, 8.0).is_empty());
    }

    #[test]
    fn readability_veil_darkens_bright_live_backdrop_inside_alpha_mask() {
        let mut plate = vec![
            0, 0, 0, 0,           // transparent corner
            240, 240, 240, 255,   // bright opaque interior
        ];
        let bright = LivePopupBackdrop {
            bgra: vec![240; 4],
            width: 1,
            height: 1,
            luma: 245,
        };
        apply_control_center_readability_veil(&mut plate, Some(&bright), GlassSkin::Liquid);
        assert_eq!(&plate[0..4], &[0, 0, 0, 0]);
        assert!(plate[4] < 200 && plate[5] < 200 && plate[6] < 200);
        assert_eq!(plate[7], 255);
    }
}
