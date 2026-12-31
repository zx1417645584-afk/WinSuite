using System;
using System.Diagnostics;
using System.Runtime;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;

namespace DeskPilot
{
    public enum DesktopActivityState
    {
        ActiveDesktop = 0,
        IdleDesktop = 1,
        ForegroundYield = 2,
        DeepStandby = 3
    }

    /// <summary>
    /// Four-state desktop resource governor:
    /// - ActiveDesktop: desktop visible &amp; user recently interacted (&lt; 3s)
    /// - IdleDesktop: desktop visible &amp; user idle (&gt;= 3s)
    /// - ForegroundYield: third-party app active or desktop covered (&gt;= 0.5s); releases native capture pipelines at 5s
    /// - DeepStandby: display off / locked / sleeping or prolonged foreground (&gt;= 30s); runs one-shot LOH compaction + trim
    /// </summary>
    public static partial class DesktopResourceGovernor
    {
        [StructLayout(LayoutKind.Sequential)]
        private struct LASTINPUTINFO
        {
            public uint cbSize;
            public uint dwTime;
        }

        [DllImport("user32.dll")]
        private static extern IntPtr GetForegroundWindow();

        [DllImport("user32.dll")]
        private static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);

        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        private static extern int GetClassNameW(IntPtr hWnd, StringBuilder lpClassName, int nMaxCount);

        [DllImport("user32.dll")]
        private static extern bool GetLastInputInfo(ref LASTINPUTINFO plii);

        [DllImport("kernel32.dll")]
        private static extern IntPtr GetCurrentProcess();

        [DllImport("kernel32.dll")]
        private static extern bool SetProcessWorkingSetSize(IntPtr hProcess, IntPtr dwMinimumWorkingSetSize, IntPtr dwMaximumWorkingSetSize);

        private static readonly uint _ownPid = (uint)Process.GetCurrentProcess().Id;
        private static readonly object _sync = new object();

        private static DesktopActivityState _currentState = DesktopActivityState.ActiveDesktop;
        private static long _occludedSinceMs;
        private static bool _pipelineReleasedForEpisode;
        private static bool _compactedForEpisode;
        private static long _lastCompactTickMs;
        private static int _compactionCount;
        private static int _pipelineReleaseCount;

        public const long IdleDesktopThresholdMs = 3000;
        public const long PipelineReleaseThresholdMs = 5000;
        public const long DeepStandbyThresholdMs = 30000;
        public const long CompactCooldownMs = 30000;

        public static event Action<DesktopActivityState, DesktopActivityState> StateChanged;
        public static event Action ReleaseNativePipelinesRequested;
        public static event Action CompactMemoryRequested;

        public static DesktopActivityState CurrentState
        {
            get { lock (_sync) { return _currentState; } }
        }

        internal static int CompactionCount
        {
            get { return Thread.VolatileRead(ref _compactionCount); }
        }

        internal static int PipelineReleaseCount
        {
            get { return Thread.VolatileRead(ref _pipelineReleaseCount); }
        }

        /// <summary>
        /// Single source of truth for whether a third-party application is actively in the foreground
        /// (excluding Windows desktop/taskbar shells and DeskPilot's own windows).
        /// </summary>
        public static bool IsExternalForegroundAppActive()
        {
            try
            {
                IntPtr fg = GetForegroundWindow();
                if (fg == IntPtr.Zero) return false;
                uint pid;
                GetWindowThreadProcessId(fg, out pid);
                if (pid == _ownPid) return false;
                var cls = new StringBuilder(64);
                GetClassNameW(fg, cls, cls.Capacity);
                string c = cls.ToString();
                if (string.Equals(c, "Progman", StringComparison.OrdinalIgnoreCase)
                    || string.Equals(c, "WorkerW", StringComparison.OrdinalIgnoreCase)
                    || string.Equals(c, "Shell_TrayWnd", StringComparison.OrdinalIgnoreCase)
                    || string.Equals(c, "Shell_SecondaryTrayWnd", StringComparison.OrdinalIgnoreCase))
                {
                    return false;
                }
                return true;
            }
            catch { return false; }
        }

        public static long GetLastInputTickMs()
        {
            try
            {
                var lii = new LASTINPUTINFO { cbSize = (uint)Marshal.SizeOf(typeof(LASTINPUTINFO)) };
                if (GetLastInputInfo(ref lii))
                    return lii.dwTime & 0x7FFFFFFF;
            }
            catch (Exception diagEx) { DiagLog.Swallow("DesktopResourceGovernor.GetLastInputTickMs", diagEx); }
            return Environment.TickCount & 0x7FFFFFFF;
        }

        public static DesktopActivityState EvaluateState(
            bool unavailable,
            bool desktopCovered,
            bool externalForegroundActive,
            long idleMs,
            long occludedElapsedMs,
            long deepStandbyThresholdMs = DeepStandbyThresholdMs)
        {
            if (unavailable)
                return DesktopActivityState.DeepStandby;

            if (desktopCovered || externalForegroundActive)
            {
                return occludedElapsedMs >= deepStandbyThresholdMs
                    ? DesktopActivityState.DeepStandby
                    : DesktopActivityState.ForegroundYield;
            }

            return idleMs >= IdleDesktopThresholdMs
                ? DesktopActivityState.IdleDesktop
                : DesktopActivityState.ActiveDesktop;
        }

        public static DesktopActivityState UpdateObservation(bool unavailable, bool desktopCovered)
        {
            long nowMs = Environment.TickCount & 0x7FFFFFFF;
            long lastInputMs = GetLastInputTickMs();
            bool externalFg = IsExternalForegroundAppActive();
            return UpdateObservation(unavailable, desktopCovered, externalFg, nowMs, lastInputMs, true);
        }

