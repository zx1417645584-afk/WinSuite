using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Interop;
using Microsoft.Win32;

namespace DeskPilot
{
    public static partial class Program
    {
        public const string GracefulExitEventName = "DeskPilot_GracefulExit_Event";
        public const string ShowConsoleEventName = "DeskPilot_ShowConsole_Event";

        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        private static extern uint RegisterWindowMessageW(string lpString);

        [DllImport("user32.dll")]
        private static extern bool AllowSetForegroundWindow(uint dwProcessId);

        [DllImport("user32.dll")]
        private static extern int GetGuiResources(IntPtr hProcess, int uiFlags);

        private const int GR_GDIOBJECTS = 0;
        private const int GR_USEROBJECTS = 1;
        private const int GR_GDIOBJECTS_PEAK = 2;
        private const int GR_USEROBJECTS_PEAK = 4;

        [DllImport("user32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static extern bool RegisterHotKey(IntPtr hWnd, int id, uint fsModifiers, uint vk);

        [DllImport("user32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static extern bool UnregisterHotKey(IntPtr hWnd, int id);

        [DllImport("user32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static extern bool AddClipboardFormatListener(IntPtr hwnd);

        [DllImport("user32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static extern bool RemoveClipboardFormatListener(IntPtr hwnd);

        private const int WM_HOTKEY = 0x0312;
        private const int WM_CLIPBOARDUPDATE = 0x031D;
        private const int HOTKEY_SCREENSHOT_TRANSLATE_ID = 0x4450;
        private const int HOTKEY_RADIAL_MENU_ID = 0x4451;
        private const int HOTKEY_DOCK_SUMMON_ID = 0x4452;
        private const int HOTKEY_CLIPBOARD_HISTORY_ID = 0x4453;
        private const int HOTKEY_QUICK_SEARCH_ID = 0x4454;
        private const uint MOD_ALT = 0x0001;
        private const uint MOD_CONTROL = 0x0002;
        private const uint MOD_SHIFT = 0x0004;
        private const uint MOD_NOREPEAT = 0x4000;
        private static bool _translateHotkeyRegistered;
        private static bool _radialHotkeyRegistered;
        private static bool _dockHotkeyRegistered;
        private static bool _clipboardHotkeyRegistered;
        private static bool _quickSearchHotkeyRegistered;
        private static bool _clipboardListenerActive;
        private static string _translateHotkeyError = "";
        private static string _radialHotkeyError = "";
        private static string _clipboardHotkeyError = "";
        private static string _quickSearchHotkeyError = "";
        private static int _hotkeyRetryVersion;
        private static readonly List<ScreenshotTranslatePopupWindow> _translatePopups = new List<ScreenshotTranslatePopupWindow>();
        private static ClipboardHistoryService _clipboardService;
        private static DesktopQuickHideService _quickHideService;
        private static string _lastTaskbarSyncSig;
        private static string _lastNativeWpSyncSig;
        private static string _lastAuxHotkeySig;
        private static string _lastTopBarHideSig;

        private static ConsoleHotkeyStatus _cachedHostHotkeyStatus;
        private static long _cachedHostHotkeyTicks;

        public static bool IsConsoleHostMode { get { return _isConsoleHostProcess; } }

        internal static void InvalidateHostHotkeyStatusCache()
        {
            _cachedHostHotkeyTicks = 0;
            _cachedHostHotkeyStatus = null;
        }

        internal static ConsoleHotkeyStatus GetHostHotkeyStatusCached(bool forceRefresh = false)
        {
            if (!IsConsoleHostMode) return null;
            long now = System.Diagnostics.Stopwatch.GetTimestamp();
            if (!forceRefresh && _cachedHostHotkeyStatus != null && _cachedHostHotkeyTicks > 0)
            {
                double ageMs = (now - _cachedHostHotkeyTicks) * 1000.0 / System.Diagnostics.Stopwatch.Frequency;
                if (ageMs >= 0.0 && ageMs < 450.0)
                    return _cachedHostHotkeyStatus;
            }
            var fresh = ConsoleHostIpc.QueryResidentHotkeyStatus(150);
            if (fresh != null)
            {
                _cachedHostHotkeyStatus = fresh;
                _cachedHostHotkeyTicks = now;
            }
            return _cachedHostHotkeyStatus;
        }

        internal static void TriggerLaunchpadViaHostOrLocal()
        {
            if (IsConsoleHostMode || ConsoleHostIpc.IsConnected)
            {
                ConsoleHostIpc.SendToResidentAsync(new ConsoleIpcMessage { Command = ConsoleIpcCommand.TriggerLaunchpad }, 200);
                return;
            }
            TriggerLaunchpadNow();
        }

        internal static void TriggerClipboardViaHostOrLocal()
        {
            if (IsConsoleHostMode || ConsoleHostIpc.IsConnected)
            {
                ConsoleHostIpc.SendToResidentAsync(new ConsoleIpcMessage { Command = ConsoleIpcCommand.OpenClipboard }, 200);
                return;
            }
            TriggerClipboardHistoryNow();
        }

        internal static void ClearClipboardViaHostOrLocal(bool clearAll)
        {
            if (IsConsoleHostMode || ConsoleHostIpc.IsConnected)
            {
                ConsoleHostIpc.SendToResidentAsync(new ConsoleIpcMessage
                {
                    Command = ConsoleIpcCommand.ClearClipboardHistory,
                    Action = clearAll ? "all" : "unpinned"
                }, 250);
                return;
            }
            ClearClipboardHistory(clearAll);
        }

        internal static void TriggerQuickSearchViaHostOrLocal()
        {
            if (IsConsoleHostMode || ConsoleHostIpc.IsConnected)
            {
                ConsoleHostIpc.SendToResidentAsync(new ConsoleIpcMessage { Command = ConsoleIpcCommand.OpenQuickSearch }, 200);
                return;
            }
            TriggerQuickSearchNow();
        }

        internal static void TriggerRadialMenuViaHostOrLocal()
        {
            if (IsConsoleHostMode || ConsoleHostIpc.IsConnected)
            {
                ConsoleHostIpc.SendToResidentAsync(new ConsoleIpcMessage { Command = ConsoleIpcCommand.TriggerRadialMenu }, 200);
                return;
            }
            TriggerRadialMenuNow();
        }

        public static bool IsTranslateHotkeyRegistered
        {
            get
            {
                if (IsConsoleHostMode)
                {
                    var st = GetHostHotkeyStatusCached();
                    return st != null && st.TranslateRegistered;
                }
                return _translateHotkeyRegistered;
            }
        }
        public static string TranslateHotkeyError
        {
            get
            {
                if (IsConsoleHostMode)
                {
                    var st = GetHostHotkeyStatusCached();
                    return st != null ? (st.TranslateError ?? "") : "";
                }
                return _translateHotkeyError ?? "";
            }
        }
        public static bool IsRadialHotkeyRegistered
        {
            get
            {
                if (IsConsoleHostMode)
                {
                    var st = GetHostHotkeyStatusCached();
                    return st != null && st.RadialRegistered;
                }
                return _radialHotkeyRegistered;
            }
        }
        public static string RadialHotkeyError
        {
            get
            {
                if (IsConsoleHostMode)
                {
                    var st = GetHostHotkeyStatusCached();
                    return st != null ? (st.RadialError ?? "") : "";
                }
                return _radialHotkeyError ?? "";
            }
        }
        public static bool IsClipboardHotkeyRegistered
        {
            get
            {
                if (IsConsoleHostMode)
                {
                    var st = GetHostHotkeyStatusCached();
                    return st != null && st.ClipboardRegistered;
                }
                return _clipboardHotkeyRegistered;
            }
        }
        public static string ClipboardHotkeyError
        {
            get
            {
                if (IsConsoleHostMode)
                {
                    var st = GetHostHotkeyStatusCached();
                    return st != null ? (st.ClipboardError ?? "") : "";
                }
                return _clipboardHotkeyError ?? "";
            }
        }
        public static bool IsQuickSearchHotkeyRegistered
        {
            get
            {
                if (IsConsoleHostMode)
                {
                    var st = GetHostHotkeyStatusCached();
                    return st != null && st.QuickSearchRegistered;
                }
                return _quickSearchHotkeyRegistered;
            }
        }
        public static string QuickSearchHotkeyError
        {
            get
            {
                if (IsConsoleHostMode)
                {
                    var st = GetHostHotkeyStatusCached();
                    return st != null ? (st.QuickSearchError ?? "") : "";
                }
                return _quickSearchHotkeyError ?? "";
            }
        }

        private static Mutex _singleInstanceMutex;
        private static EventWaitHandle _gracefulExitEvent;
        private static RegisteredWaitHandle _gracefulExitWait;
        private static EventWaitHandle _showConsoleEvent;
        private static RegisteredWaitHandle _showConsoleWait;
        private static EventHandler _displayChangedHandler;
        private static uint _wmTaskbarCreated;

        private static DesktopEngine _engine;
        private static AutoWatcherDaemon _daemon;
        private static TaskbarBeautifier _taskbarBeautifier;
        private static NativeWallpaperEngine _nativeWallpaper;
        private static DockBarWindow _dockWindow;
        private static TopSystemBarWindow _topSystemBar;
        private static MainWindow _mainWindow;
        private static HwndSource _events;
        private static SystemStateMonitor _monitor;
        private static long coveredSince;
        private static int nativeVersion;
        private static readonly object nativeSync = new object();

        private static readonly List<IntPtr> _overlaySyncHandles = new List<IntPtr>(24);
        private static int _displayDebounceVersion;
        private static int _workAreaDebounceVersion;
        private static int _sysIconToggleVersion;
        private static int _explorerRestartVersion;
        private const int WM_SETTINGCHANGE = 0x001A;
        private const int SPI_SETDESKWALLPAPER = 0x0014;
        private const int SPI_SETWORKAREA = 0x002F;

        private static void SyncAllDesktopOverlaysZOrderNow(bool includeFullscreenCheck, bool refreshDockIndicators)
        {
            _overlaySyncHandles.Clear();
            if (_zoneFrames.Count > 0)
            {
                for (int zi = 0; zi < _zoneFrames.Count; zi++)
                    _zoneFrames[zi].CollectOverlayHandles(_overlaySyncHandles);
            }
            if (_topSystemBar != null)
            {
                if (includeFullscreenCheck) _topSystemBar.CheckFullscreen(_overlaySyncHandles);
                else if (_engine.Config.TopSystemBar == null || !string.Equals(_engine.Config.TopSystemBar.LayerMode, "topmost", StringComparison.OrdinalIgnoreCase))
                {
                    IntPtr th = new WindowInteropHelper(_topSystemBar).Handle;
                    if (th != IntPtr.Zero) _overlaySyncHandles.Add(th);
                }
            }
            if (_dockWindow != null)
            {
                if (includeFullscreenCheck) _dockWindow.CheckFullscreen(_overlaySyncHandles);
                else if (_engine.Config.Dock == null || !string.Equals(_engine.Config.Dock.LayerMode, "topmost", StringComparison.OrdinalIgnoreCase))
                {
                    IntPtr dh = new WindowInteropHelper(_dockWindow).Handle;
                    if (dh != IntPtr.Zero) _overlaySyncHandles.Add(dh);
                }
                if (refreshDockIndicators) _dockWindow.RefreshRunningIndicators();
            }
            Win32Desktop.SyncDesktopOverlaysZOrder(_overlaySyncHandles);
        }

        private static void UpdateDesktopState(bool unavailable, bool battery, bool eventDriven)
        {
            if (_reallyExiting || _engine.Config.NativeWallpaper == null) return;
            _taskbarBeautifier.OnDesktopState(unavailable);
            if (!unavailable)
            {
                // Only wake AdaptiveContrast on true OS window/focus/geometry events — NEVER on 2.5s fallback or 240ms confirming ticks!
                if (eventDriven) _taskbarBeautifier.NotifySceneChanged();
                SyncAllDesktopOverlaysZOrderNow(true, eventDriven);
                WinRustCompat.TryReapZombieRustSettingsAsync();
            }
            bool check = _nativeWallpaper.NeedsVisibilityCheck ||
                (WallpaperEngineController.NeedsVisibilityCheck && _engine.Config.NativeWallpaper.PauseOnOccluded) ||
                (_quickHideService != null) ||
                SharedWallpaperTextureHub.HasActiveConsumers;
            bool covered = false;
            if (check && !unavailable)
            {
                try { covered = NativeWallpaperEngine.IsDesktopCovered(); } catch (Exception diagEx) { DiagLog.Swallow("Program.UpdateDesktopState", diagEx); }
            }
            long now = System.Diagnostics.Stopwatch.GetTimestamp();
            if (!covered) coveredSince = 0;
            else if (coveredSince == 0) coveredSince = now;
            bool sustained = covered && (now - coveredSince) >= System.Diagnostics.Stopwatch.Frequency / 2;
            DesktopActivityState prevGovState = DesktopResourceGovernor.CurrentState;
            DesktopActivityState nextGovState = DesktopResourceGovernor.UpdateObservation(unavailable, sustained);
            bool yieldActive = unavailable || sustained;
            bool deepYield = yieldActive || nextGovState == DesktopActivityState.DeepStandby;
            _nativeWallpaper.UpdateDesktopState(unavailable, sustained, battery);
            WallpaperEngineController.SetCovered(unavailable || (sustained && _engine.Config.NativeWallpaper.PauseOnOccluded));
            if (_quickHideService != null) _quickHideService.SetDesktopCovered(yieldActive);
            ZoneFrameWindow.SetGlobalSuspended(yieldActive || nextGovState == DesktopActivityState.ForegroundYield || nextGovState == DesktopActivityState.DeepStandby);
            SharedWallpaperTextureHub.SetSuspended(deepYield);
            if (!deepYield && (prevGovState == DesktopActivityState.ForegroundYield || prevGovState == DesktopActivityState.DeepStandby)
                && (nextGovState == DesktopActivityState.ActiveDesktop || nextGovState == DesktopActivityState.IdleDesktop))
            {
                SharedWallpaperTextureHub.NotifyDesktopBecameActive();
            }
            SystemMediaService.SetSuspended(deepYield);
        }

        private static void ScheduleNativeSync()
        {
            if (_engine.Config.NativeWallpaper == null) _engine.Config.NativeWallpaper = new NativeWallpaperConfig();
            var cfg = _engine.Config.NativeWallpaper;
            int version = Interlocked.Increment(ref nativeVersion);
            Task.Run(delegate
            {
                lock (nativeSync)
                {
                    if (_reallyExiting || version != nativeVersion) return;
                    _nativeWallpaper.SyncWithConfig(cfg);
                }
                if (_reallyExiting || Application.Current == null) return;
                Application.Current.Dispatcher.BeginInvoke(new Action(delegate
                {
                    if (_reallyExiting || version != nativeVersion) return;
                    _monitor.Notify();
                    if (_mainWindow != null && _mainWindow.IsVisible && cfg.Enabled)
                        _mainWindow.RefreshWallpaperTabIfActive();
                    else if (_mainWindow == null && cfg.Enabled)
                        NotifyConsoleChildIfRunning(new ConsoleIpcMessage { Command = ConsoleIpcCommand.RefreshTab, TabIndex = 7 });
                }));
            });
        }

        private static MainWindow ConsoleWindow()
        {
            if (_mainWindow != null) return _mainWindow;
            var window = new MainWindow(_engine, _daemon, _taskbarBeautifier, _nativeWallpaper,
                ExitApplication, RebuildTrayMenu, SyncDesktopZoneFrames, SyncBeautyModules,
                delegate { TriggerScreenshotTranslate(true); },
                SyncTranslateHotkey,
                TryRecycleIdleMainWindow);
            window.Closing += delegate(object sender, System.ComponentModel.CancelEventArgs e)
            {
                if (_reallyExiting || _recyclingMainWindow) return;
                e.Cancel = true;
                window.Hide();
            };
            _mainWindow = window;
            return window;
        }

        [System.Runtime.CompilerServices.MethodImpl(System.Runtime.CompilerServices.MethodImplOptions.NoInlining)]
        private static void CloseMainWindowDetached(MainWindow w)
        {
            if (w != null) w.Close();
        }

        private static void TryRecycleIdleMainWindow()
        {
            if (_reallyExiting || _recyclingMainWindow || _mainWindow == null) return;
            if (!_mainWindow.CanDisposeWhenHidden()) return;
            var w = _mainWindow;
            _recyclingMainWindow = true;
            try
            {
                _mainWindow = null;
                CloseMainWindowDetached(w);
                w = null;
                ImageResources.TrimHidden();
                DesktopResourceGovernor.CompactOnce("MainWindowRecycled");
            }
            catch (Exception diagEx) { DiagLog.Swallow("Program.TryRecycleIdleMainWindow", diagEx); }
            finally
            {
                _recyclingMainWindow = false;
            }
        }

        internal static void MarkConsoleOpenRequested(int tabIndex)
        {
            _lastRequestedConsoleTab = (tabIndex >= 0 && tabIndex <= 8) ? tabIndex : 0;
            _lastConsoleOpenRequestUtc = DateTime.UtcNow;
        }

        internal static void OpenConsoleWindowToTab(int tabIndex)
        {
            int safeTab = (tabIndex >= 0 && tabIndex <= 9) ? tabIndex : 0;
            MarkConsoleOpenRequested(safeTab);
            ConsoleWindow().OpenToTab(safeTab);
        }

        private static NativeTrayIcon _tray;
        private static readonly List<ZoneFrameWindow> _zoneFrames = new List<ZoneFrameWindow>();
        private static volatile bool _reallyExiting;
        private static bool _recyclingMainWindow;
        private static int _renderRecoveryTriggered;
        private static volatile bool _handedOffToRecovery;
        private static int _recoveryCount;
        private static long _recoveryTimestampUnix;
        private static DateTime _lastConsoleOpenRequestUtc = DateTime.MinValue;
        private static int _lastRequestedConsoleTab = 0;

        private static long GetUtcUnixSeconds()
        {
            return (long)(DateTime.UtcNow - new DateTime(1970, 1, 1, 0, 0, 0, DateTimeKind.Utc)).TotalSeconds;
        }

        private static int QueryCurrentGdiCount()
        {
            try
            {
                using (var proc = System.Diagnostics.Process.GetCurrentProcess())
                {
                    return GetGuiResources(proc.Handle, GR_GDIOBJECTS);
                }
            }
            catch { return -1; }
        }

        private static string FormatProcessHealthSummary()
        {
            try
            {
                using (var proc = System.Diagnostics.Process.GetCurrentProcess())
                {
                    int gdi = GetGuiResources(proc.Handle, GR_GDIOBJECTS);
                    int gdiPeak = GetGuiResources(proc.Handle, GR_GDIOBJECTS_PEAK);
                    int usr = GetGuiResources(proc.Handle, GR_USEROBJECTS);
                    int usrPeak = GetGuiResources(proc.Handle, GR_USEROBJECTS_PEAK);
                    double wsMb = proc.WorkingSet64 / (1024.0 * 1024.0);
                    double privMb = proc.PrivateMemorySize64 / (1024.0 * 1024.0);
                    return string.Format("GDI={0}/{1} USER={2}/{3} WS={4:0.0}MB Priv={5:0.0}MB",
                        gdi, gdiPeak, usr, usrPeak, wsMb, privMb);
                }
            }
            catch { return ""; }
        }

        internal static bool IsFatalWpfRenderException(Exception ex, int currentGdiCount = -1)
        {
            if (ex == null) return false;
            var stack = new Stack<Exception>();
            stack.Push(ex);
            while (stack.Count > 0)
            {
                Exception cur = stack.Pop();
                if (cur == null) continue;
                var agg = cur as AggregateException;
                if (agg != null && agg.InnerExceptions != null)
                {
                    for (int i = 0; i < agg.InnerExceptions.Count; i++)
                        stack.Push(agg.InnerExceptions[i]);
                }
                else if (cur.InnerException != null)
                {
                    stack.Push(cur.InnerException);
                }

                string trace = cur.StackTrace ?? "";
                bool isRenderStack = trace.IndexOf("DUCE.Channel", StringComparison.Ordinal) >= 0
                    || trace.IndexOf("HwndTarget.UpdateWindow", StringComparison.Ordinal) >= 0
                    || trace.IndexOf("MediaContext.NotifyPartitionIsZombie", StringComparison.Ordinal) >= 0
                    || trace.IndexOf("MediaContext.RenderMessageHandlerCore", StringComparison.Ordinal) >= 0
                    || trace.IndexOf("MILUpdateSystemParametersInfo", StringComparison.Ordinal) >= 0;

                var comEx = cur as COMException;
                if (comEx != null)
                {
                    int hr = comEx.ErrorCode;
                    if (hr == unchecked((int)0x88980406) || hr == unchecked((int)0x88980404) || hr == unchecked((int)0x88980003))
                        return true;
                    if (hr == unchecked((int)0x8007000E) && isRenderStack)
                        return true;
                }

                if (cur is OutOfMemoryException)
                {
                    if (isRenderStack) return true;
                    if (currentGdiCount >= 8500) return true;
                }

                if (cur is System.ComponentModel.Win32Exception && currentGdiCount >= 8500)
                {
                    if (isRenderStack
                        || trace.IndexOf("HwndTarget", StringComparison.Ordinal) >= 0
                        || trace.IndexOf("HwndWrapper", StringComparison.Ordinal) >= 0)
                        return true;
                }
            }
            return false;
        }

        internal static bool TryBuildRecoveryArgs(
            int currentPid,
            int prevRecoveryCount,
            long prevRecoveryUnixSec,
            long nowUnixSec,
            bool openConsole,
            int tabIndex,
            out string arguments,
            out bool useSoftwareRender)
        {
            arguments = "";
            useSoftwareRender = false;
            bool withinWindow = prevRecoveryUnixSec > 0 && nowUnixSec >= prevRecoveryUnixSec && (nowUnixSec - prevRecoveryUnixSec) <= 600;
            int nextCount = withinWindow ? (prevRecoveryCount + 1) : 1;
            if (nextCount > 2) return false;

            useSoftwareRender = nextCount >= 2;
            int safeTab = (tabIndex >= 0 && tabIndex <= 8) ? tabIndex : 0;
            var parts = new List<string>();
            parts.Add("--wait-pid");
            parts.Add(currentPid.ToString(System.Globalization.CultureInfo.InvariantCulture));
            parts.Add("--recovery-count");
            parts.Add(nextCount.ToString(System.Globalization.CultureInfo.InvariantCulture));
            parts.Add("--recovery-ts");
            parts.Add(nowUnixSec.ToString(System.Globalization.CultureInfo.InvariantCulture));
            if (useSoftwareRender) parts.Add("--software-render");
            if (openConsole)
            {
                parts.Add("--open-tab");
                parts.Add(safeTab.ToString(System.Globalization.CultureInfo.InvariantCulture));
            }
            else
            {
                parts.Add("--tray");
            }
            arguments = string.Join(" ", parts.ToArray());
            return true;
        }

        internal static void HandleFatalWpfRenderException(string source, Exception ex)
        {
            if (_reallyExiting) return;
            if (Interlocked.CompareExchange(ref _renderRecoveryTriggered, 1, 0) != 0) return;

            bool wantOpen = (_mainWindow != null && _mainWindow.IsVisible)
                || (DateTime.UtcNow - _lastConsoleOpenRequestUtc).TotalSeconds <= 10.0;
            int tab = _lastRequestedConsoleTab;
            int pid = 0;
            try
            {
                using (var cur = System.Diagnostics.Process.GetCurrentProcess()) { pid = cur.Id; }
            }
            catch (Exception diagEx) { DiagLog.Swallow("Program.HandleFatalWpfRenderException", diagEx); }

            string recoveryArgs;
            bool useSw;
            long nowUnix = GetUtcUnixSeconds();
            bool canRecover = TryBuildRecoveryArgs(pid, _recoveryCount, _recoveryTimestampUnix, nowUnix, wantOpen, tab, out recoveryArgs, out useSw);
            bool spawned = false;

            if (canRecover)
            {
                try
                {
                    string exePath = Environment.ProcessPath;
                    if (!string.IsNullOrEmpty(exePath) && File.Exists(exePath))
                    {
                        var psi = new System.Diagnostics.ProcessStartInfo
                        {
                            FileName = exePath,
                            Arguments = recoveryArgs,
                            UseShellExecute = false,
                            WorkingDirectory = Path.GetDirectoryName(exePath)
                        };
                        var child = System.Diagnostics.Process.Start(psi);
                        if (child != null)
                        {
                            spawned = true;
                            try { child.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("Program.HandleFatalWpfRenderException", diagEx); }
                        }
                    }
                }
                catch { spawned = false; }
            }

            LogCrash(source + (spawned ? " -> AutoRecover(" + (useSw ? "Software" : "Hardware") + ")" : " -> FatalExit"), ex);

            if (spawned)
            {
                _handedOffToRecovery = true;
                ExitApplicationInternal(true);
            }
            else
            {
                ExitApplicationInternal(false);
            }
        }

        private static int ParseIntArg(string[] args, string flag, int fallback)
        {
            if (args == null) return fallback;
            for (int i = 0; i < args.Length - 1; i++)
            {
                if (string.Equals(args[i], flag, StringComparison.OrdinalIgnoreCase))
                {
                    int val;
                    if (int.TryParse(args[i + 1], out val)) return val;
                }
            }
            return fallback;
        }

        private static long ParseLongArg(string[] args, string flag, long fallback)
        {
            if (args == null) return fallback;
            for (int i = 0; i < args.Length - 1; i++)
            {
                if (string.Equals(args[i], flag, StringComparison.OrdinalIgnoreCase))
                {
                    long val;
                    if (long.TryParse(args[i + 1], out val)) return val;
                }
            }
            return fallback;
        }

        private static void WaitForPreviousProcessIfNeeded(int waitPid)
        {
            if (waitPid <= 0) return;
            try
            {
                using (var prev = System.Diagnostics.Process.GetProcessById(waitPid))
                {
                    if (prev != null && !prev.HasExited)
                    {
                        prev.WaitForExit(5000);
                    }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("Program.WaitForPreviousProcessIfNeeded", diagEx); }
        }

        [STAThread]
        public static void Main(string[] args)
        {
            // CRITICAL: Must run BEFORE any Screen / WPF call so Windows never bitmap-stretches DeskPilot on 125%/150%/200% DPI monitors!
            Win32Desktop.EnablePerMonitorDpiAwareness();

            // Support "--exit" CLI trigger for clean cross-process shutdown
            if (args != null && args.Any(a => string.Equals(a, "--exit", StringComparison.OrdinalIgnoreCase)))
            {
                TrySignalGracefulExit();
                return;
            }

            // Support zero-restart on-demand elevated cleanup helper (for HKLM / SYSTEM-ACL ghost keys & Program Files)
            if (args != null && args.Length >= 2 && string.Equals(args[0], "--elevated-clean", StringComparison.OrdinalIgnoreCase))
            {
                UninstallerEngine.RunElevatedCleanupPlan(args[1]);
                return;
            }

            // Support zero-restart on-demand elevated software mover (for Program Files NTFS junction relocation & undo)
            if (args != null && args.Length >= 2 && string.Equals(args[0], "--elevated-move", StringComparison.OrdinalIgnoreCase))
            {
                SoftwareMoveEngine.RunElevatedMovePlan(args[1]);
                return;
            }

            var launchOpts = ConsoleLaunchOptions.Parse(args);
            if (launchOpts.IsConsoleHost)
            {
                RunConsoleHostMode(launchOpts);
                return;
            }

            // M3: delegate default resident launch to pure-Rust `deskpilot-host.exe` when bundled
            // (pass `--legacy-resident` to explicitly force the legacy full-.NET resident host).
            if (!launchOpts.LegacyResident && launchOpts.WaitPid <= 0
                && ConsoleHostIpc.TryDelegateToRustHost(AppContext.BaseDirectory, launchOpts))
            {
                return;
            }

            _recoveryCount = launchOpts.RecoveryCount;
            _recoveryTimestampUnix = launchOpts.RecoveryTs;
            int waitPid = launchOpts.WaitPid;
            int openTabArg = launchOpts.OpenTab;
            bool forceSoftwareRender = launchOpts.SoftwareRender;
            _forceSoftwareRender = forceSoftwareRender;
            if (forceSoftwareRender)
            {
                try { System.Windows.Media.RenderOptions.ProcessRenderMode = RenderMode.SoftwareOnly; } catch (Exception diagEx) { DiagLog.Swallow("Program.Main", diagEx); }
            }
            if (waitPid > 0)
            {
                WaitForPreviousProcessIfNeeded(waitPid);
            }

            // Hard dual-host boundary guard: NEVER silently spawn a second WPF resident overlay layer
            // competing with an already-running pure-Rust `deskpilot-host.exe`!
            if (ConsoleHostIpc.IsRustHostMutexPresent())
            {
                if (!launchOpts.StartTray)
                {
                    int targetTab = (openTabArg >= 0 && openTabArg <= 9) ? openTabArg : 0;
                    TrySignalShowConsole(targetTab);
                }
                return;
            }

            bool createdNew = false;
            int maxMutexTries = waitPid > 0 ? 25 : 1;
            for (int attempt = 0; attempt < maxMutexTries; attempt++)
            {
                _singleInstanceMutex = new Mutex(true, "Global\\DeskPilot_Native_SingleInstance", out createdNew);
                if (createdNew) break;
                try { _singleInstanceMutex.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("Program.Main", diagEx); }
                _singleInstanceMutex = null;
                if (attempt + 1 < maxMutexTries) Thread.Sleep(150);
            }
            if (!createdNew)
            {
                int targetTab = (openTabArg >= 0 && openTabArg <= 9) ? openTabArg : 0;
                if (!TrySignalShowConsole(targetTab))
                {
                    MessageBox.Show("DeskPilot 已在后台运行，请点击右下角系统托盘图标打开控制台。", "DeskPilot", MessageBoxButton.OK, MessageBoxImage.Information);
                }
                return;
            }

            var app = new Application { ShutdownMode = ShutdownMode.OnExplicitShutdown };
            app.SessionEnding += delegate { ExitApplication(); };

            // Global Crash Safety Nets: ALWAYS restore native taskbar & log stack trace before terminating!
            AppDomain.CurrentDomain.UnhandledException += delegate(object s, UnhandledExceptionEventArgs e)
            {
                LogCrash("AppDomain.UnhandledException", e.ExceptionObject as Exception);
                if (!_handedOffToRecovery) EmergencyRestoreOsState();
            };
            app.DispatcherUnhandledException += delegate(object s, System.Windows.Threading.DispatcherUnhandledExceptionEventArgs e)
            {
                int curGdi = QueryCurrentGdiCount();
                if (IsFatalWpfRenderException(e.Exception, curGdi))
                {
                    e.Handled = true;
                    HandleFatalWpfRenderException("DispatcherUnhandledException", e.Exception);
                    return;
                }
                LogCrash("DispatcherUnhandledException", e.Exception);
                // Keep app alive cleanly for non-fatal UI exceptions instead of leaving OS state half-dirty
                e.Handled = true;
            };
            TaskScheduler.UnobservedTaskException += delegate(object s, UnobservedTaskExceptionEventArgs e)
            {
                LogCrash("UnobservedTaskException", e.Exception);
                e.SetObserved();
            };

            _engine = new DesktopEngine();
            _wmTaskbarCreated = RegisterWindowMessageW("TaskbarCreated");

            // Listen for cross-process graceful exit signal (from DeskPilot-Setup.exe upgrade or Uninstall.exe!)
            // 0% idle CPU via kernel RegisteredWaitHandle; ensures native taskbar is 100% cleanly restored before exiting!
            try
            {
                bool evtNew;
                _gracefulExitEvent = new EventWaitHandle(false, EventResetMode.ManualReset, GracefulExitEventName, out evtNew);
                _gracefulExitEvent.Reset();
                _gracefulExitWait = ThreadPool.RegisterWaitForSingleObject(
                    _gracefulExitEvent,
                    delegate(object state, bool timedOut)
                    {
                        if (!timedOut && !_reallyExiting && Application.Current != null)
                        {
                            Application.Current.Dispatcher.BeginInvoke(new Action(ExitApplication));
                        }
                    },
                    null,
                    Timeout.Infinite,
                    true);
            }
            catch (Exception diagEx) { DiagLog.Swallow("Program.Main", diagEx); }

            // Listen for second-instance launch signal so double-clicking the desktop shortcut immediately wakes the console!
            try
            {
                bool showNew;
                _showConsoleEvent = new EventWaitHandle(false, EventResetMode.AutoReset, ShowConsoleEventName, out showNew);
                _showConsoleWait = ThreadPool.RegisterWaitForSingleObject(
                    _showConsoleEvent,
                    delegate(object state, bool timedOut)
                    {
                        if (!timedOut && !_reallyExiting && Application.Current != null)
                        {
                            Application.Current.Dispatcher.BeginInvoke(new Action(delegate
                            {
                                if (!_reallyExiting) OpenConsoleWindowToTab(0);
                            }));
                        }
                    },
                    null,
                    Timeout.Infinite,
                    false);
            }
            catch (Exception diagEx) { DiagLog.Swallow("Program.Main", diagEx); }

            _daemon = new AutoWatcherDaemon(_engine, delegate(string note)
            {
                try
                {
                    if (Application.Current != null && _tray != null)
                    {
                        Application.Current.Dispatcher.BeginInvoke(new Action(delegate
                        {
                            try
                            {
                                if (_tray != null)
                                    _tray.ShowBalloonTip(2500, "DeskPilot 原生整理", note);
                            }
                            catch (Exception diagEx) { DiagLog.Swallow("Program.Main", diagEx); }
                        }));
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("Program.Main", diagEx); }
            }, delegate
            {
                SyncDesktopZoneFrames();
                if (_mainWindow != null)
                {
                    _mainWindow.Dispatcher.BeginInvoke(new Action(delegate
                    {
                        if (_mainWindow != null && _mainWindow.IsVisible)
                            _mainWindow.OnDesktopChanged();
                    }));
                }
                else
                {
                    NotifyConsoleChildIfRunning(new ConsoleIpcMessage { Command = ConsoleIpcCommand.NotifyDesktopChanged });
                }
            }, delegate(string summary)
            {
                if (_mainWindow != null)
                {
                    _mainWindow.OnDaemonStatusChanged(summary);
                }
                else
                {
                    NotifyConsoleChildIfRunning(new ConsoleIpcMessage { Command = ConsoleIpcCommand.NotifyDaemonStatus, Arg0 = summary ?? "" });
                }
            });

            _engine.OnPathsRestoredByUndo = delegate(List<string> paths)
            {
                if (_daemon != null) _daemon.MarkUserRestoredPaths(paths);
            };
            _engine.OnPathsArchived = delegate(List<string> names)
            {
                if (_daemon != null) _daemon.MarkRecentlyArchivedNames(names);
            };

            _taskbarBeautifier = new TaskbarBeautifier(_engine);
            _taskbarBeautifier.ExternalTaskbarStateChanged += delegate
            {
                if (_reallyExiting || Application.Current == null) return;
                try
                {
                    Application.Current.Dispatcher.BeginInvoke(new Action(delegate
                    {
                        if (_reallyExiting) return;
                        TopSystemBarWindow.RepositionActiveInstance();
                        DockBarWindow.RepositionActiveInstance();
                        SyncDesktopZoneFrames();
                    }));
                }
                catch (Exception diagEx) { DiagLog.Swallow("Program.OnExternalTaskbarStateChanged", diagEx); }
            };
            _nativeWallpaper = new NativeWallpaperEngine();
            _quickHideService = new DesktopQuickHideService(app.Dispatcher, delegate
            {
                bool hidden = _quickHideService != null && _quickHideService.IsHiddenByPolicy;
                if (_zoneFrames.Count > 0)
                {
                    for (int i = 0; i < _zoneFrames.Count; i++)
                        _zoneFrames[i].SetQuickHidden(hidden, false);
                    if (!hidden)
                    {
                        _overlaySyncHandles.Clear();
                        for (int zi = 0; zi < _zoneFrames.Count; zi++)
                            _zoneFrames[zi].CollectOverlayHandles(_overlaySyncHandles);
                        Win32Desktop.SyncDesktopOverlaysZOrder(_overlaySyncHandles);
                    }
                }
                else if (!hidden)
                {
                    SyncDesktopZoneFrames();
                }
            });
            // Legacy WPF desktop widgets, organizer, and dynamic island windows were retired (hosted by deskpilot-host).
            // A hidden top-level HWND receives TaskbarCreated & WM_SETTINGCHANGE broadcasts even in tray-only mode.
            var sourceParams = new HwndSourceParameters("DeskPilot.Events")
            {
                WindowStyle = unchecked((int)0x80000000), Width = 0, Height = 0
            };
            _events = new HwndSource(sourceParams);
            _events.AddHook(OnMainWindowMessage);
            SyncTranslateHotkey();
            SyncAuxiliaryHotkeys();
            SyncClipboardListener();
            DesktopResourceGovernor.CompactMemoryRequested += ImageResources.TrimHidden;
            _monitor = new SystemStateMonitor(_events, UpdateDesktopState, delegate
            {
                if (!_reallyExiting && _taskbarBeautifier != null)
                    _taskbarBeautifier.NotifyConfigChanged();
                if (!_reallyExiting && !_translateHotkeyRegistered)
                    SyncTranslateHotkey();
                // After sleep/unlock/display-wake, dispose any hidden idle MainWindow so next open gets a fresh HwndTarget!
                if (!_reallyExiting)
                    TryRecycleIdleMainWindow();
            },
            delegate
            {
                // 0ms immediate demotion when exiting Win+D Show Desktop so overlays NEVER flash above newly focused apps!
                if (!_reallyExiting && Win32Desktop.IsShowDesktopTopmostActive)
                    SyncAllDesktopOverlaysZOrderNow(false, false);
            });
            SetupTrayIcon();
            StartResidentIpcServer();
            _daemon.StartOrRestart();
            // Sync beauty modules FIRST (AutoHideTaskbar / HideNativeSystemIcons change WorkingArea & icon rects) BEFORE painting zone frames!
            SyncBeautyModules(true);
            SyncDesktopZoneFrames();

            // Explorer-ready boot stabilization + passive initial scan + automatic restoration of the built-in WE wallpaper renderer!
            var initScanBg = Task.Run(async delegate
            {
                try
                {
                    // Wait until Explorer's SysListView32 finishes initializing on cold boot (0 extra wait if already ready)
                    bool waitedForExplorer = await WaitForExplorerReadyAsync(delegate { return _reallyExiting; }).ConfigureAwait(false);
                    if (_reallyExiting) return;
                    await _engine.ScanAsync(false).ConfigureAwait(false);
                    if (_reallyExiting) return;
                    if (waitedForExplorer && _taskbarBeautifier != null)
                    {
                        _taskbarBeautifier.ResetAfterExplorerRestart();
                        _taskbarBeautifier.SyncWithConfigAsync();
                    }
                    if (Application.Current != null)
                    {
                        var bootRepOp = Application.Current.Dispatcher.BeginInvoke(new Action(delegate
                        {
                            if (_reallyExiting) return;
                            if (waitedForExplorer)
                            {
                                TopSystemBarWindow.RepositionActiveInstance();
                                DockBarWindow.RepositionActiveInstance();
                                if (_monitor != null) _monitor.Notify();
                            }
                            SyncDesktopZoneFrames();
                        }));
                    }
                    else
                    {
                        SyncDesktopZoneFrames();
                    }

                    // Attach pause control if built-in WE renderer is already running, OR auto-restore it on cold boot
                    var nwCfg = _engine.Config.NativeWallpaper;
                    if (nwCfg == null || !nwCfg.Enabled)
                    {
                        try
                        {
                            var weSt = WallpaperEngineController.DetectStatus(false);
                            if (weSt != null && weSt.IsInstalled && weSt.IsRenderer)
                            {
                                if (weSt.IsRunning)
                                {
                                    WallpaperEngineController.AttachRunningRendererForPauseControl();
                                    if (!_reallyExiting && Application.Current != null)
                                    {
                                        var attachOp = Application.Current.Dispatcher.BeginInvoke(new Action(delegate
                                        {
                                            if (!_reallyExiting && _monitor != null) _monitor.Notify();
                                        }));
                                    }
                                }
                                else if ((nwCfg == null || !nwCfg.SuppressWeAutoRestore) && !string.IsNullOrEmpty(weSt.ActiveFileRaw))
                                {
                                    bool ok = await WallpaperEngineController.SendControlAsync("launch").ConfigureAwait(false);
                                    if (ok && !_reallyExiting && Application.Current != null)
                                    {
                                        Action resyncOverlays = delegate
                                        {
                                            if (_reallyExiting) return;
                                            if (_monitor != null) _monitor.Notify();
                                            SyncDesktopZoneFrames();
                                        };
                                        var wpSyncOp = Application.Current.Dispatcher.BeginInvoke(resyncOverlays);
                                        // Re-verify overlay Z-order once wallpaper64.exe finishes embedding into WorkerW
                                        await Task.Delay(700).ConfigureAwait(false);
                                        if (!_reallyExiting && Application.Current != null)
                                        {
                                            var wpSyncOp2 = Application.Current.Dispatcher.BeginInvoke(resyncOverlays);
                                        }
                                    }
                                }
                            }
                        }
                        catch (Exception diagEx) { DiagLog.Swallow("Program.Main", diagEx); }
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("Program.Main", diagEx); }
            });

            // Debounced display change adaptation (850ms) so transient fullscreen game / monitor-wake resolutions never wipe user layouts!
            _displayChangedHandler = delegate
            {
                if (_reallyExiting || Application.Current == null) return;
                int ver = Interlocked.Increment(ref _displayDebounceVersion);
                var dispBg = Task.Run(async delegate
                {
                    await Task.Delay(850).ConfigureAwait(false);
                    if (_reallyExiting || ver != _displayDebounceVersion || Application.Current == null) return;
                    bool zonesMoved = _engine.SyncRealScreenGrid();
                    if (zonesMoved && !_reallyExiting)
                    {
                        try
                        {
                            if (_engine.LatestSnapshot == null)
                                await _engine.ScanAsync(false).ConfigureAwait(false);
                            bool blocked;
                            _engine.ApplyZonesToNativeDesktop(out blocked);
                        }
                        catch (Exception diagEx) { DiagLog.Swallow("Program.Main", diagEx); }
                    }
                    if (_reallyExiting || ver != _displayDebounceVersion || Application.Current == null) return;
                    var dispOp = Application.Current.Dispatcher.BeginInvoke(new Action(async delegate
                    {
                        try
                        {
                            if (_reallyExiting || ver != _displayDebounceVersion) return;
                            SyncBeautyModules();
                            SyncDesktopZoneFrames();
                            if (_nativeWallpaper != null) _nativeWallpaper.RequestReattachOrResize();
                            if (_mainWindow != null && _mainWindow.IsVisible)
                                await _mainWindow.RefreshDataAsync();
                            else if (_mainWindow == null)
                                NotifyConsoleChildIfRunning(new ConsoleIpcMessage { Command = ConsoleIpcCommand.NotifyDesktopChanged });
                        }
                        catch (Exception diagEx) { DiagLog.Swallow("Program.Main", diagEx); }
                    }));
                });
            };
            SystemEvents.DisplaySettingsChanged += _displayChangedHandler;

            bool startMinimized = launchOpts.StartTray;
            if (openTabArg >= 0 && openTabArg <= 9)
            {
                OpenConsoleWindowToTab(openTabArg);
            }
            else if (!startMinimized)
            {
                OpenConsoleWindowToTab(0);
            }

            try
            {
                app.Run();
            }
            finally
            {
                if (!_handedOffToRecovery) EmergencyRestoreOsState();
            }
        }

        private static async Task<bool> WaitForExplorerReadyAsync(Func<bool> shouldAbort)
        {
            bool waited = false;
            for (int attempt = 0; attempt < 20; attempt++)
            {
                if (shouldAbort != null && shouldAbort()) return waited;
                IntPtr lv = Win32Desktop.FindDesktopListView();
                var m = Win32Desktop.GetRealDesktopMetrics();
                if (lv != IntPtr.Zero && m.IsValidDesktopSpacing)
                {
                    if (!Win32Desktop.AreDesktopIconsVisible() || Win32Desktop.ReadNativeDesktopIcons().Count > 0 || attempt >= 6)
                        break;
                }
                waited = true;
                await Task.Delay(350).ConfigureAwait(false);
            }
            return waited;
        }

        private static IntPtr OnMainWindowMessage(IntPtr hwnd, int msg, IntPtr wParam, IntPtr lParam, ref bool handled)
        {
            if (msg == WM_HOTKEY && !_reallyExiting)
            {
                int id = wParam.ToInt32();
                if (id == HOTKEY_SCREENSHOT_TRANSLATE_ID)
                {
                    handled = true;
                    if (Application.Current != null)
                    {
                        Application.Current.Dispatcher.BeginInvoke(new Action(delegate
                        {
                            TriggerScreenshotTranslate(false);
                        }));
                    }
                    return IntPtr.Zero;
                }
                if (id == HOTKEY_RADIAL_MENU_ID)
                {
                    handled = true;
                    if (Application.Current != null)
                    {
                        Application.Current.Dispatcher.BeginInvoke(new Action(TriggerRadialMenuNow));
                    }
                    return IntPtr.Zero;
                }
                if (id == HOTKEY_DOCK_SUMMON_ID)
                {
                    handled = true;
                    if (Application.Current != null)
                    {
                        Application.Current.Dispatcher.BeginInvoke(new Action(delegate
                        {
                            if (_dockWindow != null) _dockWindow.ToggleSummonPeek();
                        }));
                    }
                    return IntPtr.Zero;
                }
                if (id == HOTKEY_CLIPBOARD_HISTORY_ID)
                {
                    handled = true;
                    if (Application.Current != null)
                    {
                        Application.Current.Dispatcher.BeginInvoke(new Action(TriggerClipboardHistoryNow));
                    }
                    return IntPtr.Zero;
                }
                if (id == HOTKEY_QUICK_SEARCH_ID)
                {
                    handled = true;
                    if (Application.Current != null)
                    {
                        Application.Current.Dispatcher.BeginInvoke(new Action(TriggerQuickSearchNow));
                    }
                    return IntPtr.Zero;
                }
            }
            if (msg == WM_CLIPBOARDUPDATE && !_reallyExiting)
            {
                // Dual-mode ClipboardX compatibility: yield duplicate OpenClipboard reads while ClipboardX is active
                // (zero lock contention & zero duplicate image memory), auto-resuming seamlessly if ClipboardX exits.
                if (!WinRustCompat.IsClipboardXRunning()
                    && _clipboardService != null && _engine != null && _engine.Config != null
                    && _engine.Config.ClipboardHistory != null && _engine.Config.ClipboardHistory.Enabled)
                {
                    if (!_clipboardHotkeyRegistered && !string.IsNullOrWhiteSpace(_engine.Config.ClipboardHistory.Hotkey))
                    {
                        SyncAuxiliaryHotkeys();
                    }
                    _clipboardService.CaptureFromSystemClipboard();
                }
                return IntPtr.Zero;
            }
            // Auto-recover Tray Icon, TaskbarBeautifier, Dock, TopSystemBar, and ZoneFrames cleanly whenever explorer.exe restarts!
            if (_wmTaskbarCreated != 0 && (uint)msg == _wmTaskbarCreated && !_reallyExiting)
            {
                try
                {
                    if (_tray != null)
                    {
                        _tray.Visible = false;
                        _tray.Visible = true;
                    }
                    if (_taskbarBeautifier != null)
                    {
                        _taskbarBeautifier.ResetAfterExplorerRestart();
                    }
                    SyncBeautyModules();
                    if (_nativeWallpaper != null) _nativeWallpaper.RequestReattachOrResize();

                    int restartVer = Interlocked.Increment(ref _explorerRestartVersion);
                    var restartBg = Task.Run(async delegate
                    {
                        try
                        {
                            await WaitForExplorerReadyAsync(delegate { return _reallyExiting || restartVer != _explorerRestartVersion; }).ConfigureAwait(false);
                            if (_reallyExiting || restartVer != _explorerRestartVersion) return;
                            _engine.SyncRealScreenGrid();
                            await _engine.ScanAsync(false).ConfigureAwait(false);
                            if (_reallyExiting || restartVer != _explorerRestartVersion) return;
                            if (_taskbarBeautifier != null)
                            {
                                _taskbarBeautifier.ResetAfterExplorerRestart();
                                _taskbarBeautifier.SyncWithConfigAsync();
                            }
                            Action resyncUi = delegate
                            {
                                if (_reallyExiting || restartVer != _explorerRestartVersion) return;
                                if (_topSystemBar != null) _topSystemBar.ApplyLayerMode();
                                TopSystemBarWindow.RepositionActiveInstance();
                                if (_dockWindow != null) _dockWindow.ApplyLayerMode();
                                DockBarWindow.RepositionActiveInstance();
                                if (_monitor != null) _monitor.Notify();
                                SyncDesktopZoneFrames();
                                if (!_translateHotkeyRegistered) SyncTranslateHotkey();
                                if (_nativeWallpaper != null) _nativeWallpaper.RequestReattachOrResize();
                            };
                            if (Application.Current != null)
                            {
                                var op1 = Application.Current.Dispatcher.BeginInvoke(resyncUi);
                                await Task.Delay(500).ConfigureAwait(false);
                                if (!_reallyExiting && restartVer == _explorerRestartVersion && Application.Current != null)
                                {
                                    var op2 = Application.Current.Dispatcher.BeginInvoke(resyncUi);
                                }
                            }
                        }
                        catch (Exception diagEx) { DiagLog.Swallow("Program.OnMainWindowMessage", diagEx); }
                    });
                }
                catch (Exception diagEx) { DiagLog.Swallow("Program.OnMainWindowMessage", diagEx); }
            }
            else if (msg == WM_SETTINGCHANGE && wParam.ToInt64() == SPI_SETDESKWALLPAPER && !_reallyExiting)
            {
                RefreshAllLiquidGlassNow();
            }
            else if (msg == WM_SETTINGCHANGE && wParam.ToInt64() == SPI_SETWORKAREA && !_reallyExiting)
            {
                // Taskbar auto-hide / docked height changed WorkingArea -> smoothly re-align TopSystemBar, Dock, Icons, and ZoneFrames!
                int ver = Interlocked.Increment(ref _workAreaDebounceVersion);
                var workAreaBg = Task.Run(async delegate
                {
                    await Task.Delay(240).ConfigureAwait(false);
                    if (_reallyExiting || ver != _workAreaDebounceVersion || Application.Current == null) return;
                    bool zonesMoved = _engine.SyncRealScreenGrid();
                    if (zonesMoved && !_reallyExiting)
                    {
                        try
                        {
                            if (_engine.LatestSnapshot == null)
                                await _engine.ScanAsync(false).ConfigureAwait(false);
                            bool blocked;
                            _engine.ApplyZonesToNativeDesktop(out blocked);
                        }
                        catch (Exception diagEx) { DiagLog.Swallow("Program.OnMainWindowMessage", diagEx); }
                    }
                    if (_reallyExiting || ver != _workAreaDebounceVersion || Application.Current == null) return;
                    var workOp = Application.Current.Dispatcher.BeginInvoke(new Action(delegate
                    {
                        if (_reallyExiting || ver != _workAreaDebounceVersion) return;
                        TopSystemBarWindow.RepositionActiveInstance();
                        DockBarWindow.RepositionActiveInstance();
                        SyncDesktopZoneFrames();
                    }));
                });
            }
            return IntPtr.Zero;
        }

        private static bool TrySignalShowConsole(int tabIndex = 0)
        {
            int safeTab = (tabIndex >= 0 && tabIndex <= 9) ? tabIndex : 0;
            try
            {
                try { AllowSetForegroundWindow(unchecked((uint)-1)); } catch (Exception diagEx) { DiagLog.Swallow("Program.TrySignalShowConsole", diagEx); }
                var resp = ConsoleHostIpc.Send(
                    ConsoleHostIpc.GetResidentPipeName(),
                    new ConsoleIpcMessage { Command = ConsoleIpcCommand.OpenTab, TabIndex = safeTab },
                    250);
                if (resp != null && resp.Ok) return true;
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("Program.TrySignalShowConsole.Ipc", diagEx);
            }

            try
            {
                using (var ev = EventWaitHandle.OpenExisting(ShowConsoleEventName))
                {
                    try { AllowSetForegroundWindow(unchecked((uint)-1)); } catch (Exception diagEx) { DiagLog.Swallow("Program.TrySignalShowConsole", diagEx); }
                    ev.Set();
                    return true;
                }
            }
            catch { return false; }
        }

        private static void TrySignalGracefulExit()
        {
            try
            {
                using (var ev = EventWaitHandle.OpenExisting(GracefulExitEventName))
                {
                    ev.Set();
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("Program.TrySignalGracefulExit", diagEx); }
        }


        private static void EmergencyRestoreOsState()
        {
            try { UnregisterTranslateHotkey(); } catch (Exception diagEx) { DiagLog.Swallow("Program.EmergencyRestoreOsState", diagEx); }
            try { UnregisterAuxiliaryHotkeys(); } catch (Exception diagEx) { DiagLog.Swallow("Program.EmergencyRestoreOsState", diagEx); }
            try { StopClipboardListener(); } catch (Exception diagEx) { DiagLog.Swallow("Program.EmergencyRestoreOsState", diagEx); }
            try { if (_quickHideService != null) _quickHideService.RestoreIfHidden(); } catch (Exception diagEx) { DiagLog.Swallow("Program.EmergencyRestoreOsState", diagEx); }
            try { WorkshopService.AbortActiveSteamCmd(); } catch (Exception diagEx) { DiagLog.Swallow("Program.EmergencyRestoreOsState", diagEx); }
            try { WallpaperEngineController.StopRenderer(); } catch (Exception diagEx) { DiagLog.Swallow("Program.EmergencyRestoreOsState", diagEx); }
            try { if (_nativeWallpaper != null) _nativeWallpaper.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("Program.EmergencyRestoreOsState", diagEx); }
            try { if (_taskbarBeautifier != null) _taskbarBeautifier.StopAndRestore(); } catch (Exception diagEx) { DiagLog.Swallow("Program.EmergencyRestoreOsState", diagEx); }
            try
            {
                if (_engine != null && _engine.Config != null && _engine.Config.TopSystemBar != null
                    && _engine.Config.TopSystemBar.OriginalIconStates != null && _engine.Config.TopSystemBar.OriginalIconStates.Count > 0)
                {
                    Win32Desktop.SetNativeSystemIconsHidden(false, _engine.Config.TopSystemBar.OriginalIconStates, false);
                    _engine.SaveConfig();
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("Program.EmergencyRestoreOsState", diagEx); }
            try { if (_tray != null) _tray.Visible = false; } catch (Exception diagEx) { DiagLog.Swallow("Program.EmergencyRestoreOsState", diagEx); }
        }

        private static void LogCrash(string source, Exception ex)
        {
            try
            {
                string dir = (_engine != null && !string.IsNullOrEmpty(_engine.DataDir))
                    ? _engine.DataDir
                    : Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "data");
                Directory.CreateDirectory(dir);
                string logPath = Path.Combine(dir, "crash.log");
                if (File.Exists(logPath) && new FileInfo(logPath).Length > 65536)
                {
                    File.WriteAllText(logPath, "", Encoding.UTF8);
                }
                string health = FormatProcessHealthSummary();
                string entry = string.Format("[{0:yyyy-MM-dd HH:mm:ss}] [{1}]{2} {3}\r\n\r\n",
                    DateTime.Now,
                    source,
                    string.IsNullOrEmpty(health) ? "" : (" [" + health + "]"),
                    ex != null ? ex.ToString() : "(null)");
                File.AppendAllText(logPath, entry, Encoding.UTF8);
            }
            catch (Exception diagEx) { DiagLog.Swallow("Program.LogCrash", diagEx); }
        }

    }
}
