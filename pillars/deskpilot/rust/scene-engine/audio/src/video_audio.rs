//! Looping Windows Media Foundation audio stream player for standalone video wallpapers.
//!
//! Uses `IMFSourceReader` (`MFCreateSourceReaderFromURL`) configured to `MFAudioFormat_Float`
//! on `MF_SOURCE_READER_FIRST_AUDIO_STREAM`, feeding bounded PCM chunks into `rodio::Player`.
//! If the video has no audio track or audio output is unavailable, it degrades silently.

use std::ffi::OsStr;
use std::num::NonZero;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rodio::buffer::SamplesBuffer;
use rodio::{DeviceSinkBuilder, MixerDeviceSink, Player};
use windows::Win32::Media::MediaFoundation::{
    IMFMediaType, IMFSourceReader, MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_NUM_CHANNELS,
    MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
    MF_SOURCE_READER_FIRST_AUDIO_STREAM, MF_SOURCE_READERF_ENDOFSTREAM, MF_VERSION,
    MFAudioFormat_Float, MFCreateMediaType, MFCreateSourceReaderFromURL, MFMediaType_Audio,
    MFSTARTUP_LITE, MFShutdown, MFStartup,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::core::{GUID, PCWSTR};

struct MfComGuard {
    com_ok: bool,
    mf_ok: bool,
}

impl MfComGuard {
    fn init() -> Result<Self, String> {
        // SAFETY: Initializes COM on the audio decode worker thread.
        let com_ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
        // SAFETY: Initializes Media Foundation on this thread.
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) }
            .map_err(|e| format!("MFStartup failed: {e}"))?;
        Ok(Self {
            com_ok,
            mf_ok: true,
        })
    }
}

impl Drop for MfComGuard {
    fn drop(&mut self) {
        if self.mf_ok {
            // SAFETY: Paired with `MFStartup`.
            unsafe {
                let _ = MFShutdown();
            }
        }
        if self.com_ok {
            // SAFETY: Paired with `CoInitializeEx`.
            unsafe {
                CoUninitialize();
            }
        }
    }
}

/// Asynchronous Media Foundation audio player for standalone video files.
pub struct VideoFileAudioPlayer {
    _sink: Option<MixerDeviceSink>,
    player: Option<Arc<Player>>,
    paused_flag: Arc<AtomicBool>,
    stop_flag: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    volume: f32,
    muted: bool,
    paused: bool,
}

impl VideoFileAudioPlayer {
    /// Starts streaming the first audio track of `video_path` (no-op if silent/no audio track).
    #[must_use]
    pub fn start(video_path: &Path, volume: f32, muted: bool, start_paused: bool) -> Self {
        let vol = volume.clamp(0.0, 1.0);
        let paused_flag = Arc::new(AtomicBool::new(start_paused || muted || vol <= 0.001));
        let stop_flag = Arc::new(AtomicBool::new(false));

        let Ok(mut sink) = DeviceSinkBuilder::open_default_sink() else {
            return Self {
                _sink: None,
                player: None,
                paused_flag,
                stop_flag,
                worker: None,
                volume: vol,
                muted,
                paused: start_paused,
            };
        };
        sink.log_on_drop(false);
        let player = Arc::new(Player::connect_new(sink.mixer()));
        player.set_volume(if muted { 0.0 } else { vol });
        if start_paused {
            player.pause();
        }

        let path_owned = video_path.to_path_buf();
        let worker_player = Arc::clone(&player);
        let worker_paused = Arc::clone(&paused_flag);
        let worker_stop = Arc::clone(&stop_flag);
        let worker = thread::Builder::new()
            .name("dp-video-audio".to_string())
            .spawn(move || {
                run_audio_worker(&path_owned, worker_player, worker_paused, worker_stop);
            })
            .ok();

        Self {
            _sink: Some(sink),
            player: Some(player),
            paused_flag,
            stop_flag,
            worker,
            volume: vol,
            muted,
            paused: start_paused,
        }
    }

    /// Pauses or resumes audio playback.
    pub fn set_paused(&mut self, paused: bool) {
        if self.paused == paused {
            return;
        }
        self.paused = paused;
        self.sync_player_state();
    }

    /// Mutes or unmutes audio playback.
    pub fn set_muted(&mut self, muted: bool) {
        if self.muted == muted {
            return;
        }
        self.muted = muted;
        self.sync_player_state();
    }

    fn sync_player_state(&self) {
        let effectively_paused = self.paused || self.muted || self.volume <= 0.001;
        self.paused_flag
            .store(effectively_paused, Ordering::Release);
        if let Some(ref player) = self.player {
            player.set_volume(if self.muted { 0.0 } else { self.volume });
            if self.paused {
                player.pause();
            } else {
                player.play();
            }
        }
    }
}

