using System;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Media;
using System.Windows.Media.Imaging;
using System.Windows.Threading;
using Microsoft.Win32;


namespace DeskPilot
{
    /// <summary>
    /// Shared singleton GPU wallpaper texture hub across all desktop Liquid Glass surfaces:
    /// - Single crisp WriteableBitmap (s1) + single silky 1/4-res Gaussian-blurred WriteableBitmap (s2)
    /// - Zero managed LOH pipeline: C++ DeskPilot.NativeGlass.dll captures/decodes/blurs natively and writes directly into WriteableBitmap.BackBuffer
    /// - Static wallpaper stops polling after boot window (reacts immediately to SPI_SETDESKWALLPAPER &amp; ActiveDesktop transitions)
    /// - Releases native D3D11/WGC/DIB pipeline buffers after 5s of continuous occlusion or standby
    /// </summary>
    public static class SharedWallpaperTextureHub
    {
        public static event Action TextureUpdated;

        private static readonly object _sync = new object();
        private static Dispatcher _uiDispatcher;
        private static DispatcherTimer _liveTimer;
        private static DispatcherTimer _probeTimer;
        private static Timer _standbyReleaseTimer;
        private static Timer _staticPipelineReleaseTimer;
        private static int _consumers;
        private static bool _suspended;
        private static bool _liveMode;
        private static long _probeStartTicks;
        private static int _capturing;
        private static int _uiUploadPending;
        private static int _liveMissCount;

        private static WriteableBitmap _sharedBitmap;
        private static WriteableBitmap _sharedBlurBitmap;
        private static ImageBrush _sharedBrush;
        private static int _texPixelW;
        private static int _texPixelH;
        private static int _blurW;
        private static int _blurH;
        private static int _texOriginX;
        private static int _texOriginY;
        private static int _texCoverageW;
        private static int _texCoverageH;
        private static bool _isTestOverride;
        private static ulong _lastFrameSignature;
        private static int _lastSigW;
        private static int _lastSigH;
        private static int _lastSigOx;
        private static int _lastSigOy;
        private static int _lastSigCovW;
        private static int _lastSigCovH;
        private static int _unchangedStreak;
        private static int _liveTimerIntervalMs = 40;
        private static long _lastInteractionBurstTicks;
        private static int _skippedDirtyFrameCount;
        private static string _lastStaticKey;

        static SharedWallpaperTextureHub()
        {
            try
            {
                SystemEvents.UserPreferenceChanged += OnUserPreferenceChanged;
                DesktopResourceGovernor.ReleaseNativePipelinesRequested += OnGovernorReleaseNativePipelines;
            }
            catch (Exception diagEx) { DiagLog.Swallow("SharedWallpaperTextureHub.cctor", diagEx); }
        }

        private static void OnGovernorReleaseNativePipelines()
        {
            if (_isTestOverride) return;
            if (HasTexture)
            {
                Dispatcher disp = GetUiDispatcher();
                if (disp != null)
                {
                    disp.BeginInvoke(new Action(delegate
                    {
                        if (_probeTimer != null) _probeTimer.Stop();
                    }));
                }
            }
        }

        private static void OnUserPreferenceChanged(object sender, UserPreferenceChangedEventArgs e)
        {
            if (e != null && e.Category == UserPreferenceCategory.Desktop)
            {
                NotifyWallpaperChanged();
            }
        }

        internal static int SkippedDirtyFrameCount
        {
            get { return Thread.VolatileRead(ref _skippedDirtyFrameCount); }
        }

        public static bool HasTexture
        {
            get
            {
                lock (_sync)
                {
                    return _sharedBrush != null && _sharedBitmap != null && _texPixelW > 0 && _texPixelH > 0;
                }
            }
        }

        public static bool HasActiveConsumers
        {
            get { return Thread.VolatileRead(ref _consumers) > 0; }
        }

        public static ImageBrush SharedBrush
        {
            get { lock (_sync) { return _sharedBrush; } }
        }

        public static WriteableBitmap SharedBitmap
        {
            get { lock (_sync) { return _sharedBitmap; } }
        }

        public static WriteableBitmap SharedBlurBitmap
        {
            get { lock (_sync) { return _sharedBlurBitmap ?? _sharedBitmap; } }
        }

        public static void GetTextureGeometry(out int originX, out int originY, out int coverageW, out int coverageH, out int pixelW, out int pixelH)
        {
            lock (_sync)
            {
                originX = _texOriginX;
                originY = _texOriginY;
                coverageW = _texCoverageW;
                coverageH = _texCoverageH;
                pixelW = _texPixelW;
                pixelH = _texPixelH;
            }
        }

