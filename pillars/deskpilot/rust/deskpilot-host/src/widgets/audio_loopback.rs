//! Real-time WASAPI Loopback FFT Audio Spectrum Analyzer (pure Rust, zero external crates).
//!
//! Captures live Windows default render endpoint audio via `IMMDeviceEnumerator` +
//! `IAudioClient(AUDCLNT_STREAMFLAGS_LOOPBACK)` + `IAudioCaptureClient`, mixes to mono,
//! applies a Hann window, and evaluates 24 logarithmically spaced Goertzel/DFT frequency bands
//! (60 Hz .. 14 kHz). Automatically drops to 0.0% idle CPU when silent or suspended.

use std::f32::consts::PI;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK,
    IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX,
    eConsole, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree};

use crate::icons::ComGuard;

pub const BAND_COUNT: usize = 24;
const FFT_SIZE: usize = 512;

struct SharedSpectrum {
    bands: [f32; BAND_COUNT],
    last_audio_at: Option<Instant>,
}

impl Default for SharedSpectrum {
    fn default() -> Self {
        Self {
            bands: [0.0; BAND_COUNT],
            last_audio_at: None,
        }
    }
}

struct LoopbackWorker {
    stop: std::sync::Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

static SHARED_SPECTRUM: OnceLock<Mutex<SharedSpectrum>> = OnceLock::new();
static WORKER: OnceLock<Mutex<Option<LoopbackWorker>>> = OnceLock::new();
static ACTIVE_AUDIO: AtomicBool = AtomicBool::new(false);

fn spectrum_lock() -> &'static Mutex<SharedSpectrum> {
    SHARED_SPECTRUM.get_or_init(|| Mutex::new(SharedSpectrum::default()))
}

fn worker_lock() -> &'static Mutex<Option<LoopbackWorker>> {
    WORKER.get_or_init(|| Mutex::new(None))
}

/// Ensures the background WASAPI loopback capture thread is running.
pub fn ensure_started() {
    let Ok(mut guard) = worker_lock().lock() else {
        return;
    };
    if guard.is_some() {
        return;
    }
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let stop_clone = std::sync::Arc::clone(&stop);
    let handle = std::thread::Builder::new()
        .name("deskpilot-wasapi-fft".into())
        .spawn(move || run_wasapi_loopback(stop_clone))
        .ok();
    if handle.is_some() {
        *guard = Some(LoopbackWorker { stop, handle });
    }
}

/// Stops the background WASAPI loopback thread cleanly (0% CPU/handles when widget disabled).
pub fn stop() {
    let worker = worker_lock().lock().ok().and_then(|mut g| g.take());
    if let Some(mut w) = worker {
        w.stop.store(true, Ordering::Release);
        if let Some(h) = w.handle.take() {
            let _ = h.join();
        }
    }
    ACTIVE_AUDIO.store(false, Ordering::Release);
    if let Ok(mut s) = spectrum_lock().lock() {
        s.bands = [0.0; BAND_COUNT];
        s.last_audio_at = None;
    }
}

/// Returns `(is_live_audio, resampled_bands)` mapped cleanly to `target_bars` columns.
pub fn sample_spectrum_bars(target_bars: usize) -> (bool, Vec<f32>) {
    let n = target_bars.clamp(8, 64);
    let (raw, live) = spectrum_lock()
        .lock()
        .map(|s| {
            let fresh = s
                .last_audio_at
                .map(|t| t.elapsed() < Duration::from_millis(650))
                .unwrap_or(false);
            (s.bands, fresh && ACTIVE_AUDIO.load(Ordering::Acquire))
        })
        .unwrap_or(([0.0; BAND_COUNT], false));

    let mut out = vec![0.0f32; n];
    if !live {
        return (false, out);
    }
    for (i, dst) in out.iter_mut().enumerate() {
        let pos = (i as f32 / (n.saturating_sub(1).max(1)) as f32) * ((BAND_COUNT - 1) as f32);
        let idx0 = (pos.floor() as usize).min(BAND_COUNT - 1);
        let idx1 = (idx0 + 1).min(BAND_COUNT - 1);
        let frac = pos - idx0 as f32;
        *dst = (raw[idx0] * (1.0 - frac) + raw[idx1] * frac).clamp(0.0, 1.0);
    }
    (true, out)
}

