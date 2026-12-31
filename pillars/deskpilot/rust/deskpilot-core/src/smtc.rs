//! Pure-Rust Windows WinRT SMTC (`GlobalSystemMediaTransportControlsSessionManager`) snapshot & watcher.
//!
//! Eliminates C++20 `NativeSmtc.cpp` completely while exporting both ergonomic Rust APIs
//! (used directly by `deskpilot-host` Dynamic Island) and 100% C-ABI compatible `dp_core_smtc_*` symbols.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Foundation::TypedEventHandler;
use windows::Media::Control::{
    CurrentSessionChangedEventArgs, GlobalSystemMediaTransportControlsSession,
    GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionMediaProperties,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus, MediaPropertiesChangedEventArgs,
    PlaybackInfoChangedEventArgs, SessionsChangedEventArgs,
};
use windows::Storage::Streams::{DataReader, IInputStream, IRandomAccessStreamReference};
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICBitmapDecoder,
    IWICBitmapFrameDecode, IWICFormatConverter, IWICImagingFactory, IWICStream,
    WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Threading::{
    CreateEventW, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    KEYEVENTF_KEYUP, VK_MEDIA_NEXT_TRACK, VK_MEDIA_PLAY_PAUSE, VK_MEDIA_PREV_TRACK, keybd_event,
};
use windows::core::{Interface, PCWSTR};

pub type SmtcChangedCallback = unsafe extern "system" fn();

pub const SMTC_CMD_PLAY_PAUSE: i32 = 0;
pub const SMTC_CMD_NEXT: i32 = 1;
pub const SMTC_CMD_PREV: i32 = 2;

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
pub struct DpSmtcSnapshot {
    pub has_session: i32,
    pub is_playing: i32,
    pub title_chars: u16,
    pub artist_chars: u16,
    pub source_app_chars: u16,
    pub reserved: u16,
    pub title: [u16; 256],
    pub artist: [u16; 256],
    pub source_app: [u16; 260],
}