        public static void RegisterConsumer(Dispatcher dispatcher)
        {
            CancelStandbyReleaseTimer();
            CancelStaticPipelineReleaseTimer();
            int count = Interlocked.Increment(ref _consumers);
            if (dispatcher != null)
            {
                lock (_sync)
                {
                    if (_uiDispatcher == null) _uiDispatcher = dispatcher;
                }
            }
            if (count == 1 && !_isTestOverride)
            {
                StartBootProbeAndInitialRefresh();
            }
        }

        public static void UnregisterConsumer()
        {
            int count = Interlocked.Decrement(ref _consumers);
            if (count <= 0)
            {
                Interlocked.Exchange(ref _consumers, 0);
                CancelStaticPipelineReleaseTimer();
                StopTimersOnUi();
                lock (_sync)
                {
                    if (!_isTestOverride)
                    {
                        _sharedBrush = null;
                        _sharedBitmap = null;
                        _sharedBlurBitmap = null;
                        _texPixelW = 0;
                        _texPixelH = 0;
                        _blurW = 0;
                        _blurH = 0;
                        _liveMode = false;
                        _lastFrameSignature = 0;
                        _lastSigW = 0;
                        _unchangedStreak = 0;
                        _lastStaticKey = null;
                    }
                }
                if (!_isTestOverride)
                {
                    NativeGlassInterop.ReleaseCapturePipeline();
                }
            }
        }

        public static void SetSuspended(bool suspended)
        {
            if (_suspended == suspended) return;
            _suspended = suspended;
            if (_isTestOverride) return;

            if (suspended)
            {
                StopTimersOnUi();
                ArmStandbyReleaseTimer();
            }
            else
            {
                CancelStandbyReleaseTimer();
                if (Thread.VolatileRead(ref _consumers) > 0)
                {
                    NotifyDesktopBecameActive();
                }
            }
        }

        /// <summary>
        /// Triggers an immediate single probe when returning to ActiveDesktop (zero background polling when static).
        /// </summary>
        public static void NotifyDesktopBecameActive()
        {
            if (_suspended || _isTestOverride || Thread.VolatileRead(ref _consumers) <= 0) return;
            Dispatcher disp = GetUiDispatcher();
            if (disp == null) return;
            disp.BeginInvoke(new Action(delegate
            {
                if (_suspended || _isTestOverride || Thread.VolatileRead(ref _consumers) <= 0) return;
                if (_liveMode)
                {
                    EnsureLiveTimerRunning();
                    TriggerAsyncCapture(true);
                }
                else
                {
                    double elapsedSec = (System.Diagnostics.Stopwatch.GetTimestamp() - _probeStartTicks) / (double)System.Diagnostics.Stopwatch.Frequency;
                    if (!HasTexture || elapsedSec < 15.0)
                    {
                        EnsureProbeTimerRunning(500);
                    }
                    TriggerAsyncCapture(false);
                }
            }));
        }

        /// <summary>
        /// Immediately releases native C++ WGC/D3D11/DIB capture buffers without waiting for the 5s timer.
        /// </summary>
        public static void ReleaseNativePipelineNow()
        {
            CancelStandbyReleaseTimer();
            CancelStaticPipelineReleaseTimer();
            if (_isTestOverride) return;
            ResetFrameSignatureState();
            NativeGlassInterop.ReleaseCapturePipeline();
            NativeGlassInterop.TrimGraphicsMemory();
        }

        internal static void EnsureStaticPipelineWarmForInteraction()
        {
            if (_isTestOverride || _liveMode || !NativeGlassInterop.IsAvailable) return;
            if (NativeGlassInterop.HasPipelineWallpaperFrame)
            {
                ArmStaticPipelineReleaseTimer();
                return;
            }

            string wpPath = WallpaperRefractionSampler.ResolveWallpaperPath();
            if (string.IsNullOrEmpty(wpPath)) return;
            var metrics = Win32Desktop.GetFastScreenMetrics();
            int sw = Math.Max(320, metrics.ScreenW > 0 ? metrics.ScreenW : 1920);
            int sh = Math.Max(200, metrics.ScreenH > 0 ? metrics.ScreenH : 1080);
            NativeGlassInterop.DpWallpaperCaptureResult unused;
            if (NativeGlassInterop.TryLoadStaticWallpaperFrame(wpPath, sw, sh, 1280, 720, 5, true, out unused))
            {
                ArmStaticPipelineReleaseTimer();
            }
        }