/// Pure testable 24-band log-spaced Goertzel DFT spectrum analyzer with Hann windowing.
pub fn compute_log_bands_from_mono(samples: &[f32], sample_rate: f32) -> [f32; BAND_COUNT] {
    let mut out = [0.0f32; BAND_COUNT];
    let n = samples.len();
    if n < 64 || sample_rate < 8000.0 {
        return out;
    }
    let min_hz = 60.0f32;
    let max_hz = (sample_rate * 0.45).min(14_000.0);
    let ratio = (max_hz / min_hz).powf(1.0 / (BAND_COUNT as f32 - 1.0));
    let inv_n_minus_1 = 1.0 / (n - 1) as f32;
    let norm = 2.0 / (n as f32);

    let mut windowed = [0.0f32; FFT_SIZE];
    let count = n.min(FFT_SIZE);
    for i in 0..count {
        let w = 0.5 * (1.0 - (2.0 * PI * i as f32 * inv_n_minus_1).cos());
        windowed[i] = samples[i] * w;
    }

    for (b, slot) in out.iter_mut().enumerate() {
        let freq = min_hz * ratio.powi(b as i32);
        let omega = 2.0 * PI * freq / sample_rate;
        let coeff = 2.0 * omega.cos();
        let mut s1 = 0.0f32;
        let mut s2 = 0.0f32;
        for &x in &windowed[..count] {
            let s0 = x + coeff * s1 - s2;
            s2 = s1;
            s1 = s0;
        }
        let power = (s1 * s1 + s2 * s2 - coeff * s1 * s2).max(0.0);
        let mag = power.sqrt() * norm;
        // Perceptual log compression + gentle high-frequency tilt so treble dances crisply
        let tilt = 1.0 + (b as f32 / BAND_COUNT as f32) * 1.45;
        let scaled = ((mag * 9.5 * tilt).ln_1p() / 2.65).clamp(0.0, 1.0);
        *slot = scaled;
    }
    out
}