impl Drop for VideoFileAudioPlayer {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(ref player) = self.player {
            player.stop();
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn open_mf_audio_reader(path: &Path) -> Result<(IMFSourceReader, u16, u32), String> {
    let wide: Vec<u16> = OsStr::new(path).encode_wide().chain(Some(0)).collect();
    // SAFETY: `wide` is a null-terminated UTF-16 file path.
    let reader = unsafe { MFCreateSourceReaderFromURL(PCWSTR(wide.as_ptr()), None) }
        .map_err(|e| format!("MFCreateSourceReaderFromURL(audio) failed: {e}"))?;

    let stream_idx = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
    // SAFETY: Creates uncompressed float PCM output type for MF audio decoder.
    let req_type: IMFMediaType =
        unsafe { MFCreateMediaType() }.map_err(|e| format!("MFCreateMediaType failed: {e}"))?;
    // SAFETY: Configures Audio / IEEE Float output media type.
    unsafe {
        req_type
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
            .map_err(|e| format!("SetGUID(MAJOR_TYPE) failed: {e}"))?;
        req_type
            .SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float)
            .map_err(|e| format!("SetGUID(SUBTYPE) failed: {e}"))?;
        reader
            .SetCurrentMediaType(stream_idx, None, &req_type)
            .map_err(|e| format!("SetCurrentMediaType(audio) failed: {e}"))?;
    }

    // SAFETY: Queries negotiated channels & sample rate from `IMFSourceReader`.
    let cur = unsafe { reader.GetCurrentMediaType(stream_idx) }
        .map_err(|e| format!("GetCurrentMediaType(audio) failed: {e}"))?;
    // SAFETY: Valid COM `IMFMediaType`.
    let channels = unsafe { cur.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS) }
        .unwrap_or(2)
        .clamp(1, 8) as u16;
    // SAFETY: Valid COM `IMFMediaType`.
    let sample_rate = unsafe { cur.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND) }
        .unwrap_or(44100)
        .clamp(8000, 192_000);
    // SAFETY: Valid COM `IMFMediaType`.
    let bits = unsafe { cur.GetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE) }.unwrap_or(32);
    if bits != 32 {
        return Err(format!("unexpected MF float PCM bit depth {bits}"));
    }

    Ok((reader, channels, sample_rate))
}

fn run_audio_worker(
    path: &Path,
    player: Arc<Player>,
    paused_flag: Arc<AtomicBool>,
    stop_flag: Arc<AtomicBool>,
) {
    let Ok(_guard) = MfComGuard::init() else {
        return;
    };
    let Ok((reader, channels, sample_rate)) = open_mf_audio_reader(path) else {
        return;
    };

    let stream_idx = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
    let Some(nz_channels) = NonZero::new(channels) else {
        return;
    };
    let Some(nz_rate) = NonZero::new(sample_rate) else {
        return;
    };

    while !stop_flag.load(Ordering::Acquire) {
        if paused_flag.load(Ordering::Acquire) || player.len() >= 6 {
            thread::sleep(Duration::from_millis(40));
            continue;
        }

        let mut flags = 0u32;
        let mut sample = None;
        // SAFETY: Synchronous audio `ReadSample` on this dedicated worker thread.
        let read_res = unsafe {
            reader.ReadSample(
                stream_idx,
                0,
                None,
                Some(&mut flags),
                None,
                Some(&mut sample),
            )
        };
        if read_res.is_err() {
            break;
        }
        if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
            let pos = PROPVARIANT::from(0i64);
            let guid_null = GUID::zeroed();
            // SAFETY: Rewinds audio reader to start for seamless looping.
            if unsafe { reader.SetCurrentPosition(&guid_null, &pos) }.is_err() {
                break;
            }
            continue;
        }
        let Some(s) = sample else {
            continue;
        };
        // SAFETY: Flattens decoded PCM buffer into contiguous bytes.
        let Ok(buf) = (unsafe { s.ConvertToContiguousBuffer() }) else {
            continue;
        };
        let mut ptr: *mut u8 = std::ptr::null_mut();
        let mut len_bytes = 0u32;
        // SAFETY: Locks buffer read-only; paired with `Unlock`.
        if unsafe { buf.Lock(&mut ptr, None, Some(&mut len_bytes)) }.is_err() || ptr.is_null() {
            continue;
        }
        let sample_count = (len_bytes as usize) / 4;
        let mut floats = Vec::with_capacity(sample_count);
        if sample_count > 0 {
            // SAFETY: `ptr` is valid for `len_bytes` bytes until `Unlock`.
            let raw = unsafe { std::slice::from_raw_parts(ptr, sample_count * 4) };
            for chunk in raw.chunks_exact(4) {
                floats.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
            }
        }
        // SAFETY: Releases the lock acquired above.
        unsafe {
            let _ = buf.Unlock();
        }
        if !floats.is_empty() {
            player.append(SamplesBuffer::new(nz_channels, nz_rate, floats));
        }
    }
}