        private static void ArmStaticPipelineReleaseTimer()
        {
            if (_isTestOverride || _liveMode) return;
            lock (_sync)
            {
                if (_staticPipelineReleaseTimer == null)
                {
                    _staticPipelineReleaseTimer = new Timer(OnStaticPipelineReleaseElapsed, null, 2500, Timeout.Infinite);
                }
                else
                {
                    _staticPipelineReleaseTimer.Change(2500, Timeout.Infinite);
                }
            }
        }

        private static void CancelStaticPipelineReleaseTimer()
        {
            lock (_sync)
            {
                if (_staticPipelineReleaseTimer != null)
                {
                    _staticPipelineReleaseTimer.Change(Timeout.Infinite, Timeout.Infinite);
                }
            }
        }

        private static void OnStaticPipelineReleaseElapsed(object state)
        {
            if (_isTestOverride || _liveMode) return;
            if (Thread.VolatileRead(ref _capturing) != 0) return;
            if (!HasTexture) return;
            NativeGlassInterop.ReleaseCapturePipeline();
            NativeGlassInterop.TrimGraphicsMemory();
        }

        private static void ArmStandbyReleaseTimer()
        {
            lock (_sync)
            {
                if (_standbyReleaseTimer == null)
                {
                    _standbyReleaseTimer = new Timer(OnStandbyReleaseElapsed, null, 5000, Timeout.Infinite);
                }
                else
                {
                    _standbyReleaseTimer.Change(5000, Timeout.Infinite);
                }
            }
        }

        private static void CancelStandbyReleaseTimer()
        {
            lock (_sync)
            {
                if (_standbyReleaseTimer != null)
                {
                    _standbyReleaseTimer.Change(Timeout.Infinite, Timeout.Infinite);
                }
            }
        }

        private static void OnStandbyReleaseElapsed(object state)
        {
            if (_isTestOverride) return;
            if (!_suspended && Thread.VolatileRead(ref _consumers) > 0) return;
            ResetFrameSignatureState();
            NativeGlassInterop.ReleaseCapturePipeline();
            NativeGlassInterop.TrimGraphicsMemory();
        }

        public static void NotifyWallpaperChanged()
        {
            _isTestOverride = false;
            ResetFrameSignatureState();
            WallpaperRefractionSampler.ClearCache();
            if (Thread.VolatileRead(ref _consumers) <= 0) return;
            StartBootProbeAndInitialRefresh();
        }

        /// <summary>
        /// Deterministic test helper: injects an in-memory BGRA buffer + auto-computed silky Gaussian blur mip.
        /// </summary>
        internal static void SetTestWallpaperBuffer(byte[] bgra, int width, int height, int originX = 0, int originY = 0)
        {
            if (bgra == null || width < 16 || height < 16 || bgra.Length < width * height * 4) return;
            _isTestOverride = true;
            CancelStandbyReleaseTimer();
            StopTimersOnUi();
            if (width >= 64 && height >= 64 && NativeGlassInterop.IsAvailable)
            {
                unsafe
                {
                    fixed (byte* pBuf = bgra)
                    {
                        NativeGlassInterop.SubmitNativeFrame((IntPtr)pBuf, width, height, originX, originY, width, height, false);
                    }
                }
                NativeGlassInterop.DpWallpaperCaptureResult unusedRes;
                NativeGlassInterop.TryCaptureWallpaperFrame(IntPtr.Zero, width, height, 5, 0, false, true, out unusedRes);
            }
            byte[] blurBuf;
            int bw, bh;
            WallpaperRefractionSampler.BuildQuarterResGaussianBlur(bgra, width, height, 5, out blurBuf, out bw, out bh);
            UploadToSharedBitmaps(bgra, width, height, blurBuf, bw, bh, originX, originY, width, height, true);
        }

        internal static void ClearTestOverride()
        {
            _isTestOverride = false;
            ResetFrameSignatureState();
            lock (_sync)
            {
                _sharedBrush = null;
                _sharedBitmap = null;
                _sharedBlurBitmap = null;
                _texPixelW = 0;
                _texPixelH = 0;
                _blurW = 0;
                _blurH = 0;
                _liveMode = false;
            }
        }

        private static Dispatcher GetUiDispatcher()
        {
            lock (_sync)
            {
                if (_uiDispatcher != null) return _uiDispatcher;
            }
            return Application.Current != null ? Application.Current.Dispatcher : null;
        }

        private static void StartBootProbeAndInitialRefresh()
        {
            _probeStartTicks = System.Diagnostics.Stopwatch.GetTimestamp();
            _liveMissCount = 0;
            Dispatcher disp = GetUiDispatcher();
            if (disp == null) return;

            disp.BeginInvoke(new Action(delegate
            {
                if (_suspended || Thread.VolatileRead(ref _consumers) <= 0) return;
                EnsureProbeTimerRunning();
                TriggerAsyncCapture(false);
            }));
        }