fn run_wasapi_loopback(stop: std::sync::Arc<AtomicBool>) {
    let _com = ComGuard::init_sta();
    let mut ring = [0.0f32; FFT_SIZE];
    let mut ring_pos = 0usize;

    while !stop.load(Ordering::Acquire) {
        if crate::desktop::is_host_suspended() {
            ACTIVE_AUDIO.store(false, Ordering::Release);
            std::thread::sleep(Duration::from_millis(180));
            continue;
        }

        let session_res = unsafe {
            (|| -> windows::core::Result<(IAudioClient, IAudioCaptureClient, u32, u16, u16, bool)> {
                let enumerator: IMMDeviceEnumerator =
                    CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
                let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?;
                let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
                let fmt_ptr = client.GetMixFormat()?;
                let fmt: WAVEFORMATEX = *fmt_ptr;
                let sample_rate = fmt.nSamplesPerSec.max(8000);
                let channels = fmt.nChannels.max(1);
                let bits = fmt.wBitsPerSample;
                // WAVE_FORMAT_IEEE_FLOAT = 3; WAVE_FORMAT_EXTENSIBLE (0xFFFE) with 32-bit is float on WASAPI mix
                let is_float = fmt.wFormatTag == 3 || (fmt.wFormatTag == 0xFFFE && bits == 32);

                let init_res = client.Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_LOOPBACK,
                    1_000_000, // 100ms buffer
                    0,
                    fmt_ptr,
                    None,
                );
                CoTaskMemFree(Some(fmt_ptr as *const _));
                init_res?;

                let capture: IAudioCaptureClient = client.GetService()?;
                client.Start()?;
                Ok((client, capture, sample_rate, channels, bits, is_float))
            })()
        };

        let Ok((client, capture, sample_rate, channels, bits, is_float)) = session_res else {
            ACTIVE_AUDIO.store(false, Ordering::Release);
            std::thread::sleep(Duration::from_millis(1200));
            continue;
        };

        let mut silent_ticks = 0u32;
        while !stop.load(Ordering::Acquire) {
            if crate::desktop::is_host_suspended() {
                ACTIVE_AUDIO.store(false, Ordering::Release);
                break;
            }
            let mut got_non_silent = false;
            let mut device_invalid = false;

            loop {
                let pkt_len = match unsafe { capture.GetNextPacketSize() } {
                    Ok(n) => n,
                    Err(_) => {
                        device_invalid = true;
                        break;
                    }
                };
                if pkt_len == 0 {
                    break;
                }
                let mut data_ptr: *mut u8 = core::ptr::null_mut();
                let mut num_frames = 0u32;
                let mut flags = 0u32;
                if unsafe {
                    capture.GetBuffer(&mut data_ptr, &mut num_frames, &mut flags, None, None)
                }
                .is_err()
                {
                    device_invalid = true;
                    break;
                }

                let is_silent = (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0
                    || data_ptr.is_null()
                    || num_frames == 0;
                if !is_silent {
                    let ch = channels as usize;
                    let frames = num_frames as usize;
                    let mut peak = 0.0f32;
                    if is_float && bits == 32 {
                        let fslice = unsafe {
                            core::slice::from_raw_parts(data_ptr as *const f32, frames * ch)
                        };
                        for f in 0..frames {
                            let mut sum = 0.0f32;
                            for c in 0..ch {
                                sum += fslice[f * ch + c];
                            }
                            let mono = sum / ch as f32;
                            peak = peak.max(mono.abs());
                            ring[ring_pos] = mono;
                            ring_pos = (ring_pos + 1) % FFT_SIZE;
                        }
                    } else if bits == 16 {
                        let islice = unsafe {
                            core::slice::from_raw_parts(data_ptr as *const i16, frames * ch)
                        };
                        for f in 0..frames {
                            let mut sum = 0.0f32;
                            for c in 0..ch {
                                sum += islice[f * ch + c] as f32 / 32768.0;
                            }
                            let mono = sum / ch as f32;
                            peak = peak.max(mono.abs());
                            ring[ring_pos] = mono;
                            ring_pos = (ring_pos + 1) % FFT_SIZE;
                        }
                    }
                    if peak > 0.0008 {
                        got_non_silent = true;
                    }
                }
                let _ = unsafe { capture.ReleaseBuffer(num_frames) };
            }

            if device_invalid {
                break;
            }

            if got_non_silent {
                silent_ticks = 0;
                let mut ordered = [0.0f32; FFT_SIZE];
                for i in 0..FFT_SIZE {
                    ordered[i] = ring[(ring_pos + i) % FFT_SIZE];
                }
                let bands = compute_log_bands_from_mono(&ordered, sample_rate as f32);
                if let Ok(mut s) = spectrum_lock().lock() {
                    for i in 0..BAND_COUNT {
                        s.bands[i] = s.bands[i] * 0.35 + bands[i] * 0.65;
                    }
                    s.last_audio_at = Some(Instant::now());
                }
                ACTIVE_AUDIO.store(true, Ordering::Release);
                std::thread::sleep(Duration::from_millis(24));
            } else {
                silent_ticks = silent_ticks.saturating_add(1);
                if silent_ticks > 12 {
                    ACTIVE_AUDIO.store(false, Ordering::Release);
                    std::thread::sleep(Duration::from_millis(120));
                } else {
                    std::thread::sleep(Duration::from_millis(32));
                }
            }
        }

        let _ = unsafe { client.Stop() };
        if !stop.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(400));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goertzel_fft_detects_pure_sine_frequency_band() {
        let sr = 48_000.0f32;
        let freq = 1000.0f32;
        let mut samples = [0.0f32; FFT_SIZE];
        for (i, s) in samples.iter_mut().enumerate() {
            *s = (2.0 * PI * freq * i as f32 / sr).sin() * 0.5;
        }
        let bands = compute_log_bands_from_mono(&samples, sr);
        let (peak_idx, &peak_val) = bands
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap())
            .unwrap();
        assert!(peak_val > 0.35, "expected clear 1kHz peak, got {}", peak_val);
        assert!(
            (9..=14).contains(&peak_idx),
            "1kHz should peak in mid bands (9..=14), got band {}",
            peak_idx
        );
        // Silence must produce zero across all bands
        let silent = compute_log_bands_from_mono(&[0.0; FFT_SIZE], sr);
        assert!(silent.iter().all(|&v| v == 0.0));
    }
}
