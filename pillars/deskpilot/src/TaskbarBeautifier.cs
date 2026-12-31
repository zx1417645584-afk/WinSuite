using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Windows;
using Microsoft.Win32;

namespace DeskPilot
{
    /// <summary>
    /// Ultra-safe, zero-deadlock native TaskbarX / TranslucentTB engine:
    /// 1. Runs UIAutomation strictly on an MTA thread (Microsoft-required! Prevents STA COM proxy leaks & Shell_TrayWnd deadlocks!).
    /// 2. Uses a single batched CacheRequest FindAll call ONLY when top-level window topology or TaskList rect changes
    ///    (instead of 40 sequential cross-process COM calls every 260ms -> >300x less load on explorer.exe!).
    /// 3. Throttles SetWindowCompositionAttribute accent refreshes and uses SWP_ASYNCWINDOWPOS / PostMessage everywhere
    ///    so DeskPilot can NEVER block or freeze the Windows Taskbar!
    /// </summary>
    public partial class TaskbarBeautifier : IDisposable
    {
        private readonly object _osStateLock = new object();
        private DateTime _edgeHoverStartUtc = DateTime.MinValue;
        private bool _edgeRevealTriggered;
        private bool _revealedByUs;
        private IntPtr _revealedPrevFg = IntPtr.Zero;
        private IntPtr _lastNormalFg = IntPtr.Zero;
        private DateTime _revealedAtUtc = DateTime.MinValue;
        private DateTime _outsideSinceUtc = DateTime.MinValue;
        private bool _overflowWasVisible;
        private DateTime _overflowOpenedAtUtc = DateTime.MinValue;
        private DateTime _overflowOutsideSinceUtc = DateTime.MinValue;
        private DateTime _lastAutoHideCheckUtc = DateTime.MinValue;
        private bool _cachedSystemAutoHide;
        private DateTime _lastHeavyTickUtc = DateTime.MinValue;
        // Calm 2.5s keepalive (NEVER 280ms!): hammering SetWindowCompositionAttribute every 280ms on Windows 10
        // causes visible rapid taskbar flashing/strobing against Explorer's compositor.
        private const double AccentKeepaliveIntervalMs = 2500.0;
        private const double ReassertMinCooldownMs = 600.0;
        private readonly Dictionary<IntPtr, bool> _wasFullyVisibleMap = new Dictionary<IntPtr, bool>();
        private readonly Dictionary<IntPtr, bool> _wasHiddenMap = new Dictionary<IntPtr, bool>();

        private readonly DesktopEngine _engine;
        private Thread _workerThread;
        private volatile bool _running;
        private volatile bool _resetRequested;
        private volatile bool _sleeping;
        private volatile bool _yieldedToExternalBar;
        private readonly AutoResetEvent changed = new AutoResetEvent(false);

        /// <summary>
        /// True when TaskbarBeautifier has automatically yielded control to an active external taskbar (such as WinRust topbar).
        /// </summary>
        public bool IsYieldedToExternalBar => _yieldedToExternalBar;

        /// <summary>
        /// Raised on transition when an external shell taskbar (e.g. WinRust topbar) appears (true) or exits (false).
        /// </summary>
        public event Action<bool> ExternalTaskbarStateChanged;

        internal void OnDesktopState(bool sleeping)
        {
            if (!_running || _sleeping == sleeping) return;
            _sleeping = sleeping;
            if (!sleeping)
            {
                _accentReassertRequested = true;
                Interlocked.Exchange(ref _pendingAccentConfirmUtcTicks, DateTime.UtcNow.AddMilliseconds(110).Ticks);
            }
            changed.Set();
        }

        private readonly Dictionary<IntPtr, double> _currentXMap = new Dictionary<IntPtr, double>();
        private readonly Dictionary<IntPtr, int> _cachedIconWidth = new Dictionary<IntPtr, int>();
        // Held as untyped object so JIT/type-loader never pulls UIAutomationClient/Core DLLs on WinRust desktops.
        private object _uiaMeasurer;
        private readonly Dictionary<IntPtr, DateTime> _lastUiaMeasure = new Dictionary<IntPtr, DateTime>();
        private readonly Dictionary<IntPtr, string> _lastAccentKey = new Dictionary<IntPtr, string>();
        private readonly Dictionary<IntPtr, DateTime> _lastAccentApply = new Dictionary<IntPtr, DateTime>();
        private List<TaskbarHandles> _cachedTaskbars = new List<TaskbarHandles>();
        private DateTime _lastTaskbarDiscoverUtc = DateTime.MinValue;
        private long _lastWindowTopologyHash;
        private DateTime _circuitOpenUntilUtc = DateTime.MinValue;
        private volatile bool _primaryTaskbarVisible = true;
        private volatile bool _anyBarExposed = true;
        private volatile bool _accentResetRequested;
        private volatile bool _accentReassertRequested;
        private long _pendingAccentConfirmUtcTicks = DateTime.MaxValue.Ticks;
        private volatile bool _configDirty;
        private bool _cursorNearAutoHideEdge;
        private bool _gameFullscreenSuppressing;
        private DateTime _lastGameSuppressCheckUtc = DateTime.MinValue;
        private string _lastResolvedStyle = "transparent";
        private bool _lastHasMaximized;
        private bool _sampledThisEmergence;
        private readonly object _syncAsyncLock = new object();

        /// <summary>
        /// Immediately wakes the taskbar worker thread after live slider/option tweaks (0ms UI block, &lt;16ms visual update!).
        /// </summary>
        public void NotifyConfigChanged()
        {
            _configDirty = true;
            _accentResetRequested = true;
            _adaptiveForceSample = true;
            _lastHeavyTickUtc = DateTime.MinValue;
            changed.Set();
        }