        private static void EnsureProbeTimerRunning(int intervalMs = 500)
        {
            if (_probeTimer == null)
            {
                _probeTimer = new DispatcherTimer(DispatcherPriority.Background);
                _probeTimer.Interval = TimeSpan.FromMilliseconds(intervalMs);
                _probeTimer.Tick += OnProbeTick;
            }
            else if ((int)_probeTimer.Interval.TotalMilliseconds != intervalMs)
            {
                _probeTimer.Interval = TimeSpan.FromMilliseconds(intervalMs);
            }
            if (!_probeTimer.IsEnabled && !_suspended)
                _probeTimer.Start();
        }

        /// <summary>
        /// Boosts live wallpaper refraction cadence to ~30 FPS for 1.5s during active hover/drag interaction,
        /// maintains silky 20-25 FPS while the desktop is visible over an animated wallpaper via zero-alloc WGC,
        /// and drops to 2 FPS (unchanged) / 0 FPS (covered by external foreground apps) automatically.
        /// </summary>
        public static void NotifyInteractionBurst()
        {
            Volatile.Write(ref _lastInteractionBurstTicks, System.Diagnostics.Stopwatch.GetTimestamp());
            if (_suspended || !_liveMode || _isTestOverride || Thread.VolatileRead(ref _consumers) <= 0) return;
            if (IsExternalForegroundAppActive()) return;
            SetLiveTimerIntervalMs(33);
        }

        internal static int ComputeAdaptiveLiveIntervalMs(DesktopActivityState govState, bool interactionBurst, int unchangedStreak)
        {
            if (interactionBurst) return 33;
            if (govState == DesktopActivityState.ForegroundYield || govState == DesktopActivityState.DeepStandby) return 1500;
            if (unchangedStreak >= 12) return 500;
            if (govState == DesktopActivityState.ActiveDesktop) return 40;
            return 50;
        }

        private static bool IsInteractionBurstActive()
        {
            long stamp = Volatile.Read(ref _lastInteractionBurstTicks);
            if (stamp == 0) return false;
            double sec = (System.Diagnostics.Stopwatch.GetTimestamp() - stamp) / (double)System.Diagnostics.Stopwatch.Frequency;
            return sec >= 0.0 && sec < 1.5;
        }

        private static void EnsureLiveTimerRunning()
        {
            int targetMs = ComputeAdaptiveLiveIntervalMs(DesktopResourceGovernor.CurrentState, IsInteractionBurstActive(), _unchangedStreak);
            if (_liveTimer == null)
            {
                _liveTimer = new DispatcherTimer(DispatcherPriority.Background);
                _liveTimer.Interval = TimeSpan.FromMilliseconds(targetMs);
                _liveTimer.Tick += OnLiveTick;
                _liveTimerIntervalMs = targetMs;
            }
            else if (_liveTimerIntervalMs != targetMs)
            {
                _liveTimer.Interval = TimeSpan.FromMilliseconds(targetMs);
                _liveTimerIntervalMs = targetMs;
            }
            if (!_liveTimer.IsEnabled && !_suspended)
                _liveTimer.Start();
        }

        private static void SetLiveTimerIntervalMs(int ms)
        {
            if (_liveTimerIntervalMs == ms) return;
            Dispatcher disp = GetUiDispatcher();
            if (disp == null) return;
            disp.BeginInvoke(new Action(delegate
            {
                if (_liveTimer != null && _liveTimerIntervalMs != ms)
                {
                    _liveTimer.Interval = TimeSpan.FromMilliseconds(ms);
                    _liveTimerIntervalMs = ms;
                }
            }));
        }

        private static void ResetFrameSignatureState()
        {
            lock (_sync)
            {
                _lastFrameSignature = 0;
                _lastSigW = 0;
                _lastSigH = 0;
                _lastSigOx = 0;
                _lastSigOy = 0;
                _lastSigCovW = 0;
                _lastSigCovH = 0;
                _unchangedStreak = 0;
                _lastStaticKey = null;
            }
        }