impl Default for DpSmtcSnapshot {
    fn default() -> Self {
        Self {
            has_session: 0,
            is_playing: 0,
            title_chars: 0,
            artist_chars: 0,
            source_app_chars: 0,
            reserved: 0,
            title: [0u16; 256],
            artist: [0u16; 256],
            source_app: [0u16; 260],
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SmtcSnapshot {
    pub has_session: bool,
    pub is_playing: bool,
    pub title: String,
    pub artist: String,
    pub source_app: String,
    pub position_ms: u64,
    pub duration_ms: u64,
}

#[derive(Debug, Clone)]
pub struct SmtcAlbumArt {
    pub width: u32,
    pub height: u32,
    pub track_key: String,
    pub pbgra: Vec<u8>,
}

const MAX_ALBUM_ART_BYTES: usize = 4 * 1024 * 1024;
const MAX_ALBUM_ART_DIM: u32 = 96;
const MAX_WIC_DECODE_DIM: u32 = 4096;
const MAX_WIC_DECODE_BYTES: usize = 64 * 1024 * 1024;

impl SmtcSnapshot {
    pub fn to_raw(&self) -> DpSmtcSnapshot {
        let mut raw = DpSmtcSnapshot::default();
        raw.has_session = if self.has_session { 1 } else { 0 };
        raw.is_playing = if self.is_playing { 1 } else { 0 };
        copy_wide_field(&self.title, &mut raw.title, &mut raw.title_chars);
        copy_wide_field(&self.artist, &mut raw.artist, &mut raw.artist_chars);
        copy_wide_field(&self.source_app, &mut raw.source_app, &mut raw.source_app_chars);
        raw
    }
}

fn copy_wide_field(src: &str, dst: &mut [u16], out_chars: &mut u16) {
    let max_copy = dst.len().saturating_sub(1);
    let mut n = 0usize;
    for cu in src.encode_utf16() {
        if n >= max_copy {
            break;
        }
        dst[n] = cu;
        n += 1;
    }
    dst[n] = 0;
    *out_chars = n as u16;
}

struct MtaComGuard {
    need_uninit: bool,
}

impl MtaComGuard {
    fn enter() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Self {
            need_uninit: hr.is_ok(),
        }
    }
}

impl Drop for MtaComGuard {
    fn drop(&mut self) {
        if self.need_uninit {
            unsafe { CoUninitialize() };
        }
    }
}

struct SmtcLifecycle {
    thread: Option<JoinHandle<()>>,
    stop_event: usize,
    wake_event: usize,
}

static LIFECYCLE: Mutex<SmtcLifecycle> = Mutex::new(SmtcLifecycle {
    thread: None,
    stop_event: 0,
    wake_event: 0,
});
static CACHED_SNAP: Mutex<Option<SmtcSnapshot>> = Mutex::new(None);
static CACHED_ALBUM_ART: Mutex<Option<SmtcAlbumArt>> = Mutex::new(None);
static ALBUM_ART_VERSION: AtomicU64 = AtomicU64::new(0);
static SMTC_ACTIVE: AtomicBool = AtomicBool::new(false);
static SMTC_SUSPENDED: AtomicBool = AtomicBool::new(false);
static ON_CHANGED_FN: AtomicUsize = AtomicUsize::new(0);
static WAKE_EVENT_GLOBAL: AtomicUsize = AtomicUsize::new(0);
static SMTC_CMD_TX: OnceLock<mpsc::Sender<i32>> = OnceLock::new();

fn build_track_key(snap: &SmtcSnapshot) -> Option<String> {
    if !snap.has_session {
        return None;
    }
    if snap.source_app.is_empty() && snap.title.is_empty() && snap.artist.is_empty() {
        return None;
    }
    Some(format!("{}|{}|{}", snap.source_app, snap.title, snap.artist))
}

fn clear_cached_album_art() {
    if let Ok(mut g) = CACHED_ALBUM_ART.lock() {
        *g = None;
    }
}

fn set_cached_album_art(art: Option<SmtcAlbumArt>) {
    if let Ok(mut g) = CACHED_ALBUM_ART.lock() {
        *g = art;
    }
}

fn notify_changed() {
    let cb_ptr = ON_CHANGED_FN.load(Ordering::Acquire);
    if cb_ptr != 0 {
        unsafe {
            let cb: SmtcChangedCallback = core::mem::transmute(cb_ptr);
            cb();
        }
    }
}

/// Center-crop a 32bpp premultiplied BGRA image to a square and bilinearly scale down
/// to at most `max_dim x max_dim`, preserving premultiplied alpha invariants (`b,g,r <= a`).
fn center_crop_resize_pbgra(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    max_dim: u32,
) -> Option<(u32, u32, Vec<u8>)> {
    if src_w == 0 || src_h == 0 || max_dim == 0 {
        return None;
    }
    let expected_len = (src_w as usize).checked_mul(src_h as usize)?.checked_mul(4)?;
    if src.len() < expected_len {
        return None;
    }

    let crop_side = src_w.min(src_h);
    let crop_x0 = (src_w - crop_side) / 2;
    let crop_y0 = (src_h - crop_side) / 2;
    let dst_dim = crop_side.min(max_dim);

    let out_len = (dst_dim as usize).checked_mul(dst_dim as usize)?.checked_mul(4)?;
    let mut dst = vec![0u8; out_len];

    let sample_pbgra = |x: u32, y: u32| -> [f64; 4] {
        let idx = ((y as usize) * (src_w as usize) + (x as usize)) * 4;
        let a = src[idx + 3];
        let b = src[idx].min(a);
        let g = src[idx + 1].min(a);
        let r = src[idx + 2].min(a);
        [b as f64, g as f64, r as f64, a as f64]
    };

    let scale = crop_side as f64 / dst_dim as f64;
    let max_coord = (crop_side - 1) as f64;

    for dy in 0..dst_dim {
        let sy = ((dy as f64 + 0.5) * scale - 0.5).clamp(0.0, max_coord);
        let y0 = sy.floor() as u32;
        let y1 = (y0 + 1).min(crop_side - 1);
        let fy = sy - y0 as f64;
        let src_y0 = crop_y0 + y0;
        let src_y1 = crop_y0 + y1;

        for dx in 0..dst_dim {
            let sx = ((dx as f64 + 0.5) * scale - 0.5).clamp(0.0, max_coord);
            let x0 = sx.floor() as u32;
            let x1 = (x0 + 1).min(crop_side - 1);
            let fx = sx - x0 as f64;
            let src_x0 = crop_x0 + x0;
            let src_x1 = crop_x0 + x1;

            let p00 = sample_pbgra(src_x0, src_y0);
            let p10 = sample_pbgra(src_x1, src_y0);
            let p01 = sample_pbgra(src_x0, src_y1);
            let p11 = sample_pbgra(src_x1, src_y1);

            let w00 = (1.0 - fx) * (1.0 - fy);
            let w10 = fx * (1.0 - fy);
            let w01 = (1.0 - fx) * fy;
            let w11 = fx * fy;

            let interp = |ch: usize| -> u8 {
                (p00[ch] * w00 + p10[ch] * w10 + p01[ch] * w01 + p11[ch] * w11)
                    .round()
                    .clamp(0.0, 255.0) as u8
            };

            let a = interp(3);
            let b = interp(0).min(a);
            let g = interp(1).min(a);
            let r = interp(2).min(a);

            let out_idx = ((dy as usize) * (dst_dim as usize) + (dx as usize)) * 4;
            dst[out_idx] = b;
            dst[out_idx + 1] = g;
            dst[out_idx + 2] = r;
            dst[out_idx + 3] = a;
        }
    }

    Some((dst_dim, dst_dim, dst))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum SessionCandidateRank {
    Fallback = 1,
    PlayingEmpty = 2,
    PausedWithTitle = 3,
    PlayingWithTitle = 4,
}

fn score_session_candidate(
    is_playing: bool,
    title: &str,
    is_current: bool,
) -> (SessionCandidateRank, bool) {
    let has_title = !title.trim().is_empty();
    let rank = match (is_playing, has_title) {
        (true, true) => SessionCandidateRank::PlayingWithTitle,
        (false, true) => SessionCandidateRank::PausedWithTitle,
        (true, false) => SessionCandidateRank::PlayingEmpty,
        (false, false) => SessionCandidateRank::Fallback,
    };
    (rank, is_current)
}

fn read_media_properties_with_timeout(
    session: &GlobalSystemMediaTransportControlsSession,
    timeout_ms: u32,
) -> Option<GlobalSystemMediaTransportControlsSessionMediaProperties> {
    let op = session.TryGetMediaPropertiesAsync().ok()?;
    let deadline = std::time::Instant::now() + Duration::from_millis(timeout_ms as u64);
    loop {
        match op.Status().map(|s| s.0) {
            Ok(1) => return op.GetResults().ok(),
            Ok(0) => {
                if std::time::Instant::now() >= deadline {
                    let _ = op.Cancel();
                    return None;
                }
                thread::sleep(Duration::from_millis(4));
            }
            _ => return None,
        }
    }
}

fn read_session_timeline_ms(session: &GlobalSystemMediaTransportControlsSession) -> (u64, u64) {
    let Ok(tl) = session.GetTimelineProperties() else {
        return (0, 0);
    };
    let end_ticks = tl.EndTime().map(|t| t.Duration).unwrap_or(0);
    let pos_ticks = tl.Position().map(|t| t.Duration).unwrap_or(0);
    let duration_ms = if end_ticks > 0 {
        (end_ticks as u64) / 10_000
    } else {
        0
    };
    if duration_ms == 0 {
        return (0, 0);
    }
    let raw_pos_ms = if pos_ticks > 0 {
        (pos_ticks as u64) / 10_000
    } else {
        0
    };
    (raw_pos_ms.min(duration_ms), duration_ms)
}

fn read_single_session_snapshot(
    session: &GlobalSystemMediaTransportControlsSession,
) -> (SmtcSnapshot, Option<IRandomAccessStreamReference>) {
    let is_playing = session
        .GetPlaybackInfo()
        .ok()
        .and_then(|pi| pi.PlaybackStatus().ok())
        == Some(GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing);

    let source_app = session
        .SourceAppUserModelId()
        .map(|s| s.to_string().trim().to_string())
        .unwrap_or_default();

    let (title, artist, thumb) = match read_media_properties_with_timeout(session, 450) {
        Some(props) => {
            let t = props
                .Title()
                .map(|s| s.to_string().trim().to_string())
                .unwrap_or_default();
            let a = props
                .Artist()
                .map(|s| s.to_string().trim().to_string())
                .unwrap_or_default();
            let th = props.Thumbnail().ok();
            (t, a, th)
        }
        None => (String::new(), String::new(), None),
    };

    let (position_ms, duration_ms) = read_session_timeline_ms(session);

    (
        SmtcSnapshot {
            has_session: true,
            is_playing,
            title,
            artist,
            source_app,
            position_ms,
            duration_ms,
        },
        thumb,
    )
}

fn pick_best_session_with_data(
    mgr: &GlobalSystemMediaTransportControlsSessionManager,
) -> Option<(
    GlobalSystemMediaTransportControlsSession,
    SmtcSnapshot,
    Option<IRandomAccessStreamReference>,
)> {
    let cur_opt = mgr.GetCurrentSession().ok();
    let cur_app = cur_opt
        .as_ref()
        .and_then(|s| s.SourceAppUserModelId().ok())
        .map(|s| s.to_string().trim().to_string());

    let mut best: Option<(
        (SessionCandidateRank, bool),
        GlobalSystemMediaTransportControlsSession,
        SmtcSnapshot,
        Option<IRandomAccessStreamReference>,
    )> = None;

    fn consider_session(
        best: &mut Option<(
            (SessionCandidateRank, bool),
            GlobalSystemMediaTransportControlsSession,
            SmtcSnapshot,
            Option<IRandomAccessStreamReference>,
        )>,
        session: GlobalSystemMediaTransportControlsSession,
        is_current: bool,
    ) {
        let (snap, thumb) = read_single_session_snapshot(&session);
        let score = score_session_candidate(snap.is_playing, &snap.title, is_current);
        let replace = match best.as_ref() {
            None => true,
            Some((best_score, _, _, _)) => score > *best_score,
        };
        if replace {
            *best = Some((score, session, snap, thumb));
        }
    }

    if let Some(cur) = cur_opt {
        consider_session(&mut best, cur, true);
        if let Some((score, _, _, _)) = best.as_ref() {
            if score.0 == SessionCandidateRank::PlayingWithTitle {
                return best.map(|(_, s, snap, thumb)| (s, snap, thumb));
            }
        }
    }

    if let Ok(list) = mgr.GetSessions() {
        if let Ok(size) = list.Size() {
            for i in 0..size {
                if let Ok(s) = list.GetAt(i) {
                    let s_app = s
                        .SourceAppUserModelId()
                        .ok()
                        .map(|id| id.to_string().trim().to_string());
                    let is_cur = cur_app.is_some() && s_app == cur_app;
                    consider_session(&mut best, s, is_cur);
                }
            }
        }
    }

    best.map(|(_, s, snap, thumb)| (s, snap, thumb))
}

fn pick_best_session(
    mgr: &GlobalSystemMediaTransportControlsSessionManager,
) -> Option<GlobalSystemMediaTransportControlsSession> {
    pick_best_session_with_data(mgr).map(|(s, _, _)| s)
}

fn read_thumbnail_stream_bytes(thumb_ref: &IRandomAccessStreamReference) -> Option<Vec<u8>> {
    let stream = thumb_ref.OpenReadAsync().ok()?.join().ok()?;
    let reported_size = stream.Size().ok().unwrap_or(0);
    if reported_size > MAX_ALBUM_ART_BYTES as u64 {
        return None;
    }

    let input: IInputStream = stream.cast().ok()?;
    let reader = DataReader::CreateDataReader(&input).ok()?;

    let initial_cap = if reported_size > 0 {
        (reported_size as usize).min(64 * 1024)
    } else {
        16 * 1024
    };
    let mut data = Vec::with_capacity(initial_cap);
    const CHUNK_BYTES: u32 = 64 * 1024;

    while data.len() < MAX_ALBUM_ART_BYTES {
        if !SMTC_ACTIVE.load(Ordering::Acquire) || SMTC_SUSPENDED.load(Ordering::Acquire) {
            let _ = reader.Close();
            return None;
        }
        let remain = (MAX_ALBUM_ART_BYTES - data.len()).min(CHUNK_BYTES as usize) as u32;
        let loaded = match reader.LoadAsync(remain).and_then(|op| op.join()) {
            Ok(n) => n as usize,
            Err(_) => {
                let _ = reader.Close();
                return None;
            }
        };
        if loaded == 0 {
            break;
        }
        let start = data.len();
        data.resize(start + loaded, 0);
        if reader.ReadBytes(&mut data[start..start + loaded]).is_err() {
            let _ = reader.Close();
            return None;
        }
    }

    // Reject oversized streams whose reported Size() was missing/underestimated
    if data.len() == MAX_ALBUM_ART_BYTES {
        let extra = reader
            .LoadAsync(1)
            .and_then(|op| op.join())
            .unwrap_or(0);
        if extra > 0 {
            let _ = reader.Close();
            return None;
        }
    }

    let _ = reader.Close();
    if data.is_empty() {
        None
    } else {
        Some(data)
    }
}

fn decode_wic_pbgra(
    encoded_bytes: &[u8],
    wic_factory: &mut Option<IWICImagingFactory>,
) -> Option<(u32, u32, Vec<u8>)> {
    if encoded_bytes.is_empty() || encoded_bytes.len() > MAX_ALBUM_ART_BYTES {
        return None;
    }

    if wic_factory.is_none() {
        let created: IWICImagingFactory =
            unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()? };
        *wic_factory = Some(created);
    }
    let factory = wic_factory.as_ref()?;

    let wic_stream: IWICStream = unsafe { factory.CreateStream().ok()? };
    unsafe {
        wic_stream.InitializeFromMemory(encoded_bytes).ok()?;
    }

    let decoder: IWICBitmapDecoder = unsafe {
        factory
            .CreateDecoderFromStream(
                &wic_stream,
                core::ptr::null(),
                WICDecodeMetadataCacheOnDemand,
            )
            .ok()?
    };

    let frame: IWICBitmapFrameDecode = unsafe { decoder.GetFrame(0).ok()? };
    let mut src_w = 0u32;
    let mut src_h = 0u32;
    unsafe {
        frame.GetSize(&mut src_w, &mut src_h).ok()?;
    }
    if src_w == 0 || src_h == 0 || src_w > MAX_WIC_DECODE_DIM || src_h > MAX_WIC_DECODE_DIM {
        return None;
    }
    let stride = src_w.checked_mul(4)?;
    let buf_len = (stride as usize).checked_mul(src_h as usize)?;
    if buf_len > MAX_WIC_DECODE_BYTES {
        return None;
    }

    let converter: IWICFormatConverter = unsafe { factory.CreateFormatConverter().ok()? };
    unsafe {
        converter
            .Initialize(
                &frame,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .ok()?;
    }

    let mut raw_pbgra = vec![0u8; buf_len];
    unsafe {
        converter
            .CopyPixels(core::ptr::null(), stride, &mut raw_pbgra)
            .ok()?;
    }

    center_crop_resize_pbgra(&raw_pbgra, src_w, src_h, MAX_ALBUM_ART_DIM)
}

const PLACEHOLDER_RECHECK_DELAYS_MS: [u64; 3] = [1200, 1600, 2000];

fn compute_thumb_sig(bytes: &[u8]) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0100_0000_01b3;
    let mut hash = FNV_OFFSET;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash ^= bytes.len() as u64;
    hash = hash.wrapping_mul(FNV_PRIME);
    hash
}

fn is_likely_monochrome_placeholder(pbgra: &[u8]) -> bool {
    let mut visible_pixels: u64 = 0;
    let mut low_sat_pixels: u64 = 0;
    let mut chroma_sum: u64 = 0;

    for px in pbgra.chunks_exact(4) {
        let a = px[3];
        if a < 24 {
            continue;
        }
        let a_u32 = u32::from(a);
        let half_a = a_u32 / 2;
        let b = ((u32::from(px[0].min(a)) * 255 + half_a) / a_u32).min(255);
        let g = ((u32::from(px[1].min(a)) * 255 + half_a) / a_u32).min(255);
        let r = ((u32::from(px[2].min(a)) * 255 + half_a) / a_u32).min(255);

        let chroma = r.max(g).max(b) - r.min(g).min(b);
        visible_pixels += 1;
        chroma_sum += u64::from(chroma);
        if chroma <= 18 {
            low_sat_pixels += 1;
        }
    }

    if visible_pixels == 0 {
        return true;
    }

    let mean_chroma = chroma_sum as f64 / visible_pixels as f64;
    let low_sat_ratio = low_sat_pixels as f64 / visible_pixels as f64;
    mean_chroma < 12.0 && low_sat_ratio >= 0.94
}

fn next_versioned_track_key(base_key: &str) -> String {
    let ver = ALBUM_ART_VERSION.fetch_add(1, Ordering::Relaxed) + 1;
    format!("{base_key}#v{ver}")
}

fn read_snapshot_and_thumbnail(
    mgr: &GlobalSystemMediaTransportControlsSessionManager,
) -> (SmtcSnapshot, Option<IRandomAccessStreamReference>) {
    let Some((_, snap, thumb)) = pick_best_session_with_data(mgr) else {
        return (SmtcSnapshot::default(), None);
    };
    (snap, thumb)
}

fn read_snapshot_from_manager(
    mgr: &GlobalSystemMediaTransportControlsSessionManager,
) -> SmtcSnapshot {
    read_snapshot_and_thumbnail(mgr).0
}

fn query_standalone_mta() -> Option<SmtcSnapshot> {
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = thread::Builder::new()
        .name("dp-core-smtc-q".into())
        .spawn(move || {
            let _com = MtaComGuard::enter();
            let res = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
                .ok()
                .and_then(|op| op.join().ok())
                .map(|mgr| read_snapshot_from_manager(&mgr));
            let _ = tx.send(res);
        });
    rx.recv_timeout(Duration::from_millis(2200)).ok().flatten()
}

pub fn smtc_is_available() -> bool {
    true
}

pub fn smtc_query_snapshot() -> Option<SmtcSnapshot> {
    if SMTC_ACTIVE.load(Ordering::Acquire) {
        if let Ok(g) = CACHED_SNAP.lock() {
            if let Some(ref snap) = *g {
                return Some(snap.clone());
            }
        }
    }
    let snap = query_standalone_mta()?;
    if let Ok(mut g) = CACHED_SNAP.lock() {
        *g = Some(snap.clone());
    }
    if build_track_key(&snap).is_none() {
        clear_cached_album_art();
    }
    Some(snap)
}

pub fn smtc_query_snapshot_raw() -> Option<DpSmtcSnapshot> {
    smtc_query_snapshot().map(|s| s.to_raw())
}

pub fn smtc_query_album_art() -> Option<SmtcAlbumArt> {
    CACHED_ALBUM_ART.lock().ok().and_then(|g| g.clone())
}

#[derive(Debug, Clone, Default)] 
struct ArtLoadState {
    track_key: Option<String>,
    thumb_sig: Option<u64>,
    is_placeholder: bool,
    recheck_count: u8,
    next_recheck_at: Option<Instant>,
}

impl ArtLoadState {
    fn reset(&mut self) {
        self.track_key = None;
        self.thumb_sig = None;
        self.is_placeholder = false;
        self.recheck_count = 0;
        self.next_recheck_at = None;
    }

    fn reset_for_track(&mut self, key: &str) {
        self.track_key = Some(key.to_string());
        self.thumb_sig = None;
        self.is_placeholder = false;
        self.recheck_count = 0;
        self.next_recheck_at = None;
    }

    fn is_recheck_due(&self, now: Instant) -> bool {
        self.is_placeholder && self.next_recheck_at.is_some_and(|at| now >= at)
    }

    fn schedule_next_recheck(&mut self, now: Instant) {
        if let Some(&delay_ms) = PLACEHOLDER_RECHECK_DELAYS_MS.get(self.recheck_count as usize) {
            self.recheck_count += 1;
            self.next_recheck_at = Some(now + Duration::from_millis(delay_ms));
        } else {
            self.next_recheck_at = None;
        }
    }

    fn watcher_wait_ms(&self, now: Instant, default_ms: u32) -> u32 {
        if !self.is_placeholder {
            return default_ms;
        }
        let Some(next_at) = self.next_recheck_at else {
            return default_ms;
        };
        let rem_ms = next_at
            .saturating_duration_since(now)
            .as_millis()
            .min(u128::from(default_ms)) as u32;
        rem_ms.clamp(50, default_ms)
    }
}

fn apply_decoded_art_for_state(
    art_state: &mut ArtLoadState,
    key: &str,
    encoded: &[u8],
    now: Instant,
    recheck_due: bool,
    decode_fn: impl FnOnce(&[u8]) -> Option<(u32, u32, Vec<u8>)>,
) -> Option<SmtcAlbumArt> {
    let sig = compute_thumb_sig(encoded);
    let same_track = art_state.track_key.as_deref() == Some(key);
    if same_track && art_state.thumb_sig == Some(sig) {
        if art_state.is_placeholder && recheck_due {
            art_state.schedule_next_recheck(now);
        }
        return None;
    }

    if !same_track {
        art_state.reset_for_track(key);
    }

    let decoded = decode_fn(encoded);
    art_state.thumb_sig = Some(sig);

    let Some((width, height, pbgra)) = decoded else {
        if art_state.is_placeholder && recheck_due {
            art_state.schedule_next_recheck(now);
        } else {
            art_state.is_placeholder = false;
            art_state.next_recheck_at = None;
        }
        return None;
    };

    let placeholder = is_likely_monochrome_placeholder(&pbgra);
    art_state.is_placeholder = placeholder;
    if placeholder {
        if recheck_due || art_state.next_recheck_at.is_none() {
            art_state.schedule_next_recheck(now);
        }
    } else {
        art_state.recheck_count = 0;
        art_state.next_recheck_at = None;
    }

    Some(SmtcAlbumArt {
        width,
        height,
        track_key: next_versioned_track_key(key),
        pbgra,
    })
}

fn sync_album_art_for_snapshot(
    snap: &SmtcSnapshot,
    thumb_ref: Option<&IRandomAccessStreamReference>,
    art_state: &mut ArtLoadState,
    wic_factory: &mut Option<IWICImagingFactory>,
    snap_changed: bool,
    media_props_changed: bool,
) {
    let Some(key) = build_track_key(snap) else {
        if art_state.track_key.is_some() {
            clear_cached_album_art();
            art_state.reset();
        }
        if snap_changed {
            notify_changed();
        }
        return;
    };

    let track_changed = art_state.track_key.as_deref() != Some(key.as_str());

    if track_changed {
        clear_cached_album_art();
        if snap_changed {
            notify_changed();
        }
    } else if snap_changed {
        notify_changed();
    }

    if SMTC_SUSPENDED.load(Ordering::Acquire) || !SMTC_ACTIVE.load(Ordering::Acquire) {
        if track_changed {
            art_state.reset_for_track(&key);
        }
        return;
    }

    let now = Instant::now();
    let recheck_due = !track_changed && art_state.is_recheck_due(now);
    let should_check_thumb =
        track_changed || art_state.thumb_sig.is_none() || media_props_changed || recheck_due;
    if !should_check_thumb {
        return;
    }

    let Some(thumb) = thumb_ref else {
        if track_changed {
            art_state.reset_for_track(&key);
        } else if art_state.is_placeholder && recheck_due {
            art_state.schedule_next_recheck(now);
        }
        return;
    };

    let Some(encoded) = read_thumbnail_stream_bytes(thumb) else {
        if track_changed {
            art_state.reset_for_track(&key);
        } else if art_state.is_placeholder && recheck_due {
            art_state.schedule_next_recheck(now);
        }
        return;
    };

    if let Some(art) = apply_decoded_art_for_state(
        art_state,
        &key,
        &encoded,
        now,
        recheck_due,
        |bytes| decode_wic_pbgra(bytes, wic_factory),
    ) {
        if SMTC_ACTIVE.load(Ordering::Acquire) && !SMTC_SUSPENDED.load(Ordering::Acquire) {
            set_cached_album_art(Some(art));
            notify_changed();
        }
    }
}

pub fn smtc_start_watcher(on_changed: Option<SmtcChangedCallback>) -> bool {
    let mut guard = match LIFECYCLE.lock() {
        Ok(g) => g,
        Err(_) => return false,
    };

    let cb_ptr = on_changed.map(|f| f as usize).unwrap_or(0);
    if SMTC_ACTIVE.load(Ordering::Acquire) && guard.thread.is_some() {
        ON_CHANGED_FN.store(cb_ptr, Ordering::Release);
        return true;
    }

    // CRITICAL: stop_locked zeroes ON_CHANGED_FN, so ALWAYS stop first
    // and publish the new callback AFTER cleanup!
    stop_locked(&mut guard);
    ON_CHANGED_FN.store(cb_ptr, Ordering::Release);

    let Ok(stop_ev) = (unsafe { CreateEventW(None, true, false, PCWSTR::null()) }) else {
        return false;
    };
    let Ok(wake_ev) = (unsafe { CreateEventW(None, false, false, PCWSTR::null()) }) else {
        unsafe {
            let _ = CloseHandle(stop_ev);
        }
        return false;
    };
    let Ok(ready_ev) = (unsafe { CreateEventW(None, true, false, PCWSTR::null()) }) else {
        unsafe {
            let _ = CloseHandle(stop_ev);
            let _ = CloseHandle(wake_ev);
        }
        return false;
    };

    let stop_raw = stop_ev.0 as usize;
    let wake_raw = wake_ev.0 as usize;
    let ready_raw = ready_ev.0 as usize;
    WAKE_EVENT_GLOBAL.store(wake_raw, Ordering::Release);

    let join = thread::Builder::new()
        .name("dp-core-smtc-watch".into())
        .spawn(move || {
            let _com = MtaComGuard::enter();
            let stop_h = HANDLE(stop_raw as *mut c_void);
            let wake_h = HANDLE(wake_raw as *mut c_void);
            let ready_h = HANDLE(ready_raw as *mut c_void);

            let Ok(mgr) = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
                .and_then(|op| op.join())
            else {
                SMTC_ACTIVE.store(false, Ordering::Release);
                unsafe {
                    let _ = SetEvent(ready_h);
                }
                return;
            };

            let need_rebind = std::sync::Arc::new(AtomicBool::new(true));
            let media_props_dirty = std::sync::Arc::new(AtomicBool::new(true));
            let rebind_cur = std::sync::Arc::clone(&need_rebind);
            let _tok_cur = mgr.CurrentSessionChanged(&TypedEventHandler::<
                GlobalSystemMediaTransportControlsSessionManager,
                CurrentSessionChangedEventArgs,
            >::new(move |_, _| {
                rebind_cur.store(true, Ordering::Release);
                unsafe {
                    let _ = SetEvent(HANDLE(wake_raw as *mut c_void));
                }
                Ok(())
            }));

            let rebind_sess = std::sync::Arc::clone(&need_rebind);
            let _tok_sess = mgr.SessionsChanged(&TypedEventHandler::<
                GlobalSystemMediaTransportControlsSessionManager,
                SessionsChangedEventArgs,
            >::new(move |_, _| {
                rebind_sess.store(true, Ordering::Release);
                unsafe {
                    let _ = SetEvent(HANDLE(wake_raw as *mut c_void));
                }
                Ok(())
            }));

            let (mut last_snap, initial_thumb) = read_snapshot_and_thumbnail(&mgr);
            if let Ok(mut g) = CACHED_SNAP.lock() {
                *g = Some(last_snap.clone());
            }
            if build_track_key(&last_snap).is_none() {
                clear_cached_album_art();
            }

            SMTC_ACTIVE.store(true, Ordering::Release);
            unsafe {
                let _ = SetEvent(ready_h);
            }

            let mut wic_factory: Option<IWICImagingFactory> = None;
            let mut art_state = ArtLoadState::default();
            sync_album_art_for_snapshot(
                &last_snap,
                initial_thumb.as_ref(),
                &mut art_state,
                &mut wic_factory,
                false,
                true,
            );
            media_props_dirty.store(false, Ordering::Release);
            drop(initial_thumb);

            let mut bound_session: Option<GlobalSystemMediaTransportControlsSession> = None;
            let mut tok_media = None;
            let mut tok_playback = None;

            let handles = [stop_h, wake_h];
            loop {
                if need_rebind.swap(false, Ordering::AcqRel) {
                    if let Some(prev) = bound_session.take() {
                        if let Some(t) = tok_media.take() {
                            let _ = prev.RemoveMediaPropertiesChanged(t);
                        }
                        if let Some(t) = tok_playback.take() {
                            let _ = prev.RemovePlaybackInfoChanged(t);
                        }
                    }
                    if let Some(s) = pick_best_session(&mgr) {
                        let media_dirty_cb = std::sync::Arc::clone(&media_props_dirty);
                        tok_media = s
                            .MediaPropertiesChanged(&TypedEventHandler::<
                                GlobalSystemMediaTransportControlsSession,
                                MediaPropertiesChangedEventArgs,
                            >::new(move |_, _| {
                                media_dirty_cb.store(true, Ordering::Release);
                                unsafe {
                                    let _ = SetEvent(HANDLE(wake_raw as *mut c_void));
                                }
                                Ok(())
                            }))
                            .ok();
                        tok_playback = s
                            .PlaybackInfoChanged(&TypedEventHandler::<
                                GlobalSystemMediaTransportControlsSession,
                                PlaybackInfoChangedEventArgs,
                            >::new(move |_, _| {
                                unsafe {
                                    let _ = SetEvent(HANDLE(wake_raw as *mut c_void));
                                }
                                Ok(())
                            }))
                            .ok();
                        bound_session = Some(s);
                    }
                }

                let wait_ms = if SMTC_SUSPENDED.load(Ordering::Acquire) {
                    windows::Win32::System::Threading::INFINITE
                } else {
                    art_state.watcher_wait_ms(Instant::now(), 1500)
                };
                let wr = unsafe { WaitForMultipleObjects(&handles, false, wait_ms) };
                if wr == WAIT_OBJECT_0 || !SMTC_ACTIVE.load(Ordering::Acquire) {
                    break;
                }
                if SMTC_SUSPENDED.load(Ordering::Acquire) {
                    continue;
                }

                let media_props_changed = media_props_dirty.swap(false, Ordering::AcqRel);
                let (cur, cur_thumb) = read_snapshot_and_thumbnail(&mgr);
                if cur.source_app != last_snap.source_app {
                    need_rebind.store(true, Ordering::Release);
                }
                let snap_changed = cur != last_snap;
                if snap_changed {
                    last_snap = cur.clone();
                    if let Ok(mut g) = CACHED_SNAP.lock() {
                        *g = Some(cur.clone());
                    }
                }
                sync_album_art_for_snapshot(
                    &cur,
                    cur_thumb.as_ref(),
                    &mut art_state,
                    &mut wic_factory,
                    snap_changed,
                    media_props_changed,
                );
            }

            drop(wic_factory);
            if let Some(prev) = bound_session.take() {
                if let Some(t) = tok_media.take() {
                    let _ = prev.RemoveMediaPropertiesChanged(t);
                }
                if let Some(t) = tok_playback.take() {
                    let _ = prev.RemovePlaybackInfoChanged(t);
                }
            }
            if let Ok(t) = _tok_cur {
                let _ = mgr.RemoveCurrentSessionChanged(t);
            }
            if let Ok(t) = _tok_sess {
                let _ = mgr.RemoveSessionsChanged(t);
            }
            SMTC_ACTIVE.store(false, Ordering::Release);
        });

    let Ok(handle) = join else {
        WAKE_EVENT_GLOBAL.store(0, Ordering::Release);
        unsafe {
            let _ = CloseHandle(stop_ev);
            let _ = CloseHandle(wake_ev);
            let _ = CloseHandle(ready_ev);
        }
        return false;
    };

    unsafe {
        WaitForSingleObject(ready_ev, 2500);
        let _ = CloseHandle(ready_ev);
    }

    guard.thread = Some(handle);
    guard.stop_event = stop_raw;
    guard.wake_event = wake_raw;

    if !SMTC_ACTIVE.load(Ordering::Acquire) {
        stop_locked(&mut guard);
        return false;
    }
    true
}

fn stop_locked(guard: &mut SmtcLifecycle) {
    ON_CHANGED_FN.store(0, Ordering::Release);
    SMTC_ACTIVE.store(false, Ordering::Release);
    WAKE_EVENT_GLOBAL.store(0, Ordering::Release);

    if guard.stop_event != 0 {
        unsafe {
            let _ = SetEvent(HANDLE(guard.stop_event as *mut c_void));
        }
    }
    if let Some(t) = guard.thread.take() {
        let _ = t.join();
    }
    if guard.stop_event != 0 {
        unsafe {
            let _ = CloseHandle(HANDLE(guard.stop_event as *mut c_void));
        }
        guard.stop_event = 0;
    }
    if guard.wake_event != 0 {
        unsafe {
            let _ = CloseHandle(HANDLE(guard.wake_event as *mut c_void));
        }
        guard.wake_event = 0;
    }
    clear_cached_album_art();
}

pub fn smtc_stop_watcher() {
    if let Ok(mut guard) = LIFECYCLE.lock() {
        stop_locked(&mut guard);
    }
}

pub fn smtc_set_suspended(suspended: bool) {
    let prev = SMTC_SUSPENDED.swap(suspended, Ordering::AcqRel);
    if prev && !suspended && SMTC_ACTIVE.load(Ordering::Acquire) {
        let wake = WAKE_EVENT_GLOBAL.load(Ordering::Acquire);
        if wake != 0 {
            unsafe {
                let _ = SetEvent(HANDLE(wake as *mut c_void));
            }
        }
    }
}

fn signal_watcher_wake() {
    if SMTC_ACTIVE.load(Ordering::Acquire) {
        let wake = WAKE_EVENT_GLOBAL.load(Ordering::Acquire);
        if wake != 0 {
            unsafe {
                let _ = SetEvent(HANDLE(wake as *mut c_void));
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WinRtCommandOutcome {
    Handled,
    TimedOut,
    FallbackNeeded,
}

fn command_to_media_vk(command: i32) -> Option<u8> {
    match command {
        SMTC_CMD_PLAY_PAUSE => Some(VK_MEDIA_PLAY_PAUSE.0 as u8),
        SMTC_CMD_NEXT => Some(VK_MEDIA_NEXT_TRACK.0 as u8),
        SMTC_CMD_PREV => Some(VK_MEDIA_PREV_TRACK.0 as u8),
        _ => None,
    }
}

fn pick_session_for_command(
    mgr: &GlobalSystemMediaTransportControlsSessionManager,
) -> Option<GlobalSystemMediaTransportControlsSession> {
    let cached_app = CACHED_SNAP
        .lock()
        .ok()
        .and_then(|g| g.as_ref().filter(|s| s.has_session).map(|s| s.source_app.clone()))
        .filter(|app| !app.is_empty());

    if let Some(ref target_app) = cached_app {
        if let Ok(cur) = mgr.GetCurrentSession() {
            let cur_app = cur
                .SourceAppUserModelId()
                .ok()
                .map(|s| s.to_string().trim().to_string());
            if cur_app.as_deref() == Some(target_app.as_str()) {
                return Some(cur);
            }
        }
        if let Ok(list) = mgr.GetSessions() {
            if let Ok(size) = list.Size() {
                for i in 0..size {
                    if let Ok(s) = list.GetAt(i) {
                        let s_app = s
                            .SourceAppUserModelId()
                            .ok()
                            .map(|id| id.to_string().trim().to_string());
                        if s_app.as_deref() == Some(target_app.as_str()) {
                            return Some(s);
                        }
                    }
                }
            }
        }
    }

    pick_best_session(mgr)
}

fn execute_winrt_session_command(
    mgr: &GlobalSystemMediaTransportControlsSessionManager,
    command: i32,
) -> WinRtCommandOutcome {
    let Some(session) = pick_session_for_command(mgr) else {
        return WinRtCommandOutcome::FallbackNeeded;
    };

    let op = match command {
        SMTC_CMD_PLAY_PAUSE => {
            let info = session.GetPlaybackInfo().ok();
            let status = info.as_ref().and_then(|pi| pi.PlaybackStatus().ok());
            let controls = info.as_ref().and_then(|pi| pi.Controls().ok());
            let can_pause = controls
                .as_ref()
                .and_then(|c| c.IsPauseEnabled().ok())
                .unwrap_or(false);
            let can_play = controls
                .as_ref()
                .and_then(|c| c.IsPlayEnabled().ok())
                .unwrap_or(false);

            if status == Some(GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing)
                && can_pause
            {
                session.TryPauseAsync().ok()
            } else if status
                != Some(GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing)
                && can_play
            {
                session.TryPlayAsync().ok()
            } else {
                session.TryTogglePlayPauseAsync().ok()
            }
        }
        SMTC_CMD_NEXT => session.TrySkipNextAsync().ok(),
        SMTC_CMD_PREV => session.TrySkipPreviousAsync().ok(),
        _ => return WinRtCommandOutcome::Handled,
    };

    let Some(op) = op else {
        return WinRtCommandOutcome::FallbackNeeded;
    };

    let deadline = Instant::now() + Duration::from_millis(900);
    loop {
        match op.Status().map(|s| s.0) {
            Ok(1) => {
                return match op.GetResults() {
                    Ok(true) => WinRtCommandOutcome::Handled,
                    _ => WinRtCommandOutcome::FallbackNeeded,
                };
            }
            Ok(0) => {
                if Instant::now() >= deadline {
                    let _ = op.Cancel();
                    return WinRtCommandOutcome::TimedOut;
                }
                thread::sleep(Duration::from_millis(6));
            }
            _ => return WinRtCommandOutcome::FallbackNeeded,
        }
    }
}

fn dispatch_media_command_on_worker(
    mgr_cache: &mut Option<GlobalSystemMediaTransportControlsSessionManager>,
    command: i32,
) {
    let Some(vk) = command_to_media_vk(command) else {
        return;
    };

    if mgr_cache.is_none() {
        *mgr_cache = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
            .ok()
            .and_then(|op| op.join().ok());
    }

    let outcome = match mgr_cache.as_ref() {
        Some(mgr) => execute_winrt_session_command(mgr, command),
        None => WinRtCommandOutcome::FallbackNeeded,
    };

    if outcome == WinRtCommandOutcome::FallbackNeeded {
        unsafe {
            keybd_event(vk, 0, Default::default(), 0);
            keybd_event(vk, 0, KEYEVENTF_KEYUP, 0);
        }
    }

    signal_watcher_wake();
}

fn smtc_command_sender() -> &'static mpsc::Sender<i32> {
    SMTC_CMD_TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<i32>();
        let _ = thread::Builder::new()
            .name("dp-core-smtc-cmd".into())
            .spawn(move || {
                let _com = MtaComGuard::enter();
                let mut mgr_cache: Option<GlobalSystemMediaTransportControlsSessionManager> = None;
                let mut pending_wakeups: [Option<Instant>; 2] = [None, None];

                loop {
                    let next_wakeup = pending_wakeups.iter().flatten().copied().min();
                    let recv_res = match next_wakeup {
                        Some(deadline) => {
                            let wait = deadline.saturating_duration_since(Instant::now());
                            match rx.recv_timeout(wait) {
                                Ok(cmd) => Some(cmd),
                                Err(mpsc::RecvTimeoutError::Timeout) => {
                                    let now = Instant::now();
                                    let mut fired = false;
                                    for slot in &mut pending_wakeups {
                                        if slot.is_some_and(|at| now >= at) {
                                            *slot = None;
                                            fired = true;
                                        }
                                    }
                                    if fired {
                                        signal_watcher_wake();
                                        notify_changed();
                                    }
                                    continue;
                                }
                                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                            }
                        }
                        None => rx.recv().ok(),
                    };

                    let Some(command) = recv_res else {
                        break;
                    };

                    dispatch_media_command_on_worker(&mut mgr_cache, command);
                    let done_at = Instant::now();
                    pending_wakeups = [
                        Some(done_at + Duration::from_millis(120)),
                        Some(done_at + Duration::from_millis(450)),
                    ];
                }
            });
        tx
    })
}

pub fn smtc_send_command(command: i32) -> bool {
    if command_to_media_vk(command).is_none() {
        return false;
    }
    smtc_command_sender().send(command).is_ok()
}

#[cfg(test)]
pub(crate) fn smtc_has_callback_for_test() -> bool {
    ON_CHANGED_FN.load(Ordering::Acquire) != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn track_key_clears_when_no_media_or_all_empty() {
        let no_session = SmtcSnapshot {
            has_session: false,
            is_playing: false,
            title: "Song".into(),
            artist: "Artist".into(),
            source_app: "App".into(),
            ..Default::default()
        };
        assert_eq!(build_track_key(&no_session), None);

        let all_empty = SmtcSnapshot {
            has_session: true,
            is_playing: true,
            title: String::new(),
            artist: String::new(),
            source_app: String::new(),
            ..Default::default()
        };
        assert_eq!(build_track_key(&all_empty), None);

        let valid = SmtcSnapshot {
            has_session: true,
            is_playing: true,
            title: "Track A".into(),
            artist: "Singer B".into(),
            source_app: "Spotify.exe".into(),
            position_ms: 12_000,
            duration_ms: 210_000,
        };
        assert_eq!(
            build_track_key(&valid),
            Some("Spotify.exe|Track A|Singer B".to_string())
        );
    }

    #[test]
    fn pick_best_session_ranking_prefers_titled_playing_and_titled_paused_over_empty_browser() {
        let empty_cur = score_session_candidate(false, "", true);
        let empty_playing = score_session_candidate(true, "   ", true);
        let kugou_paused = score_session_candidate(false, "稻香", false);
        let qq_playing = score_session_candidate(true, "晴天", false);
        assert!(qq_playing > kugou_paused);
        assert!(kugou_paused > empty_playing);
        assert!(empty_playing > empty_cur);
    }

    #[test]
    fn center_crop_resize_wide_image_crops_center_and_caps_at_96() {
        // 200x100 image: left 50 cols blue, center 100 cols green, right 50 cols red
        let (w, h) = (200u32, 100u32);
        let mut src = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) * 4) as usize;
                let px = if x < 50 {
                    [255, 0, 0, 255] // B
                } else if x < 150 {
                    [0, 200, 0, 255] // G (center 100x100)
                } else {
                    [0, 0, 255, 255] // R
                };
                src[idx..idx + 4].copy_from_slice(&px);
            }
        }