        /// <summary>
        /// Non-blocking wrapper for UI toggle clicks so SHAppBarMessage / StopAndRestore NEVER stall the WPF UI thread.
        /// </summary>
        public void SyncWithConfigAsync()
        {
            System.Threading.Tasks.Task.Run(delegate
            {
                lock (_syncAsyncLock)
                {
                    try { SyncWithConfig(); } catch (Exception diagEx) { DiagLog.Swallow("TaskbarBeautifier.SyncWithConfigAsync", diagEx); }
                }
            });
        }

        /// <summary>
        /// Called when Windows broadcasts TaskbarCreated (after explorer.exe restarts):
        /// signals the worker thread to cleanly flush stale HWNDs & UIA roots without cross-thread dictionary contention.
        /// </summary>
        public void ResetAfterExplorerRestart()
        {
            _resetRequested = true;
            changed.Set();
        }

        private void ClearCachesOnWorkerThread()
        {
            _currentXMap.Clear();
            _cachedIconWidth.Clear();
            if (_uiaMeasurer != null) ClearUiaMeasurerNoInline(_uiaMeasurer);
            _lastUiaMeasure.Clear();
            _lastAccentKey.Clear();
            _lastAccentApply.Clear();
            _cachedTaskbars.Clear();
            _wasFullyVisibleMap.Clear();
            _wasHiddenMap.Clear();
            _revealedByUs = false;
            _revealedPrevFg = IntPtr.Zero;
            _lastNormalFg = IntPtr.Zero;
            _outsideSinceUtc = DateTime.MinValue;
            _overflowWasVisible = false;
            _overflowOpenedAtUtc = DateTime.MinValue;
            _overflowOutsideSinceUtc = DateTime.MinValue;
            _lastTaskbarDiscoverUtc = DateTime.MinValue;
            _lastWindowTopologyHash = 0;
            _circuitOpenUntilUtc = DateTime.MinValue;
            _lastHasMaximized = false;
            _sampledThisEmergence = false;
            _accentReassertRequested = false;
            Interlocked.Exchange(ref _pendingAccentConfirmUtcTicks, DateTime.MaxValue.Ticks);
            ResetAdaptiveStateOnWorkerThread();
        }

        public TaskbarBeautifier(DesktopEngine engine)
        {
            _engine = engine;
        }

        public static bool IsProcessRunning(string processName)
        {
            try
            {
                var procs = Process.GetProcessesByName(processName);
                bool any = procs.Length > 0;
                for (int i = 0; i < procs.Length; i++) procs[i].Dispose();
                return any;
            }
            catch { return false; }
        }

        public static bool StopExternalProcess(string processName)
        {
            try
            {
                var procs = Process.GetProcessesByName(processName);
                foreach (var p in procs)
                {
                    using (p)
                    {
                        try
                        {
                            if (!p.CloseMainWindow()) p.Kill();
                            else if (!p.WaitForExit(1200)) p.Kill();
                        }
                        catch
                        {
                            try { p.Kill(); } catch (Exception diagEx) { DiagLog.Swallow("TaskbarBeautifier.StopExternalProcess", diagEx); }
                        }
                    }
                }
                return true;
            }
            catch { return false; }
        }

        public void SyncWithConfig()
        {
            var cfg = _engine.Config.TaskbarBeauty;
            if (cfg != null && cfg.Enabled)
            {
                if (WinRustCompat.IsWinRustTopbarActive())
                {
                    // Yield native Shell_TrayWnd takeover while WinRust topbar owns the taskbar,
                    // live-sync DeskPilot's beauty preferences (transparent / centered / auto-hide) to topbar,
                    // and keep the lightweight monitor thread alive so closing topbar resumes native mode automatically.
                    WinRustCompat.SyncTaskbarBeautyToWinRust(cfg);
                    bool changedState = !_yieldedToExternalBar;
                    _yieldedToExternalBar = true;
                    if (changedState) NotifyExternalTaskbarStateChanged(true);
                }
                else
                {
                    _yieldedToExternalBar = false;
                    ApplyManagedSystemStates(cfg);
                }
                Start();
            }
            else
            {
                _yieldedToExternalBar = false;
                StopAndRestore();
            }
        }

        private void NotifyExternalTaskbarStateChanged(bool externalActive)
        {
            var handler = ExternalTaskbarStateChanged;
            if (handler == null) return;
            try { handler(externalActive); }
            catch (Exception diagEx) { DiagLog.Swallow("TaskbarBeautifier.ExternalTaskbarStateChanged", diagEx); }
        }

        public void Start()
        {
            _lastHeavyTickUtc = DateTime.MinValue;
            if (_running && _workerThread != null && _workerThread.IsAlive) { changed.Set(); return; }
            _sleeping = false;
            _running = true;
            _resetRequested = true;

            // CRITICAL: MUST be MTA (NOT STA!) for background UIAutomation!
            // Running UIAutomation on a pump-less STA thread leaks COM proxies (500MB+) and deadlocks explorer.exe's Shell_TrayWnd!
            _workerThread = new Thread(WorkerLoop)
            {
                IsBackground = true,
                Name = "DeskPilot.TaskbarBeautifier"
            };
            _workerThread.SetApartmentState(ApartmentState.MTA);
            _workerThread.Start();
        }

        public void StopForHandoff()
        {
            _running = false;
            changed.Set();
            if (_workerThread != null && _workerThread.IsAlive)
            {
                try { _workerThread.Join(400); } catch (Exception diagEx) { DiagLog.Swallow("TaskbarBeautifier.StopForHandoff", diagEx); }
            }
            _workerThread = null;
        }

        public void StopAndRestore()
        {
            bool wasRunning = _running || (_workerThread != null && _workerThread.IsAlive);
            _running = false;
            changed.Set();
            if (_workerThread != null && _workerThread.IsAlive)
            {
                try { _workerThread.Join(600); } catch (Exception diagEx) { DiagLog.Swallow("TaskbarBeautifier.StopAndRestore", diagEx); }
            }
            _workerThread = null;
            if (wasRunning)
            {
                RestoreNativeTaskbar();
            }
            else
            {
                // Recover backed-up OS states even if worker wasn't running (e.g. after a prior hard crash with TaskbarBeauty now disabled)
                RestoreManagedSystemStates();
            }
        }