        /// <summary>
        /// O(1) 64-point grid FNV-1a signature for dirty-frame skipping:
        /// skips Gaussian blur, WriteableBitmap upload &amp; UI dispatch when live wallpaper is paused or unchanged.
        /// </summary>
        internal static ulong ComputeFrameSignature(byte[] bgra, int pxW, int pxH)
        {
            if (bgra == null || pxW < 8 || pxH < 8 || bgra.Length < pxW * pxH * 4) return 0UL;
            ulong h = 14695981039346656037UL;
            h = (h ^ (ulong)(uint)pxW) * 1099511628211UL;
            h = (h ^ (ulong)(uint)pxH) * 1099511628211UL;
            for (int sy = 1; sy <= 8; sy++)
            {
                int py = (pxH * sy) / 9;
                int row = py * pxW;
                for (int sx = 1; sx <= 8; sx++)
                {
                    int px = (pxW * sx) / 9;
                    int idx = (row + px) * 4;
                    uint pxVal = (uint)(bgra[idx] | (bgra[idx + 1] << 8) | (bgra[idx + 2] << 16) | (bgra[idx + 3] << 24));
                    h = (h ^ pxVal) * 1099511628211UL;
                }
            }
            return h == 0UL ? 1UL : h;
        }

        internal static bool ShouldSkipUnchangedFrame(byte[] bgra, int pxW, int pxH, int ox, int oy, int covW, int covH)
        {
            ulong sig = ComputeFrameSignature(bgra, pxW, pxH);
            if (sig == 0UL) return false;
            bool skip = false;
            int streak = 0;
            lock (_sync)
            {
                if (_sharedBitmap != null
                    && _lastFrameSignature == sig
                    && _lastSigW == pxW && _lastSigH == pxH
                    && _lastSigOx == ox && _lastSigOy == oy
                    && _lastSigCovW == covW && _lastSigCovH == covH)
                {
                    _unchangedStreak++;
                    streak = _unchangedStreak;
                    skip = true;
                }
                else
                {
                    _lastFrameSignature = sig;
                    _lastSigW = pxW;
                    _lastSigH = pxH;
                    _lastSigOx = ox;
                    _lastSigOy = oy;
                    _lastSigCovW = covW;
                    _lastSigCovH = covH;
                    _unchangedStreak = 0;
                }
            }
            if (skip)
            {
                Interlocked.Increment(ref _skippedDirtyFrameCount);
                if (streak >= 24) SetLiveTimerIntervalMs(250);
                return true;
            }
            SetLiveTimerIntervalMs(40);
            return false;
        }

        private static void StopTimersOnUi()
        {
            Dispatcher disp = GetUiDispatcher();
            if (disp == null) return;
            if (disp.CheckAccess())
            {
                if (_liveTimer != null) _liveTimer.Stop();
                if (_probeTimer != null) _probeTimer.Stop();
            }
            else
            {
                disp.BeginInvoke(new Action(delegate
                {
                    if (_liveTimer != null) _liveTimer.Stop();
                    if (_probeTimer != null) _probeTimer.Stop();
                }));
            }
        }

        private static void OnProbeTick(object sender, EventArgs e)
        {
            if (_suspended || Thread.VolatileRead(ref _consumers) <= 0 || _isTestOverride)
            {
                if (_probeTimer != null) _probeTimer.Stop();
                return;
            }

            if (_liveMode)
            {
                if (_probeTimer != null) _probeTimer.Stop();
                return;
            }

            double elapsedSec = (System.Diagnostics.Stopwatch.GetTimestamp() - _probeStartTicks) / (double)System.Diagnostics.Stopwatch.Frequency;
            if (elapsedSec >= 15.0)
            {
                if (HasTexture && !WallpaperRefractionSampler.HasVisibleWallpaperRenderChild())
                {
                    // Static wallpaper loaded & boot window elapsed -> stop polling completely (0% CPU).
                    // Changes arrive via SPI_SETDESKWALLPAPER, UserPreferenceChanged, or NotifyDesktopBecameActive().
                    if (_probeTimer != null) _probeTimer.Stop();
                    return;
                }
                if (!HasTexture)
                {
                    if (_probeTimer != null && _probeTimer.Interval.TotalMilliseconds < 2500)
                        _probeTimer.Interval = TimeSpan.FromSeconds(3);
                    TriggerAsyncCapture(false);
                }
                else
                {
                    TriggerAsyncCapture(true);
                }
                return;
            }

            TriggerAsyncCapture(false);
        }

        /// <summary>
        /// Delegates to DesktopResourceGovernor.IsExternalForegroundAppActive() (single source of truth).
        /// </summary>
        public static bool IsExternalForegroundAppActive()
        {
            return DesktopResourceGovernor.IsExternalForegroundAppActive();
        }