        let (dw, dh, dst) = center_crop_resize_pbgra(&src, w, h, MAX_ALBUM_ART_DIM)
            .expect("valid wide image should crop & resize");
        assert_eq!((dw, dh), (96, 96));
        assert_eq!(dst.len(), 96 * 96 * 4);

        for chunk in dst.chunks_exact(4) {
            assert_eq!(chunk, &[0, 200, 0, 255], "center crop must exclude side stripes");
        }
    }

    #[test]
    fn center_crop_resize_tall_image_crops_center_without_upscaling() {
        // 60x140 image: top 40 rows red, center 60 rows blue, bottom 40 rows green
        let (w, h) = (60u32, 140u32);
        let mut src = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) * 4) as usize;
                let px = if y < 40 {
                    [0, 0, 220, 255]
                } else if y < 100 {
                    [180, 20, 10, 255]
                } else {
                    [0, 220, 0, 255]
                };
                src[idx..idx + 4].copy_from_slice(&px);
            }
        }

        let (dw, dh, dst) = center_crop_resize_pbgra(&src, w, h, MAX_ALBUM_ART_DIM)
            .expect("valid tall image should crop to 60x60");
        assert_eq!((dw, dh), (60, 60));
        for chunk in dst.chunks_exact(4) {
            assert_eq!(chunk, &[180, 20, 10, 255]);
        }
    }

    #[test]
    fn center_crop_resize_enforces_premultiplied_alpha_safety() {
        // 4x4 with mixed transparent, semi-transparent, and intentionally malformed (rgb > a) pixels
        let mut src = vec![0u8; 4 * 4 * 4];
        for y in 0..4u32 {
            for x in 0..4u32 {
                let idx = ((y * 4 + x) * 4) as usize;
                if (x + y) % 2 == 0 {
                    // Malformed channel > alpha: should be clamped safely
                    src[idx..idx + 4].copy_from_slice(&[250, 200, 180, 64]);
                } else {
                    // Fully transparent with stray color bytes
                    src[idx..idx + 4].copy_from_slice(&[100, 100, 100, 0]);
                }
            }
        }

        let (dw, dh, dst) = center_crop_resize_pbgra(&src, 4, 4, 2).expect("resize 4x4 -> 2x2");
        assert_eq!((dw, dh), (2, 2));
        for chunk in dst.chunks_exact(4) {
            let [b, g, r, a] = [chunk[0], chunk[1], chunk[2], chunk[3]];
            assert!(
                b <= a && g <= a && r <= a,
                "premultiplied alpha invariant violated: B={b}, G={g}, R={r}, A={a}"
            );
            // Average of a=64 and a=0 across 2x2 neighborhood should be ~32
            assert_eq!(a, 32);
            assert_eq!(b, 32);
            assert_eq!(g, 32);
            assert_eq!(r, 32);
        }
    }

    #[test]
    fn center_crop_resize_handles_empty_and_boundary_inputs() {
        assert!(center_crop_resize_pbgra(&[], 0, 0, 96).is_none());
        assert!(center_crop_resize_pbgra(&[0; 16], 0, 4, 96).is_none());
        assert!(center_crop_resize_pbgra(&[0; 16], 4, 0, 96).is_none());
        assert!(center_crop_resize_pbgra(&[0; 16], 2, 2, 0).is_none());
        // Truncated buffer
        assert!(center_crop_resize_pbgra(&[0; 12], 2, 2, 96).is_none());

        // 1x1 single-pixel image
        let (dw, dh, dst) =
            center_crop_resize_pbgra(&[10, 20, 30, 128], 1, 1, 96).expect("1x1 image");
        assert_eq!((dw, dh), (1, 1));
        assert_eq!(dst, vec![10, 20, 30, 128]);
    }

    #[test]
    fn wic_decode_rejects_empty_and_garbage_without_panic() {
        let _com = MtaComGuard::enter();
        let mut factory = None;
        assert!(decode_wic_pbgra(&[], &mut factory).is_none());
        assert!(decode_wic_pbgra(b"not-a-valid-image", &mut factory).is_none());
        drop(factory);
    }

    #[test]
    fn monochrome_placeholder_distinguishes_kugou_white_k_from_colorful_art() {
        // Transparent canvas with white/gray monochrome glyph (e.g. Kugou white K placeholder)
        let mut placeholder = vec![0u8; 16 * 16 * 4];
        for y in 0..16u32 {
            for x in 0..16u32 {
                let idx = ((y * 16 + x) * 4) as usize;
                if (4..12).contains(&x) && (3..13).contains(&y) {
                    // Semi-transparent & opaque white/light-gray premultiplied pixels
                    let a = if x == 4 { 128u8 } else { 255u8 };
                    let v = if x == 4 { 124u8 } else { 248u8 };
                    placeholder[idx..idx + 4].copy_from_slice(&[v, v, v, a]);
                } else {
                    placeholder[idx..idx + 4].copy_from_slice(&[0, 0, 0, 0]);
                }
            }
        }
        assert!(is_likely_monochrome_placeholder(&placeholder));

        // Colorful album cover
        let mut colorful = vec![0u8; 16 * 16 * 4];
        for y in 0..16u32 {
            for x in 0..16u32 {
                let idx = ((y * 16 + x) * 4) as usize;
                let px = if x < 8 {
                    [220, 90, 30, 255] // warm orange-blue
                } else {
                    [40, 180, 230, 255] // rich yellow/red
                };
                colorful[idx..idx + 4].copy_from_slice(&px);
            }
        }
        assert!(!is_likely_monochrome_placeholder(&colorful));
    }

    #[test]
    fn thumb_sig_and_same_track_redecode_bump_version_and_stop_placeholder_recheck() {
        let bytes_placeholder = b"fake-png-kugou-white-k";
        let bytes_real_cover = b"fake-jpg-real-colorful-album-cover";
        assert_ne!(
            compute_thumb_sig(bytes_placeholder),
            compute_thumb_sig(bytes_real_cover)
        );
        assert_eq!(
            compute_thumb_sig(bytes_placeholder),
            compute_thumb_sig(bytes_placeholder)
        );

        let mut state = ArtLoadState::default();
        let t0 = Instant::now();
        let key = "KuGou.exe|晴天|周杰伦";

        // 1) Initial decode produces monochrome placeholder -> version #vN and schedules recheck
        let art1 = apply_decoded_art_for_state(&mut state, key, bytes_placeholder, t0, false, |_| {
            Some((2, 2, vec![240, 240, 240, 255, 0, 0, 0, 0, 245, 245, 245, 255, 0, 0, 0, 0]))
        })
        .expect("initial placeholder art should publish");
        assert!(art1.track_key.starts_with("KuGou.exe|晴天|周杰伦#v"));
        assert!(state.is_placeholder);
        assert_eq!(state.recheck_count, 1);
        assert!(state.next_recheck_at.is_some());

        // 2) Recheck with identical bytes -> skips re-decode, advances recheck schedule
        let t1 = t0 + Duration::from_millis(1250);
        let art_same = apply_decoded_art_for_state(&mut state, key, bytes_placeholder, t1, true, |_| {
            panic!("identical thumb_sig should not re-decode")
        });
        assert!(art_same.is_none());
        assert_eq!(state.recheck_count, 2);
        assert!(state.next_recheck_at.is_some());

        // 3) Same track updates to real colorful cover -> re-decodes, bumps #v version, stops recheck
        let t2 = t1 + Duration::from_millis(1650);
        let art2 = apply_decoded_art_for_state(&mut state, key, bytes_real_cover, t2, true, |_| {
            Some((2, 2, vec![30, 80, 220, 255, 210, 60, 40, 255, 50, 200, 90, 255, 20, 120, 240, 255]))
        })
        .expect("updated colorful cover must re-decode and publish");
        assert!(art2.track_key.starts_with("KuGou.exe|晴天|周杰伦#v"));
        assert_ne!(art1.track_key, art2.track_key);
        assert!(!state.is_placeholder);
        assert_eq!(state.recheck_count, 0);
        assert!(state.next_recheck_at.is_none());
    }
}