        internal static DesktopActivityState UpdateObservation(
            bool unavailable,
            bool desktopCovered,
            bool externalForegroundActive,
            long nowTickMs,
            long lastInputTickMs,
            bool executeSideEffects)
        {
            DesktopActivityState prevState;
            DesktopActivityState nextState;
            bool triggerPipelineRelease = false;
            bool triggerCompact = false;

            lock (_sync)
            {
                prevState = _currentState;
                bool occluded = unavailable || desktopCovered || externalForegroundActive;
                if (!occluded)
                {
                    _occludedSinceMs = 0;
                    _pipelineReleasedForEpisode = false;
                    _compactedForEpisode = false;
                }
                else if (_occludedSinceMs == 0)
                {
                    _occludedSinceMs = nowTickMs;
                }

                long occludedElapsed = occluded && _occludedSinceMs != 0 && nowTickMs >= _occludedSinceMs
                    ? (nowTickMs - _occludedSinceMs)
                    : 0;
                long idleMs = nowTickMs >= lastInputTickMs ? (nowTickMs - lastInputTickMs) : 0;

                nextState = EvaluateState(unavailable, desktopCovered, externalForegroundActive, idleMs, occludedElapsed);
                _currentState = nextState;

                if (occluded && !_pipelineReleasedForEpisode && (unavailable || occludedElapsed >= PipelineReleaseThresholdMs))
                {
                    _pipelineReleasedForEpisode = true;
                    triggerPipelineRelease = true;
                }

                if (nextState == DesktopActivityState.DeepStandby && !_compactedForEpisode)
                {
                    _compactedForEpisode = true;
                    if (_lastCompactTickMs == 0 || nowTickMs < _lastCompactTickMs || (nowTickMs - _lastCompactTickMs) >= CompactCooldownMs)
                    {
                        // Only stamp _lastCompactTickMs here in dry-run (executeSideEffects=false) mode;
                        // in live mode CompactOnce() stamps it atomically so its own 5s debounce never self-blocks!
                        if (!executeSideEffects)
                            _lastCompactTickMs = nowTickMs;
                        triggerCompact = true;
                    }
                }
            }

            if (prevState != nextState)
            {
                Action<DesktopActivityState, DesktopActivityState> sc = StateChanged;
                if (sc != null)
                {
                    try { sc(prevState, nextState); } catch (Exception diagEx) { DiagLog.Swallow("DesktopResourceGovernor.StateChanged", diagEx); }
                }
            }

            if (triggerPipelineRelease)
            {
                Interlocked.Increment(ref _pipelineReleaseCount);
                if (executeSideEffects)
                {
                    try
                    {
                        NativeGlassInterop.ReleaseCapturePipeline();
                        NativeGlassInterop.TrimGraphicsMemory();
                    }
                    catch (Exception diagEx) { DiagLog.Swallow("DesktopResourceGovernor.ReleaseCapturePipeline", diagEx); }
                }
                Action pr = ReleaseNativePipelinesRequested;
                if (pr != null)
                {
                    try { pr(); } catch (Exception diagEx) { DiagLog.Swallow("DesktopResourceGovernor.ReleaseNativePipelinesRequested", diagEx); }
                }
            }

            if (triggerCompact)
            {
                if (executeSideEffects)
                {
                    CompactOnce("DeepStandby");
                }
                else
                {
                    Interlocked.Increment(ref _compactionCount);
                }
            }

            return nextState;
        }

        /// <summary>
        /// Performs a single throttled LOH compaction + Gen2 collection + working-set trim (e.g. on DeepStandby or 45s idle recycle).
        /// </summary>
        public static bool CompactOnce(string reason = "")
        {
            long nowMs = Environment.TickCount & 0x7FFFFFFF;
            lock (_sync)
            {
                if (_lastCompactTickMs != 0 && nowMs >= _lastCompactTickMs && (nowMs - _lastCompactTickMs) < 5000)
                {
                    return false;
                }
                _lastCompactTickMs = nowMs;
            }

            Interlocked.Increment(ref _compactionCount);
            Action cm = CompactMemoryRequested;
            if (cm != null)
            {
                try { cm(); } catch (Exception diagEx) { DiagLog.Swallow("DesktopResourceGovernor.CompactMemoryRequested", diagEx); }
            }

            try
            {
                GCSettings.LargeObjectHeapCompactionMode = GCLargeObjectHeapCompactionMode.CompactOnce;
                GC.Collect(GC.MaxGeneration, GCCollectionMode.Aggressive, true, true);
                GC.WaitForPendingFinalizers();
                NativeGlassInterop.TrimGraphicsMemory();
                SetProcessWorkingSetSize(GetCurrentProcess(), new IntPtr(-1), new IntPtr(-1));
            }
            catch (Exception diagEx) { DiagLog.Swallow("DesktopResourceGovernor.CompactOnce:" + reason, diagEx); }
            return true;
        }

        internal static void ResetForTest()
        {
            lock (_sync)
            {
                _currentState = DesktopActivityState.ActiveDesktop;
                _occludedSinceMs = 0;
                _pipelineReleasedForEpisode = false;
                _compactedForEpisode = false;
                _lastCompactTickMs = 0;
            }
            Interlocked.Exchange(ref _compactionCount, 0);
            Interlocked.Exchange(ref _pipelineReleaseCount, 0);
        }
    }
}