        private static void OnLiveTick(object sender, EventArgs e)
        {
            if (_suspended || !_liveMode || Thread.VolatileRead(ref _consumers) <= 0 || _isTestOverride)
            {
                if (_liveTimer != null) _liveTimer.Stop();
                return;
            }
            if (HasTexture && IsExternalForegroundAppActive())
            {
                // External foreground app active -> stop live timer completely (0 idle ticks/sec!).
                // SystemStateMonitor wakes NotifyDesktopBecameActive() immediately when user returns to desktop.
                if (_liveTimer != null) _liveTimer.Stop();
                return;
            }
            int nextMs = ComputeAdaptiveLiveIntervalMs(DesktopResourceGovernor.CurrentState, IsInteractionBurstActive(), _unchangedStreak);
            SetLiveTimerIntervalMs(nextMs);
            TriggerAsyncCapture(true);
        }

        private static void TriggerAsyncCapture(bool liveTickOnly)
        {
            if (_suspended || Thread.VolatileRead(ref _consumers) <= 0 || _isTestOverride) return;
            if (Thread.VolatileRead(ref _uiUploadPending) != 0) return;
            if (!NativeGlassInterop.IsAvailable) return;
            if (Interlocked.CompareExchange(ref _capturing, 1, 0) != 0) return;

            Task.Run(delegate
            {
                try
                {
                    if (_suspended || Thread.VolatileRead(ref _consumers) <= 0) return;

                    ulong lastSig = 0;
                    bool hasExistingBitmap = false;
                    lock (_sync)
                    {
                        hasExistingBitmap = _sharedBitmap != null;
                        lastSig = hasExistingBitmap ? _lastFrameSignature : 0UL;
                    }

                    IntPtr wpHwnd = WallpaperRefractionSampler.FindVisibleWallpaperRenderChild();
                    if (wpHwnd != IntPtr.Zero)
                    {
                        NativeWallpaperEngine.RequestSharedFrame();
                        NativeGlassInterop.DpWallpaperCaptureResult liveRes;
                        if (NativeGlassInterop.TryCaptureWallpaperFrame(
                            wpHwnd, 960, 540, 5, lastSig, true, true, out liveRes))
                        {
                            _liveMissCount = 0;
                            bool switchedToLive = !_liveMode;
                            _liveMode = true;

                            if (liveRes.Status == 2 && hasExistingBitmap)
                            {
                                int streak;
                                lock (_sync)
                                {
                                    _unchangedStreak++;
                                    streak = _unchangedStreak;
                                }
                                Interlocked.Increment(ref _skippedDirtyFrameCount);
                                SetLiveTimerIntervalMs(ComputeAdaptiveLiveIntervalMs(DesktopResourceGovernor.CurrentState, IsInteractionBurstActive(), streak));
                                if (switchedToLive) SyncTimersOnUiThread();
                                return;
                            }

                            if (liveRes.Status == 1)
                            {
                                lock (_sync)
                                {
                                    _lastFrameSignature = liveRes.Signature;
                                    _lastSigW = liveRes.CrispW;
                                    _lastSigH = liveRes.CrispH;
                                    _lastSigOx = liveRes.OriginX;
                                    _lastSigOy = liveRes.OriginY;
                                    _lastSigCovW = liveRes.CoverageW;
                                    _lastSigCovH = liveRes.CoverageH;
                                    _unchangedStreak = 0;
                                    _lastStaticKey = null;
                                }
                                SetLiveTimerIntervalMs(ComputeAdaptiveLiveIntervalMs(DesktopResourceGovernor.CurrentState, IsInteractionBurstActive(), 0));
                                ScheduleNativeUiUpload(liveRes, switchedToLive);
                                return;
                            }
                        }
                    }

                    if (liveTickOnly)
                    {
                        _liveMissCount++;
                        if (_liveMissCount < 25) return;
                        if (HasTexture && WallpaperRefractionSampler.HasVisibleWallpaperRenderChild())
                        {
                            _liveMissCount = 0;
                            return;
                        }
                        _liveMode = false;
                    }
                    else if (HasTexture && WallpaperRefractionSampler.HasVisibleWallpaperRenderChild())
                    {
                        return;
                    }

                    string wpPath = WallpaperRefractionSampler.ResolveWallpaperPath();
                    if (string.IsNullOrEmpty(wpPath)) return;

                    DateTime mtime;
                    try { mtime = File.GetLastWriteTimeUtc(wpPath); }
                    catch { return; }

                    var metrics = Win32Desktop.GetFastScreenMetrics();
                    int sw = Math.Max(320, metrics.ScreenW > 0 ? metrics.ScreenW : 1920);
                    int sh = Math.Max(200, metrics.ScreenH > 0 ? metrics.ScreenH : 1080);
                    string staticKey = wpPath + "|" + mtime.Ticks + "|" + sw + "x" + sh;
                    double elapsedSec = (System.Diagnostics.Stopwatch.GetTimestamp() - _probeStartTicks) / (double)System.Diagnostics.Stopwatch.Frequency;

                    lock (_sync)
                    {
                        if (_sharedBitmap != null && _lastFrameSignature != 0 && string.Equals(_lastStaticKey, staticKey, StringComparison.Ordinal))
                        {
                            if (elapsedSec >= 15.0)
                            {
                                StopProbeTimerOnUi();
                            }
                            return;
                        }
                    }

                    bool allowDarkStatic = elapsedSec >= 15.0;
                    NativeGlassInterop.DpWallpaperCaptureResult staticRes;
                    if (NativeGlassInterop.TryLoadStaticWallpaperFrame(
                        wpPath, sw, sh, 1280, 720, 5, allowDarkStatic, out staticRes))
                    {
                        lock (_sync)
                        {
                            _lastStaticKey = staticKey;
                            _lastFrameSignature = staticRes.Signature;
                            _lastSigW = staticRes.CrispW;
                            _lastSigH = staticRes.CrispH;
                            _lastSigOx = staticRes.OriginX;
                            _lastSigOy = staticRes.OriginY;
                            _lastSigCovW = staticRes.CoverageW;
                            _lastSigCovH = staticRes.CoverageH;
                            _unchangedStreak = 0;
                        }
                        ScheduleNativeUiUpload(staticRes, true);
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("LiquidGlassShaderEffect.TriggerAsyncCapture", diagEx); }
                finally
                {
                    Interlocked.Exchange(ref _capturing, 0);
                }
            });
        }

        private static void StopProbeTimerOnUi()
        {
            Dispatcher disp = GetUiDispatcher();
            if (disp == null) return;
            disp.BeginInvoke(new Action(delegate
            {
                if (!_liveMode && HasTexture && _probeTimer != null)
                {
                    _probeTimer.Stop();
                }
            }));
        }

        private static void SyncTimersOnUiThread()
        {
            Dispatcher disp = GetUiDispatcher();
            if (disp == null) return;
            disp.BeginInvoke(new Action(delegate
            {
                if (_suspended || Thread.VolatileRead(ref _consumers) <= 0 || _isTestOverride) return;
                if (_liveMode)
                {
                    if (_probeTimer != null) _probeTimer.Stop();
                    EnsureLiveTimerRunning();
                }
                else
                {
                    if (_liveTimer != null) _liveTimer.Stop();
                    double elapsedSec = (System.Diagnostics.Stopwatch.GetTimestamp() - _probeStartTicks) / (double)System.Diagnostics.Stopwatch.Frequency;
                    if (elapsedSec >= 15.0 && HasTexture)
                    {
                        if (_probeTimer != null) _probeTimer.Stop();
                    }
                    else
                    {
                        EnsureProbeTimerRunning(500);
                    }
                }
            }));
        }

        private static void ScheduleNativeUiUpload(NativeGlassInterop.DpWallpaperCaptureResult res, bool syncTimers)
        {
            Dispatcher disp = GetUiDispatcher();
            if (disp == null) return;
            if (Interlocked.CompareExchange(ref _uiUploadPending, 1, 0) != 0) return;

            disp.BeginInvoke(DispatcherPriority.Render, new Action(delegate
            {
                try
                {
                    if (_suspended || Thread.VolatileRead(ref _consumers) <= 0 || _isTestOverride) return;
                    bool recreated = UploadNativeFrameToSharedBitmaps(res);
                    if (syncTimers)
                    {
                        if (_liveMode)
                        {
                            if (_probeTimer != null) _probeTimer.Stop();
                            EnsureLiveTimerRunning();
                        }
                        else
                        {
                            if (_liveTimer != null) _liveTimer.Stop();
                            double elapsedSec = (System.Diagnostics.Stopwatch.GetTimestamp() - _probeStartTicks) / (double)System.Diagnostics.Stopwatch.Frequency;
                            if (elapsedSec >= 15.0 && HasTexture)
                            {
                                if (_probeTimer != null) _probeTimer.Stop();
                            }
                            else
                            {
                                EnsureProbeTimerRunning(500);
                            }
                        }
                    }
                    if (recreated)
                    {
                        Action h = TextureUpdated;
                        if (h != null) h();
                    }
                    if (!_liveMode && HasTexture)
                    {
                        ArmStaticPipelineReleaseTimer();
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("LiquidGlassShaderEffect.ScheduleNativeUiUpload", diagEx); }
                finally
                {
                    Interlocked.Exchange(ref _uiUploadPending, 0);
                }
            }));
        }

        private static bool UploadNativeFrameToSharedBitmaps(NativeGlassInterop.DpWallpaperCaptureResult res)
        {
            if (res.CrispW < 16 || res.CrispH < 16) return false;

            bool recreated = false;
            WriteableBitmap wb;
            WriteableBitmap wbBlur;
            lock (_sync)
            {
                if (_sharedBitmap == null || _texPixelW != res.CrispW || _texPixelH != res.CrispH)
                {
                    _sharedBitmap = new WriteableBitmap(res.CrispW, res.CrispH, 96.0, 96.0, PixelFormats.Pbgra32, null);
                    _sharedBrush = new ImageBrush(_sharedBitmap) { Stretch = Stretch.Fill };
                    RenderOptions.SetBitmapScalingMode(_sharedBrush, BitmapScalingMode.Linear);
                    _texPixelW = res.CrispW;
                    _texPixelH = res.CrispH;
                    recreated = true;
                }
                if (res.BlurW >= 16 && res.BlurH >= 16)
                {
                    if (_sharedBlurBitmap == null || _blurW != res.BlurW || _blurH != res.BlurH)
                    {
                        _sharedBlurBitmap = new WriteableBitmap(res.BlurW, res.BlurH, 96.0, 96.0, PixelFormats.Pbgra32, null);
                        _blurW = res.BlurW;
                        _blurH = res.BlurH;
                        recreated = true;
                    }
                }
                _texOriginX = res.OriginX;
                _texOriginY = res.OriginY;
                _texCoverageW = res.CoverageW > 0 ? res.CoverageW : res.CrispW;
                _texCoverageH = res.CoverageH > 0 ? res.CoverageH : res.CrispH;
                wb = _sharedBitmap;
                wbBlur = _sharedBlurBitmap;
            }

            NativeGlassInterop.TryCopyCapturedFrameToWriteableBitmaps(wb, wbBlur);
            return recreated;
        }

        private static bool UploadToSharedBitmaps(byte[] bgra, int pxW, int pxH, byte[] blurBgra, int bw, int bh, int ox, int oy, int covW, int covH, bool fireEvent)
        {
            bool recreated = false;
            WriteableBitmap wb;
            WriteableBitmap wbBlur;
            lock (_sync)
            {
                if (_sharedBitmap == null || _texPixelW != pxW || _texPixelH != pxH)
                {
                    _sharedBitmap = new WriteableBitmap(pxW, pxH, 96.0, 96.0, PixelFormats.Pbgra32, null);
                    _sharedBrush = new ImageBrush(_sharedBitmap) { Stretch = Stretch.Fill };
                    RenderOptions.SetBitmapScalingMode(_sharedBrush, BitmapScalingMode.Linear);
                    _texPixelW = pxW;
                    _texPixelH = pxH;
                    recreated = true;
                }
                if (blurBgra != null && bw >= 16 && bh >= 16)
                {
                    if (_sharedBlurBitmap == null || _blurW != bw || _blurH != bh)
                    {
                        _sharedBlurBitmap = new WriteableBitmap(bw, bh, 96.0, 96.0, PixelFormats.Pbgra32, null);
                        _blurW = bw;
                        _blurH = bh;
                        recreated = true;
                    }
                }
                _texOriginX = ox;
                _texOriginY = oy;
                _texCoverageW = covW;
                _texCoverageH = covH;
                wb = _sharedBitmap;
                wbBlur = _sharedBlurBitmap;
            }

            WritePixelsFast(wb, bgra, pxW, pxH);
            if (wbBlur != null && blurBgra != null && bw >= 16 && bh >= 16)
            {
                WritePixelsFast(wbBlur, blurBgra, bw, bh);
            }

            if (fireEvent && recreated)
            {
                Action h = TextureUpdated;
                if (h != null) h();
            }
            return recreated;
        }

        private static void WritePixelsFast(WriteableBitmap wb, byte[] bgra, int w, int h)
        {
            wb.Lock();
            try
            {
                int rowBytes = w * 4;
                if (wb.BackBufferStride == rowBytes)
                {
                    Marshal.Copy(bgra, 0, wb.BackBuffer, Math.Min(bgra.Length, rowBytes * h));
                }
                else
                {
                    for (int y = 0; y < h; y++)
                    {
                        Marshal.Copy(bgra, y * rowBytes, new IntPtr(wb.BackBuffer.ToInt64() + y * wb.BackBufferStride), rowBytes);
                    }
                }
                wb.AddDirtyRect(new Int32Rect(0, 0, w, h));
            }
            finally
            {
                wb.Unlock();
            }
        }
    }
}