        public void RestoreNativeTaskbar()
        {
            try
            {
                RestoreManagedSystemStates();
                var bars = FindAllTaskbars();
                foreach (var bar in bars)
                {
                    if (bar.TaskListHwnd != IntPtr.Zero)
                    {
                        SetWindowPos(bar.TaskListHwnd, IntPtr.Zero, 0, 0, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
                    }
                    ApplyAccent(bar.TrayHwnd, "default", 0);
                    // Non-blocking PostMessage so shutdown NEVER hangs waiting on explorer.exe
                    PostMessage(bar.TrayHwnd, WM_THEMECHANGED, IntPtr.Zero, IntPtr.Zero);
                }
                _currentXMap.Clear();
                if (_uiaMeasurer != null) ClearUiaMeasurerNoInline(_uiaMeasurer);
            }
            catch (Exception diagEx) { DiagLog.Swallow("TaskbarBeautifier.RestoreNativeTaskbar", diagEx); }
        }

        private class TaskbarHandles
        {
            public IntPtr TrayHwnd;
            public IntPtr ParentHwnd;   // MSTaskSwWClass or WorkerW
            public IntPtr TaskListHwnd; // MSTaskListWClass
        }

        private static List<TaskbarHandles> FindAllTaskbars()
        {
            var list = new List<TaskbarHandles>();

            IntPtr primary = FindWindowW("Shell_TrayWnd", null);
            if (primary != IntPtr.Zero)
            {
                IntPtr rebar = FindWindowExW(primary, IntPtr.Zero, "ReBarWindow32", null);
                IntPtr msTask = rebar != IntPtr.Zero ? FindWindowExW(rebar, IntPtr.Zero, "MSTaskSwWClass", null) : IntPtr.Zero;
                IntPtr taskList = msTask != IntPtr.Zero ? FindWindowExW(msTask, IntPtr.Zero, "MSTaskListWClass", null) : IntPtr.Zero;
                list.Add(new TaskbarHandles { TrayHwnd = primary, ParentHwnd = msTask, TaskListHwnd = taskList });
            }

            EnumWindows(delegate(IntPtr hWnd, IntPtr lParam)
            {
                var sb = new StringBuilder(48);
                if (GetClassNameW(hWnd, sb, sb.Capacity) > 0 && sb.ToString() == "Shell_SecondaryTrayWnd")
                {
                    IntPtr worker = FindWindowExW(hWnd, IntPtr.Zero, "WorkerW", null);
                    IntPtr tList = worker != IntPtr.Zero ? FindWindowExW(worker, IntPtr.Zero, "MSTaskListWClass", null) : IntPtr.Zero;
                    list.Add(new TaskbarHandles { TrayHwnd = hWnd, ParentHwnd = worker, TaskListHwnd = tList });
                }
                return true;
            }, IntPtr.Zero);

            return list;
        }

        /// <summary>
        /// Pure User32 local snapshot (ZERO COM / ZERO explorer.exe IPC!) computing:
        /// 1. Whether any normal window is maximized (for OpaqueOnMaximize).
        /// 2. A Z-order-INVARIANT commutative topology hash of visible taskbar-eligible windows!
        ///    Switching focus between already-open windows NEVER changes this hash -> UIAutomation ONLY runs when a window actually opens/closes/hides!
        /// </summary>
        private static long ComputeWindowTopology(bool checkMaximized, out bool hasMaximized)
        {
            bool foundMax = false;
            long xorHash = 0;
            long sumHash = 0;
            int visibleCount = 0;

            EnumWindows(delegate(IntPtr hWnd, IntPtr lParam)
            {
                if (!IsWindowVisible(hWnd)) return true;
                int ex = GetWindowLong(hWnd, GWL_EXSTYLE);
                if ((ex & WS_EX_TOOLWINDOW) != 0) return true;

                // Exclude transient taskbar/shell popups (hover thumbnails, context menus, tray flyouts)
                // so hovering or clicking the taskbar NEVER changes topoHash or triggers UIAutomation on explorer.exe!
                var sb = new StringBuilder(48);
                string cls = GetClassNameW(hWnd, sb, sb.Capacity) > 0 ? sb.ToString() : "";
                if (cls == "TaskListThumbnailWnd" || cls == "NotifyIconOverflowWindow" || cls == "#32768"
                    || cls == "Shell_TrayWnd" || cls == "Shell_SecondaryTrayWnd" || cls == "tooltips_class32"
                    || cls == "Windows.UI.Core.CoreWindow" || cls == "Shell_InputSwitchTopLevelWindow"
                    || cls == "Progman" || cls == "WorkerW" || cls == "MultitaskingViewFrame")
                {
                    return true;
                }

                visibleCount++;
                long h64 = hWnd.ToInt64();
                // Order-independent commutative hash: immune to Z-order shifts when switching active windows!
                xorHash ^= h64;
                sumHash = unchecked(sumHash + h64 * 2654435761L);

                if (checkMaximized && !foundMax && IsZoomed(hWnd) && cls != "ApplicationFrameWindow")
                {
                    foundMax = true;
                }
                return true;
            }, IntPtr.Zero);

            hasMaximized = foundMax;
            return unchecked(xorHash ^ (sumHash * 31L) ^ ((long)visibleCount << 48));
        }

        private List<TaskbarHandles> GetCachedTaskbars(DateTime nowUtc)
        {
            bool stale = _cachedTaskbars.Count == 0 || (nowUtc - _lastTaskbarDiscoverUtc).TotalMilliseconds >= 4000;
            if (!stale)
            {
                for (int i = 0; i < _cachedTaskbars.Count; i++)
                {
                    var b = _cachedTaskbars[i];
                    if (b.TrayHwnd == IntPtr.Zero || !IsWindow(b.TrayHwnd) ||
                        (b.TaskListHwnd != IntPtr.Zero && !IsWindow(b.TaskListHwnd)))
                    {
                        stale = true;
                        break;
                    }
                }
            }
            if (stale)
            {
                _cachedTaskbars = FindAllTaskbars();
                _lastTaskbarDiscoverUtc = nowUtc;
            }
            return _cachedTaskbars;
        }

        private void WorkerLoop()
        {
            bool wasAnimating = false;
            bool wasScrimFading = false;
            try
            {
            while (_running)
            {
                if (_sleeping) { wasAnimating = false; wasScrimFading = false; changed.WaitOne(); continue; }
                bool animating = false;
                bool scrimFading = false;
                try
                {
                    if (_resetRequested)
                    {
                        _resetRequested = false;
                        _accentResetRequested = false;
                        _configDirty = false;
                        wasAnimating = false;
                        wasScrimFading = false;
                        ClearCachesOnWorkerThread();
                    }
                    else if (_accentResetRequested)
                    {
                        _accentResetRequested = false;
                        _accentReassertRequested = true;
                        _lastAccentKey.Clear();
                        _lastHeavyTickUtc = DateTime.MinValue;
                    }

                    bool configDirtyNow = _configDirty;
                    if (configDirtyNow) _configDirty = false;

                    var cfg = _engine.Config.TaskbarBeauty;
                    if (cfg == null || !cfg.Enabled) break;

                    // Dual-mode WinRust compatibility: yield cleanly whenever WinRust topbar is active
                    // (0% CPU, zero Shell_TrayWnd contention) and auto-resume immediately when topbar closes.
                    bool externalBarActive = WinRustCompat.IsWinRustTopbarActive();
                    if (externalBarActive)
                    {
                        if (!_yieldedToExternalBar)
                        {
                            _yieldedToExternalBar = true;
                            wasAnimating = false;
                            wasScrimFading = false;
                            ClearCachesOnWorkerThread();
                            WinRustCompat.SyncTaskbarBeautyToWinRust(cfg);
                            NotifyExternalTaskbarStateChanged(true);
                        }
                        else if (configDirtyNow)
                        {
                            WinRustCompat.SyncTaskbarBeautyToWinRust(cfg);
                        }
                        changed.WaitOne(3000);
                        continue;
                    }
                    if (_yieldedToExternalBar)
                    {
                        _yieldedToExternalBar = false;
                        ApplyManagedSystemStates(cfg);
                        ClearCachesOnWorkerThread();
                        _accentReassertRequested = true;
                        _lastHeavyTickUtc = DateTime.MinValue;
                        NotifyExternalTaskbarStateChanged(false);
                    }

                    DateTime nowUtc = DateTime.UtcNow;
                    var bars = GetCachedTaskbars(nowUtc);
                    bool revealTriggeredNow = false;
                    bool emergedNow = false;
                    bool primaryVisible = true;
                    bool primaryHidden = false;
                    bool anyBarExposed = false;
                    bool anyBarStartedSliding = false;
                    if (bars.Count > 0 && bars[0].TrayHwnd != IntPtr.Zero && !IsHungAppWindow(bars[0].TrayHwnd))
                    {
                        revealTriggeredNow = CheckAndRevealHiddenTaskbar(bars[0].TrayHwnd, cfg, nowUtc);
                    }

                    for (int bi = 0; bi < bars.Count; bi++)
                    {
                        var bar = bars[bi];
                        if (bar.TrayHwnd == IntPtr.Zero || IsHungAppWindow(bar.TrayHwnd)) continue;
                        RECT tr;
                        if (!GetWindowRect(bar.TrayHwnd, out tr)) continue;
                        var monScr = NativeDisplayHelper.GetMonitorBoundsForRect(
                            tr.Left, tr.Top,
                            Math.Max(tr.Left + 1, tr.Right),
                            Math.Max(tr.Top + 1, tr.Bottom));
                        bool barHidden = IsTaskbarHidden(tr, monScr);
                        bool barFullyVisible = IsTaskbarFullyVisible(tr, monScr);

                        bool prevHidden;
                        if (_wasHiddenMap.TryGetValue(bar.TrayHwnd, out prevHidden) && prevHidden && !barHidden)
                        {
                            anyBarStartedSliding = true;
                        }
                        _wasHiddenMap[bar.TrayHwnd] = barHidden;

                        bool prevVis;
                        if (_wasFullyVisibleMap.TryGetValue(bar.TrayHwnd, out prevVis) && !prevVis && barFullyVisible)
                        {
                            if (bi == 0) emergedNow = true;
                            else anyBarStartedSliding = true;
                        }
                        if (bi == 0)
                        {
                            _wasFullyVisibleMap[bar.TrayHwnd] = barFullyVisible;
                            primaryVisible = barFullyVisible;
                            primaryHidden = barHidden;
                        }
                        if (!barHidden) anyBarExposed = true;
                    }
                    if (primaryHidden && !revealTriggeredNow)
                    {
                        _sampledThisEmergence = false;
                    }
                    _primaryTaskbarVisible = primaryVisible;
                    _anyBarExposed = anyBarExposed || revealTriggeredNow;

                    long confirmTicks = Interlocked.Read(ref _pendingAccentConfirmUtcTicks);
                    bool confirmDueNow = confirmTicks != DateTime.MaxValue.Ticks && nowUtc.Ticks >= confirmTicks;
                    if (confirmDueNow)
                    {
                        Interlocked.Exchange(ref _pendingAccentConfirmUtcTicks, DateTime.MaxValue.Ticks);
                    }
                    bool reassertNow = _accentReassertRequested || confirmDueNow || revealTriggeredNow || configDirtyNow;
                    if (_accentReassertRequested) _accentReassertRequested = false;

                    bool emergingAdaptiveNow = (anyBarStartedSliding || emergedNow || revealTriggeredNow) && !_sampledThisEmergence;
                    // While auto-hidden and completely tucked away -> skip EnumWindows / UIA / ApplyAccent / BitBlt completely (0.00% overhead!)
                    bool skipHiddenWork = !anyBarExposed && !emergedNow && !revealTriggeredNow && !configDirtyNow;
                    bool sampleDueNow = (_pendingSampleDueUtc != DateTime.MaxValue && nowUtc >= _pendingSampleDueUtc);
                    bool heavyDue = !skipHiddenWork && (
                        configDirtyNow || emergedNow || sampleDueNow || _adaptiveForceSample || _adaptiveSceneDirty
                        || (nowUtc - _lastHeavyTickUtc).TotalMilliseconds >= 2000);
                    bool lightAnimDue = !skipHiddenWork && !heavyDue && (wasAnimating || wasScrimFading);
                    bool topoChanged = false;

                    if (heavyDue)
                    {
                        _lastHeavyTickUtc = nowUtc;
                        bool hasMax;
                        long topoHash = ComputeWindowTopology(cfg.OpaqueOnMaximize, out hasMax);
                        topoChanged = (topoHash != _lastWindowTopologyHash);
                        _lastWindowTopologyHash = topoHash;
                        _lastHasMaximized = hasMax;

                        string baseStyle = (cfg.OpaqueOnMaximize && hasMax) ? "blur" : (cfg.Style ?? "transparent");
                        _lastResolvedStyle = baseStyle;
                        if (bars.Count > 0 && bars[0].TrayHwnd != IntPtr.Zero && !IsHungAppWindow(bars[0].TrayHwnd))
                        {
                            bool useImmediateEmergence = emergingAdaptiveNow || emergedNow;
                            bool preRevealSample = !primaryVisible && useImmediateEmergence;
                            if (UpdateAdaptiveContrastIfNeeded(bars[0].TrayHwnd, cfg, baseStyle, topoChanged, useImmediateEmergence, preRevealSample, nowUtc))
                                scrimFading = true;
                            if (useImmediateEmergence) _sampledThisEmergence = true;
                        }
                    }
                    else if (emergingAdaptiveNow && bars.Count > 0 && bars[0].TrayHwnd != IntPtr.Zero && !IsHungAppWindow(bars[0].TrayHwnd))
                    {
                        string baseStyle = (cfg.OpaqueOnMaximize && _lastHasMaximized) ? "blur" : (cfg.Style ?? "transparent");
                        _lastResolvedStyle = baseStyle;
                        if (UpdateAdaptiveContrastIfNeeded(bars[0].TrayHwnd, cfg, baseStyle, false, true, !primaryVisible, nowUtc))
                            scrimFading = true;
                        _sampledThisEmergence = true;
                    }
                    else if (lightAnimDue && wasScrimFading)
                    {
                        scrimFading = StepAdaptiveScrimFade();
                    }

                    // Independent lightweight WCA_ACCENT_POLICY keeper:
                    // Applies ONCE on style change or auto-hide slide-out (+ one settled confirm at 220ms),
                    // throttles event reasserts (>= 600ms) and uses a calm 2.5s keepalive so Windows 10 Shell_TrayWnd NEVER flickers!
                    if (anyBarExposed || revealTriggeredNow || configDirtyNow)
                    {
                        if (emergedNow || revealTriggeredNow)
                        {
                            Interlocked.Exchange(ref _pendingAccentConfirmUtcTicks, nowUtc.AddMilliseconds(220).Ticks);
                        }
                        string activeBaseStyle = (cfg.OpaqueOnMaximize && _lastHasMaximized) ? "blur" : (cfg.Style ?? "transparent");
                        _lastResolvedStyle = activeBaseStyle;
                        string effectiveStyle = ResolveAdaptiveAccentStyle(activeBaseStyle, _currentScrimAlpha);
                        int effectiveAlpha = ComputeAdaptiveAccentAlpha(activeBaseStyle, cfg.BackgroundAlpha, _currentScrimAlpha);
                        string accentKey = effectiveStyle + "|" + effectiveAlpha;

                        for (int bi = 0; bi < bars.Count; bi++)
                        {
                            var bar = bars[bi];
                            if (bar.TrayHwnd == IntPtr.Zero || IsHungAppWindow(bar.TrayHwnd)) continue;
                            bool barHidden = false;
                            if (!revealTriggeredNow)
                            {
                                RECT btr;
                                if (GetWindowRect(bar.TrayHwnd, out btr))
                                {
                                    var monScr = NativeDisplayHelper.GetMonitorBoundsForRect(
                                        btr.Left, btr.Top,
                                        Math.Max(btr.Left + 1, btr.Right),
                                        Math.Max(btr.Top + 1, btr.Bottom));
                                    barHidden = IsTaskbarHidden(btr, monScr);
                                }
                            }
                            string prevKey;
                            DateTime lastAccent;
                            bool styleChanged = !_lastAccentKey.TryGetValue(bar.TrayHwnd, out prevKey) || prevKey != accentKey;
                            double msSinceApply = _lastAccentApply.TryGetValue(bar.TrayHwnd, out lastAccent)
                                ? (nowUtc - lastAccent).TotalMilliseconds
                                : 99999.0;
                            bool barEmerging = (bi == 0 && (emergedNow || revealTriggeredNow)) || anyBarStartedSliding;
                            bool allowedReassert = reassertNow && (configDirtyNow || confirmDueNow || msSinceApply >= ReassertMinCooldownMs);
                            if (ShouldApplyAccentTick(barHidden, styleChanged, allowedReassert, barEmerging, msSinceApply, AccentKeepaliveIntervalMs))
                            {
                                ApplyAccent(bar.TrayHwnd, effectiveStyle, effectiveAlpha);
                                _lastAccentKey[bar.TrayHwnd] = accentKey;
                                _lastAccentApply[bar.TrayHwnd] = nowUtc;
                            }
                        }
                    }
                    else
                    {
                        Interlocked.Exchange(ref _pendingAccentConfirmUtcTicks, DateTime.MaxValue.Ticks);
                    }

                    if (heavyDue)
                    {
                        foreach (var bar in bars)
                        {
                            if (bar.TrayHwnd == IntPtr.Zero || IsHungAppWindow(bar.TrayHwnd)) continue;

                            // Circuit breaker ONLY backs off UIAutomation icon centering (NEVER blocks ApplyAccent!)
                            if (nowUtc < _circuitOpenUntilUtc) continue;

                            // Center taskbar buttons smoothly
                            if (bar.TaskListHwnd != IntPtr.Zero && bar.ParentHwnd != IntPtr.Zero)
                            {
                                if (cfg.CenterIcons)
                                {
                                    bool barEmerged = (bars.Count > 0 && bar.TrayHwnd == bars[0].TrayHwnd) ? emergedNow : false;
                                    if (UpdateCentering(bar, cfg, topoChanged, barEmerged, nowUtc, true))
                                        animating = true;
                                }
                                else
                                {
                                    double prev;
                                    if (!_currentXMap.TryGetValue(bar.TaskListHwnd, out prev) || Math.Abs(prev) > 0.5)
                                    {
                                        SetWindowPos(bar.TaskListHwnd, IntPtr.Zero, 0, 0, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
                                        _currentXMap[bar.TaskListHwnd] = 0;
                                    }
                                }
                            }
                        }
                    }
                    else if (lightAnimDue && wasAnimating && cfg.CenterIcons)
                    {
                        // Zero-EnumWindows / Zero-UIA fast path for smooth 60fps icon sliding
                        foreach (var bar in bars)
                        {
                            if (bar.TrayHwnd == IntPtr.Zero || bar.TaskListHwnd == IntPtr.Zero || bar.ParentHwnd == IntPtr.Zero) continue;
                            if (nowUtc < _circuitOpenUntilUtc) continue;
                            if (UpdateCentering(bar, cfg, false, false, nowUtc, false))
                                animating = true;
                        }
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("TaskbarBeautifier.WorkerLoop", diagEx); }

                // Optimal low-overhead wake cadence:
                // 16ms centering slide, 32ms smooth scrim fade, 350ms fullscreen game backoff, 25ms near hidden edge, 120ms away from edge, else 1500ms.
                wasAnimating = animating;
                wasScrimFading = scrimFading;
                var curCfg = _engine.Config.TaskbarBeauty;
                bool watchEdge = curCfg != null && curCfg.Enabled && curCfg.RevealOnFullscreenEdge && (curCfg.AutoHideTaskbar || _cachedSystemAutoHide);
                bool gameSuppressing = curCfg != null && curCfg.SkipEdgeRevealInGames && _gameFullscreenSuppressing;
                int edgeWaitMs = gameSuppressing
                    ? 350
                    : ((_cursorNearAutoHideEdge || _edgeHoverStartUtc != DateTime.MinValue) ? 25 : 120);
                int waitMs = animating ? 16 : (scrimFading ? 32 : (watchEdge ? edgeWaitMs : 1500));
                if (!animating && !scrimFading && _pendingSampleDueUtc != DateTime.MaxValue)
                {
                    int rem = (int)Math.Ceiling((_pendingSampleDueUtc - DateTime.UtcNow).TotalMilliseconds);
                    if (rem < 25) rem = 25;
                    if (rem < waitMs) waitMs = rem;
                }
                long nextConfirmTicks = Interlocked.Read(ref _pendingAccentConfirmUtcTicks);
                if (!animating && nextConfirmTicks != DateTime.MaxValue.Ticks)
                {
                    int rem = (int)Math.Ceiling((new DateTime(nextConfirmTicks, DateTimeKind.Utc) - DateTime.UtcNow).TotalMilliseconds);
                    if (rem < 25) rem = 25;
                    if (rem < waitMs) waitMs = rem;
                }
                changed.WaitOne(waitMs);
            }
            }
            finally
            {
                _running = false;
                DisposeAdaptiveSampler();
            }
        }

        private bool UpdateCentering(TaskbarHandles bar, TaskbarBeautyConfig cfg, bool topoChanged, bool primaryEmergedNow, DateTime nowUtc, bool allowMeasure)
        {
            RECT trayRect, parentRect, listRect;
            if (!GetWindowRect(bar.TrayHwnd, out trayRect)) return false;
            var scr = NativeDisplayHelper.GetMonitorBoundsForRect(
                trayRect.Left, trayRect.Top,
                Math.Max(trayRect.Left + 1, trayRect.Right),
                Math.Max(trayRect.Top + 1, trayRect.Bottom));
            bool fullyVisible = IsTaskbarFullyVisible(trayRect, scr);
            bool prevVisible;
            bool hadPrevVis = _wasFullyVisibleMap.TryGetValue(bar.TrayHwnd, out prevVisible);
            _wasFullyVisibleMap[bar.TrayHwnd] = fullyVisible;

            // NEVER measure UIA or shift TaskList while taskbar is auto-hidden or mid-slide (prevents bogus width & sideways icon drift!)
            if (!fullyVisible) return false;
            bool justEmerged = primaryEmergedNow || (hadPrevVis && !prevVisible);

            if (!GetWindowRect(bar.ParentHwnd, out parentRect)) return false;
            if (!GetWindowRect(bar.TaskListHwnd, out listRect)) return false;

            int trayW = trayRect.Right - trayRect.Left;
            int trayH = trayRect.Bottom - trayRect.Top;
            if (trayW <= trayH || trayW < 300) return false;

            int iconsWidth;
            bool hasCachedWidth = _cachedIconWidth.TryGetValue(bar.TaskListHwnd, out iconsWidth);
            DateTime lastCheck;
            double msSinceMeasure = _lastUiaMeasure.TryGetValue(bar.TaskListHwnd, out lastCheck)
                ? (nowUtc - lastCheck).TotalMilliseconds
                : 99999;

            // Measure via UIA ONLY when:
            // - First measurement, OR
            // - Visible window set actually added/removed a window (Z-order invariant! debounced >= 250ms), OR
            // - Relaxed 6000ms safety refresh (catches manual pin/unpin without hammering explorer.exe!)
            bool needMeasure = allowMeasure && (!hasCachedWidth
                || (topoChanged && msSinceMeasure >= 350)
                || (msSinceMeasure >= 8000));

            if (needMeasure)
            {
                int measured = MeasureButtonsWidthBatched(bar.TaskListHwnd, listRect);
                if (measured > 0)
                {
                    iconsWidth = measured;
                    _cachedIconWidth[bar.TaskListHwnd] = iconsWidth;
                }
                _lastUiaMeasure[bar.TaskListHwnd] = nowUtc;
            }

            if (iconsWidth <= 0) return false;

            int trayCenterScreenX = trayRect.Left + (trayW / 2);
            int desiredScreenLeft = trayCenterScreenX - (iconsWidth / 2) + cfg.HorizontalOffsetPx;

            int minScreenLeft = parentRect.Left;
            int maxScreenLeft = Math.Max(parentRect.Left, parentRect.Right - iconsWidth - 4);
            int clampedScreenLeft = Math.Max(minScreenLeft, Math.Min(maxScreenLeft, desiredScreenLeft));

            int targetRelX = clampedScreenLeft - parentRect.Left;
            if (targetRelX < 0) targetRelX = 0;

            int actualRelX = listRect.Left - parentRect.Left;
            // Snap immediately without slow drifting when taskbar just emerged from auto-hide!
            if (justEmerged)
            {
                _currentXMap[bar.TaskListHwnd] = targetRelX;
                if (Math.Abs(actualRelX - targetRelX) > 1)
                {
                    SetWindowPos(bar.TaskListHwnd, IntPtr.Zero, targetRelX, 0, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
                }
                return false;
            }

            double curX;
            if (!_currentXMap.TryGetValue(bar.TaskListHwnd, out curX))
            {
                curX = actualRelX;
            }

            double diff = targetRelX - curX;
            if (Math.Abs(diff) <= 1.2)
            {
                if (Math.Abs(actualRelX - targetRelX) > 2)
                {
                    SetWindowPos(bar.TaskListHwnd, IntPtr.Zero, targetRelX, 0, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
                }
                _currentXMap[bar.TaskListHwnd] = targetRelX;
                return false;
            }

            double nextX;
            bool stillAnimating = false;
            if (!cfg.SmoothAnimation || Math.Abs(diff) > 650)
            {
                nextX = targetRelX;
            }
            else
            {
                double speed = Math.Max(0.10, Math.Min(0.60, cfg.AnimationSpeed > 0 ? cfg.AnimationSpeed : 0.34));
                nextX = curX + diff * speed;
                if (Math.Abs(targetRelX - nextX) < 1.5)
                    nextX = targetRelX;
                else
                    stillAnimating = true;
            }

            _currentXMap[bar.TaskListHwnd] = nextX;
            SetWindowPos(bar.TaskListHwnd, IntPtr.Zero, (int)Math.Round(nextX), 0, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
            return stillAnimating;
        }

        private int MeasureButtonsWidthBatched(IntPtr taskListHwnd, RECT listRect)
        {
            if (IsHungAppWindow(taskListHwnd))
            {
                _circuitOpenUntilUtc = DateTime.UtcNow.AddSeconds(5);
                return 0;
            }
            bool sluggishOrFault;
            int width = MeasureButtonsWidthViaUiaNoInline(taskListHwnd, listRect, out sluggishOrFault);
            if (sluggishOrFault)
                _circuitOpenUntilUtc = DateTime.UtcNow.AddSeconds(5);
            return width;
        }

        [MethodImpl(MethodImplOptions.NoInlining)]
        private static void ClearUiaMeasurerNoInline(object measurer)
        {
            var m = measurer as UiaTaskbarMeasurer;
            if (m != null) m.Clear();
        }

        [MethodImpl(MethodImplOptions.NoInlining)]
        private int MeasureButtonsWidthViaUiaNoInline(IntPtr taskListHwnd, RECT listRect, out bool sluggishOrFault)
        {
            var m = _uiaMeasurer as UiaTaskbarMeasurer;
            if (m == null)
            {
                m = new UiaTaskbarMeasurer();
                _uiaMeasurer = m;
            }
            return m.Measure(taskListHwnd, listRect, out sluggishOrFault);
        }

        /// <summary>
        /// Isolated UIAutomation helper: only JIT-compiled &amp; loaded into the process when native Windows
        /// Shell_TrayWnd icon centering actually executes (zero UIAutomation*.dll load under WinRust topbar).
        /// </summary>
        private sealed class UiaTaskbarMeasurer
        {
            private readonly Dictionary<IntPtr, System.Windows.Automation.AutomationElement> _cachedRootMap =
                new Dictionary<IntPtr, System.Windows.Automation.AutomationElement>();
            private readonly System.Windows.Automation.CacheRequest _cacheReq;

            public UiaTaskbarMeasurer()
            {
                // Reusable CacheRequest: caches BoundingRectangle + ControlType + Name in 1 batched IPC call!
                // Filtering ControlType/Name excludes Windows 10's invisible trailing 49px ControlType.Custom placeholder!
                _cacheReq = new System.Windows.Automation.CacheRequest
                {
                    TreeScope = System.Windows.Automation.TreeScope.Element,
                    TreeFilter = System.Windows.Automation.Automation.ControlViewCondition,
                    AutomationElementMode = System.Windows.Automation.AutomationElementMode.None
                };
                _cacheReq.Add(System.Windows.Automation.AutomationElement.BoundingRectangleProperty);
                _cacheReq.Add(System.Windows.Automation.AutomationElement.ControlTypeProperty);
                _cacheReq.Add(System.Windows.Automation.AutomationElement.NameProperty);
            }

            public void Clear()
            {
                _cachedRootMap.Clear();
            }

            public int Measure(IntPtr taskListHwnd, RECT listRect, out bool sluggishOrFault)
            {
                sluggishOrFault = false;
                var sw = Stopwatch.StartNew();
                try
                {
                    System.Windows.Automation.AutomationElement root;
                    if (!_cachedRootMap.TryGetValue(taskListHwnd, out root) || root == null)
                    {
                        root = System.Windows.Automation.AutomationElement.FromHandle(taskListHwnd);
                        if (root == null) return 0;
                        _cachedRootMap[taskListHwnd] = root;
                    }

                    System.Windows.Automation.AutomationElementCollection children;
                    using (_cacheReq.Activate())
                    {
                        children = root.FindAll(System.Windows.Automation.TreeScope.Children, System.Windows.Automation.Condition.TrueCondition);
                    }

                    sw.Stop();
                    if (sw.ElapsedMilliseconds > 400)
                    {
                        // Explorer was sluggish -> back off 5 seconds so we NEVER pile onto a busy taskbar!
                        sluggishOrFault = true;
                    }

                    if (children == null || children.Count == 0) return 0;

                    double minLeft = double.MaxValue;
                    double maxRight = double.MinValue;
                    double fbMinLeft = double.MaxValue;
                    double fbMaxRight = double.MinValue;
                    int limit = Math.Min(children.Count, 80);

                    for (int i = 0; i < limit; i++)
                    {
                        try
                        {
                            var child = children[i];
                            Rect r = child.Cached.BoundingRectangle;
                            if (!r.IsEmpty && r.Width >= 8 && r.Width <= 420 && r.Height >= 16
                                && r.Left >= listRect.Left - 8 && r.Right <= listRect.Right + 8
                                && r.Top >= listRect.Top - 8 && r.Bottom <= listRect.Bottom + 8)
                            {
                                if (r.Left < fbMinLeft) fbMinLeft = r.Left;
                                if (r.Right > fbMaxRight) fbMaxRight = r.Right;

                                // Exclude Windows 10's invisible trailing 49px empty ControlType.Custom placeholder
                                // so icons center accurately instead of shifting 25px left!
                                var ct = child.Cached.ControlType;
                                string nm = child.Cached.Name;
                                bool isRealButton = (ct == System.Windows.Automation.ControlType.Button
                                    || ct == System.Windows.Automation.ControlType.MenuItem)
                                    && !string.IsNullOrWhiteSpace(nm);
                                if (isRealButton)
                                {
                                    if (r.Left < minLeft) minLeft = r.Left;
                                    if (r.Right > maxRight) maxRight = r.Right;
                                }
                            }
                        }
                        catch (Exception diagEx) { DiagLog.Swallow("TaskbarBeautifier.MeasureButtonsWidthBatched", diagEx); }
                    }

                    if (!(maxRight > minLeft && minLeft < double.MaxValue))
                    {
                        minLeft = fbMinLeft;
                        maxRight = fbMaxRight;
                    }

                    if (maxRight > minLeft && minLeft < double.MaxValue)
                    {
                        int w = (int)Math.Round(maxRight - minLeft);
                        int maxAllowed = Math.Max(48, listRect.Right - listRect.Left);
                        return Math.Min(w, maxAllowed);
                    }
                }
                catch (Exception diagEx)
                {
                    DiagLog.Swallow("TaskbarBeautifier.UiaTaskbarMeasurer", diagEx);
                    _cachedRootMap.Remove(taskListHwnd);
                    sluggishOrFault = true;
                }
                return 0;
            }
        }

        private static void ApplyAccent(IntPtr hwnd, string style, int alphaPercent)
        {
            if (hwnd == IntPtr.Zero) return;
            var accent = new AccentPolicy();
            uint a = (uint)Math.Max(0, Math.Min(255, (int)Math.Round(alphaPercent * 2.55)));
            uint darkTint = (a << 24) | 0x001B100B; // AABBGGRR

            if (style == "transparent")
            {
                accent.AccentState = ACCENT_ENABLE_TRANSPARENTGRADIENT;
                accent.AccentFlags = 2;
                accent.GradientColor = (a > 0) ? darkTint : 0x00000000;
            }
            else if (style == "blur")
            {
                accent.AccentState = ACCENT_ENABLE_BLURBEHIND;
                accent.AccentFlags = 2;
                accent.GradientColor = darkTint;
            }
            else if (style == "acrylic")
            {
                accent.AccentState = ACCENT_ENABLE_ACRYLICBLURBEHIND;
                accent.AccentFlags = 2;
                accent.GradientColor = a < 16 ? ((16u << 24) | 0x001B100B) : darkTint;
            }
            else if (style == "translucent")
            {
                accent.AccentState = ACCENT_ENABLE_GRADIENT;
                accent.AccentFlags = 2;
                accent.GradientColor = darkTint;
            }
            else
            {
                accent.AccentState = ACCENT_DISABLED;
                accent.AccentFlags = 0;
                accent.GradientColor = 0;
            }

            int size = Marshal.SizeOf(accent);
            IntPtr ptr = Marshal.AllocHGlobal(size);
            try
            {
                Marshal.StructureToPtr(accent, ptr, false);
                var data = new WindowCompositionAttributeData
                {
                    Attribute = WCA_ACCENT_POLICY,
                    SizeOfData = size,
                    Data = ptr
                };
                SetWindowCompositionAttribute(hwnd, ref data);
            }
            finally
            {
                Marshal.FreeHGlobal(ptr);
            }
        }

        public void Dispose()
        {
            StopAndRestore();
        }
    }
}
