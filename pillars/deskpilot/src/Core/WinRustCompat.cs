using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Threading;
using System.Threading.Tasks;

namespace DeskPilot
{
    /// <summary>
    /// Docked edge reported for an external shell taskbar (such as WinRust's topbar).
    /// </summary>
    public enum ExternalBarEdge
    {
        None = 0,
        Top = 1,
        Bottom = 2,
        Left = 3,
        Right = 4
    }

    /// <summary>
    /// Snapshot of an external shell bar occupying an edge of the primary monitor.
    /// </summary>
    public readonly struct ExternalBarInfo
    {
        public bool IsActive { get; }
        public ExternalBarEdge Edge { get; }
        public PixelRect RectPx { get; }
        public int ThicknessPx { get; }

        public ExternalBarInfo(bool isActive, ExternalBarEdge edge, PixelRect rectPx, int thicknessPx)
        {
            IsActive = isActive;
            Edge = edge;
            RectPx = rectPx;
            ThicknessPx = thicknessPx;
        }

        public static ExternalBarInfo Inactive => new ExternalBarInfo(false, ExternalBarEdge.None, default(PixelRect), 0);
    }

    /// <summary>
    /// Dual-mode compatibility layer allowing DeskPilot to run seamlessly on both
    /// stock Windows Explorer and WinRust environments (NativeDesktop=1 + topbar / rust-explorer / rust-settings):
    /// - Zero-overhead O(1) Win32 detection of WinRust topbar (window class "topbar")
    /// - Automatic edge-avoidance math for WorkArea, TopSystemBar, DynamicIsland, and bottom Dock
    /// - Smart file-manager / settings launch resolution with 100% native fallback for virtual shell CLSIDs
    /// </summary>
    public static class WinRustCompat
    {
        private const string WinRustTopbarClass = "topbar";
        private const string WinRustDesktopClass = "Progman";
        private const string WinRustDesktopTitle = "rs-desktop";
        private const string ClipboardXLifecycleClass = "ClipboardXLifecycle";
        private const string ClipboardXHotkeyClass = "ClipboardXHkPump";

        private static uint _winRustStyleChangedMsg;
        private static readonly object _winRustSyncLock = new object();
        private static string _lastSyncedBarSig;
        private static readonly object _zombieLock = new object();
        private static readonly Dictionary<int, DateTime> _windowlessRustSettingsSinceUtc = new Dictionary<int, DateTime>();
        private static long _lastZombieSweepTicks;
        private static int _zombieSweepInFlight;

        private delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);

        [DllImport("user32.dll")]
        private static extern bool EnumWindows(EnumWindowsProc lpEnumFunc, IntPtr lParam);

        [DllImport("user32.dll")]
        private static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);

        [StructLayout(LayoutKind.Sequential)]
        private struct INPUT
        {
            public uint Type;
            public INPUTUNION Data;
        }

        [StructLayout(LayoutKind.Explicit)]
        private struct INPUTUNION
        {
            [FieldOffset(0)] public KEYBDINPUT Keyboard;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct KEYBDINPUT
        {
            public ushort wVk;
            public ushort wScan;
            public uint dwFlags;
            public uint time;
            public IntPtr dwExtraInfo;
        }

        private const uint INPUT_KEYBOARD = 1;
        private const uint KEYEVENTF_KEYUP = 0x0002;
        private const ushort VK_MENU = 0x12;
        private const ushort VK_V = 0x56;
        private static readonly IntPtr HWND_BROADCAST = new IntPtr(0xFFFF);

        [StructLayout(LayoutKind.Sequential)]
        private struct RECT
        {
            public int Left;
            public int Top;
            public int Right;
            public int Bottom;
        }

        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        private static extern IntPtr FindWindowW(string lpClassName, string lpWindowName);

        [DllImport("user32.dll")]
        private static extern bool IsWindowVisible(IntPtr hWnd);

        [DllImport("user32.dll")]
        private static extern bool GetWindowRect(IntPtr hWnd, out RECT lpRect);

        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        private static extern uint RegisterWindowMessageW(string lpString);

        [DllImport("user32.dll")]
        private static extern bool PostMessageW(IntPtr hWnd, uint Msg, IntPtr wParam, IntPtr lParam);

        [DllImport("user32.dll", SetLastError = true)]
        private static extern uint SendInput(uint nInputs, INPUT[] pInputs, int cbSize);

        /// <summary>
        /// Fast O(1) check indicating whether WinRust's topbar window is currently alive
        /// (remains true even when topbar calls ShowWindow(SW_HIDE) while tucked away in auto-hide or fullscreen mode!).
        /// </summary>
        public static bool IsWinRustTopbarActive()
        {
            try
            {
                IntPtr hwnd = FindWindowW(WinRustTopbarClass, null);
                return hwnd != IntPtr.Zero;
            }
            catch
            {
                return false;
            }
        }

        /// <summary>
        /// Fast O(1) check indicating whether WinRust's custom desktop surface (without NativeDesktop=1) is present.
        /// </summary>
        public static bool IsWinRustCustomDesktopActive()
        {
            try
            {
                IntPtr hwnd = FindWindowW(WinRustDesktopClass, WinRustDesktopTitle);
                return hwnd != IntPtr.Zero && IsWindowVisible(hwnd);
            }
            catch
            {
                return false;
            }
        }

        /// <summary>
        /// Probes WinRust's topbar window geometry on the primary monitor (&lt;0.01 ms, zero process enumeration).
        /// </summary>
        public static ExternalBarInfo ProbeWinRustTopbar(PixelRect primaryBounds)
        {
            try
            {
                IntPtr hwnd = FindWindowW(WinRustTopbarClass, null);
                if (hwnd == IntPtr.Zero || !IsWindowVisible(hwnd))
                    return ExternalBarInfo.Inactive;

                RECT rc;
                if (!GetWindowRect(hwnd, out rc))
                    return ExternalBarInfo.Inactive;

                int w = rc.Right - rc.Left;
                int h = rc.Bottom - rc.Top;
                if (w <= 4 || h <= 4)
                    return ExternalBarInfo.Inactive;

                var barRect = new PixelRect(rc.Left, rc.Top, w, h);
                return ClassifyExternalBar(barRect, primaryBounds);
            }
            catch
            {
                return ExternalBarInfo.Inactive;
            }
        }

        /// <summary>
        /// Pure geometry classifier determining which edge of the primary monitor an external bar occupies.
        /// Rejects windows outside the primary monitor or abnormally large windows (&gt;25% of screen span).
        /// </summary>
        public static ExternalBarInfo ClassifyExternalBar(PixelRect barRect, PixelRect screenBounds)
        {
            if (barRect.Width <= 4 || barRect.Height <= 4 || screenBounds.Width <= 0 || screenBounds.Height <= 0)
                return ExternalBarInfo.Inactive;

            // Must meaningfully intersect the primary monitor
            int interL = Math.Max(barRect.Left, screenBounds.Left);
            int interT = Math.Max(barRect.Top, screenBounds.Top);
            int interR = Math.Min(barRect.Right, screenBounds.Right);
            int interB = Math.Min(barRect.Bottom, screenBounds.Bottom);
            if (interR - interL <= 16 || interB - interT <= 8)
                return ExternalBarInfo.Inactive;

            int clippedW = interR - interL;
            int clippedH = interB - interT;
            bool horizontal = clippedW >= clippedH;

            if (horizontal)
            {
                // Ignore oversized windows (not a taskbar)
                if (clippedH > Math.Max(160, screenBounds.Height / 4))
                    return ExternalBarInfo.Inactive;

                int distTop = Math.Max(0, interT - screenBounds.Top);
                int distBottom = Math.Max(0, screenBounds.Bottom - interB);
                int maxEdgeMargin = 32;
                if (distTop <= distBottom && distTop <= maxEdgeMargin)
                {
                    int thickness = Math.Max(0, interB - screenBounds.Top);
                    return new ExternalBarInfo(true, ExternalBarEdge.Top, new PixelRect(interL, interT, clippedW, clippedH), thickness);
                }
                if (distBottom <= maxEdgeMargin)
                {
                    int thickness = Math.Max(0, screenBounds.Bottom - interT);
                    return new ExternalBarInfo(true, ExternalBarEdge.Bottom, new PixelRect(interL, interT, clippedW, clippedH), thickness);
                }
            }
            else
            {
                if (clippedW > Math.Max(200, screenBounds.Width / 4))
                    return ExternalBarInfo.Inactive;

                int distLeft = Math.Max(0, interL - screenBounds.Left);
                int distRight = Math.Max(0, screenBounds.Right - interR);
                int maxEdgeMargin = 32;
                if (distLeft <= distRight && distLeft <= maxEdgeMargin)
                {
                    int thickness = Math.Max(0, interR - screenBounds.Left);
                    return new ExternalBarInfo(true, ExternalBarEdge.Left, new PixelRect(interL, interT, clippedW, clippedH), thickness);
                }
                if (distRight <= maxEdgeMargin)
                {
                    int thickness = Math.Max(0, screenBounds.Right - interL);
                    return new ExternalBarInfo(true, ExternalBarEdge.Right, new PixelRect(interL, interT, clippedW, clippedH), thickness);
                }
            }

            return ExternalBarInfo.Inactive;
        }

        /// <summary>
        /// Shrinks a monitor work area to exclude a visible external bar (even floating bars that do not reserve SPI_SETWORKAREA).
        /// Returns <paramref name="workArea"/> untouched when <paramref name="bar"/> is inactive.
        /// </summary>
        public static PixelRect ApplyExternalBarAvoidance(PixelRect workArea, PixelRect screenBounds, ExternalBarInfo bar)
        {
            if (!bar.IsActive || bar.Edge == ExternalBarEdge.None || bar.ThicknessPx <= 0)
                return workArea;

            int left = workArea.Left;
            int top = workArea.Top;
            int right = workArea.Right;
            int bottom = workArea.Bottom;

            switch (bar.Edge)
            {
                case ExternalBarEdge.Top:
                    top = Math.Max(top, bar.RectPx.Bottom);
                    break;
                case ExternalBarEdge.Bottom:
                    bottom = Math.Min(bottom, bar.RectPx.Top);
                    break;
                case ExternalBarEdge.Left:
                    left = Math.Max(left, bar.RectPx.Right);
                    break;
                case ExternalBarEdge.Right:
                    right = Math.Min(right, bar.RectPx.Left);
                    break;
            }

            int minW = Math.Min(320, screenBounds.Width);
            int minH = Math.Min(200, screenBounds.Height);
            if (right - left < minW || bottom - top < minH)
                return workArea;

            return new PixelRect(left, top, right - left, bottom - top);
        }

        /// <summary>
        /// Computes extra bottom-edge inset (in physical pixels) for a bottom-docked DeskPilot Dock
        /// so it lifts cleanly above a bottom-positioned WinRust topbar while remaining 0 when topbar is absent or at the top edge.
        /// </summary>
        public static int ComputeBottomDockAvoidancePx(PixelRect screenBounds, ExternalBarInfo bar, int gapPx = 6)
        {
            if (!bar.IsActive || bar.Edge != ExternalBarEdge.Bottom)
                return 0;

            int occupied = Math.Max(0, screenBounds.Bottom - bar.RectPx.Top);
            if (occupied <= 0) return 0;
            return occupied + Math.Max(0, gapPx);
        }

        /// <summary>
        /// Returns primary monitor bounds and effective work area with WinRust topbar avoidance applied.
        /// Identical to <see cref="NativeDisplayHelper.GetPrimaryMonitorInfo"/> when WinRust topbar is not running.
        /// </summary>
        public static void GetEffectivePrimaryMonitorInfo(out PixelRect bounds, out PixelRect effectiveWorkArea, out ExternalBarInfo externalBar)
        {
            PixelRect rawWorkArea;
            NativeDisplayHelper.GetPrimaryMonitorInfo(out bounds, out rawWorkArea);
            externalBar = ProbeWinRustTopbar(bounds);
            effectiveWorkArea = ApplyExternalBarAvoidance(rawWorkArea, bounds, externalBar);
        }

        /// <summary>
        /// Discovers an installed WinRust file manager executable without hardcoding drive letters.
        /// </summary>
        public static string TryFindWinRustExplorerPath()
        {
            try
            {
                string pf = Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles);
                if (string.IsNullOrWhiteSpace(pf)) return null;

                string[] candidates = new[]
                {
                    Path.Combine(pf, "rust-explorer", "rust-explorer.exe"),
                    Path.Combine(pf, "winrust-files", "rs-files.exe"),
                    Path.Combine(pf, "topbar", "rust-explorer.exe")
                };

                for (int i = 0; i < candidates.Length; i++)
                {
                    if (File.Exists(candidates[i]))
                        return candidates[i];
                }
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("WinRustCompat.TryFindWinRustExplorerPath", diagEx);
            }
            return null;
        }

        /// <summary>
        /// Discovers an installed WinRust Settings executable without hardcoding drive letters.
        /// </summary>
        public static string TryFindWinRustSettingsPath()
        {
            try
            {
                string pf = Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles);
                if (string.IsNullOrWhiteSpace(pf)) return null;

                string candidate = Path.Combine(pf, "rust-settings", "rust-settings.exe");
                if (File.Exists(candidate))
                    return candidate;
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("WinRustCompat.TryFindWinRustSettingsPath", diagEx);
            }
            return null;
        }

        private static bool IsRecycleBinTarget(string path)
        {
            if (string.IsNullOrWhiteSpace(path)) return false;
            string t = path.Trim();
            return string.Equals(t, "shell:RecycleBinFolder", StringComparison.OrdinalIgnoreCase)
                || t.IndexOf("645FF040-5081-101B-9F08-00AA002F954E", StringComparison.OrdinalIgnoreCase) >= 0;
        }

        private static bool IsVirtualShellTarget(string path)
        {
            if (string.IsNullOrWhiteSpace(path)) return true;
            string t = path.Trim();
            return t.StartsWith("shell:", StringComparison.OrdinalIgnoreCase)
                || t.StartsWith("ms-", StringComparison.OrdinalIgnoreCase)
                || t.StartsWith("::{", StringComparison.OrdinalIgnoreCase);
        }

        /// <summary>
        /// Resolves Recycle Bin launch target: opens WinRust Explorer's native Recycle Bin window (<c>--bin</c>)
        /// when installed, otherwise falls back cleanly to native Windows Explorer.
        /// </summary>
        public static void ResolveRecycleBinCommand(string winRustExplorerPath, out string fileName, out string arguments)
        {
            if (!string.IsNullOrEmpty(winRustExplorerPath))
            {
                fileName = winRustExplorerPath;
                arguments = "--bin";
                return;
            }

            fileName = "explorer.exe";
            arguments = "shell:RecycleBinFolder";
        }

        /// <summary>
        /// Resolves the command line to open a filesystem folder or supported shell target, preferring WinRust Explorer
        /// when installed (including native Recycle Bin <c>--bin</c>) and falling back to Windows Explorer for other virtual CLSIDs.
        /// </summary>
        public static void ResolveFolderOpenCommand(string folderPath, string winRustExplorerPath, out string fileName, out string arguments)
        {
            string clean = (folderPath ?? "").Trim().Trim('"');
            if (!string.IsNullOrEmpty(winRustExplorerPath) && IsRecycleBinTarget(clean))
            {
                ResolveRecycleBinCommand(winRustExplorerPath, out fileName, out arguments);
                return;
            }
            if (!string.IsNullOrEmpty(winRustExplorerPath) && !IsVirtualShellTarget(clean))
            {
                fileName = winRustExplorerPath;
                arguments = "\"" + clean + "\"";
                return;
            }

            fileName = "explorer.exe";
            arguments = IsVirtualShellTarget(clean) ? clean : ("\"" + clean + "\"");
        }

        /// <summary>
        /// Resolves the command line to reveal/select a file or folder in the active file manager.
        /// WinRust Explorer natively parses <c>/select,"path"</c> and opens it as a new tab in an existing window.
        /// </summary>
        public static void ResolveRevealCommand(string targetPath, string winRustExplorerPath, out string fileName, out string arguments)
        {
            string clean = (targetPath ?? "").Trim().Trim('"');
            if (!string.IsNullOrEmpty(winRustExplorerPath) && !IsVirtualShellTarget(clean))
            {
                fileName = winRustExplorerPath;
                arguments = "/select,\"" + clean + "\"";
                return;
            }

            fileName = "explorer.exe";
            arguments = "/select,\"" + clean + "\"";
        }

        /// <summary>
        /// Resolves "This PC" launch target: opens WinRust Explorer's native This PC view (<c>shell:MyComputerFolder</c>)
        /// when installed, otherwise native Windows Explorer MyComputerFolder.
        /// </summary>
        public static void ResolveThisPcCommand(string winRustExplorerPath, out string fileName, out string arguments)
        {
            if (!string.IsNullOrEmpty(winRustExplorerPath))
            {
                fileName = winRustExplorerPath;
                arguments = "shell:MyComputerFolder";
                return;
            }

            fileName = "explorer.exe";
            arguments = "shell:MyComputerFolder";
        }

        /// <summary>
        /// Resolves a native desktop shell entry (<c>thispc</c>, <c>user</c>, <c>recycle</c>, etc.) to WinRust Explorer
        /// when installed, while keeping virtual shell entries (<c>control</c>, <c>network</c>) on their native handlers.
        /// </summary>
        public static void ResolveNativeShellEntryCommand(
            string entryId,
            string fallbackTarget,
            string fallbackArgs,
            string winRustExplorerPath,
            out string fileName,
            out string arguments)
        {
            fileName = fallbackTarget ?? "";
            arguments = fallbackArgs ?? "";
            if (string.Equals(entryId, "thispc", StringComparison.OrdinalIgnoreCase))
            {
                ResolveThisPcCommand(winRustExplorerPath, out fileName, out arguments);
            }
            else if (string.Equals(entryId, "user", StringComparison.OrdinalIgnoreCase))
            {
                ResolveFolderOpenCommand(arguments, winRustExplorerPath, out fileName, out arguments);
            }
            else if (string.Equals(entryId, "recycle", StringComparison.OrdinalIgnoreCase))
            {
                ResolveRecycleBinCommand(winRustExplorerPath, out fileName, out arguments);
            }
        }

        /// <summary>
        /// Resolves Settings launch target: opens WinRust Settings when installed, otherwise Windows ms-settings URI.
        /// </summary>
        public static void ResolveSettingsCommand(string winRustSettingsPath, out string fileName, out string arguments)
        {
            if (!string.IsNullOrEmpty(winRustSettingsPath))
            {
                fileName = winRustSettingsPath;
                arguments = "";
                return;
            }

            fileName = "ms-settings:";
            arguments = "";
        }

        /// <summary>
        /// Pure mapping from DeskPilot's <see cref="TaskbarBeautyConfig"/> to WinRust topbar's shared style files
        /// (<c>autohide.txt</c>, <c>align-left.txt</c>, <c>bar-opacity.txt</c>).
        /// </summary>
        public static void ComputeWinRustBarSyncValues(
            TaskbarBeautyConfig cfg,
            out int autoHideMode,
            out int alignLeft,
            out int barOpacityPercent)
        {
            if (cfg == null || !cfg.Enabled)
            {
                autoHideMode = 0;
                alignLeft = 1;
                barOpacityPercent = 100;
                return;
            }

            autoHideMode = cfg.AutoHideTaskbar ? 1 : 0;
            alignLeft = cfg.CenterIcons ? 0 : 1;

            string style = (cfg.Style ?? "transparent").Trim().ToLowerInvariant();
            if (style == "default")
            {
                barOpacityPercent = 100;
            }
            else if (style == "transparent" || style == "clear")
            {
                barOpacityPercent = 0;
            }
            else if (style == "blur" || style == "acrylic" || style == "liquid")
            {
                int pct = (int)Math.Round(Math.Max(0, Math.Min(255, cfg.BackgroundAlpha)) * 100.0 / 255.0);
                barOpacityPercent = Math.Max(15, Math.Min(100, pct < 10 ? 40 : pct));
            }
            else
            {
                int pct = (int)Math.Round(Math.Max(0, Math.Min(255, cfg.BackgroundAlpha)) * 100.0 / 255.0);
                barOpacityPercent = Math.Max(0, Math.Min(100, pct));
            }
        }

        /// <summary>
        /// Resolves the final <c>autohide.txt</c> value without clobbering WinRust's Smart auto-hide mode (<c>2</c>):
        /// when DeskPilot requests auto-hide (<c>1</c>) and WinRust is already configured to Smart (<c>2</c>),
        /// preserves <c>2</c>; when DeskPilot disables auto-hide (<c>0</c>), writes <c>0</c>.
        /// </summary>
        public static int ResolveAutoHideSyncValue(int desiredMode, string existingFileValue)
        {
            if (desiredMode == 1 && string.Equals((existingFileValue ?? "").Trim(), "2", StringComparison.Ordinal))
                return 2;
            return desiredMode;
        }

        /// <summary>
        /// Live-syncs DeskPilot's Taskbar Beauty preferences (transparency, centered icons, auto-hide)
        /// into WinRust topbar's shared config folder and notifies <c>topbar</c> via <c>WinRustStyleChanged</c>.
        /// Preserves WinRust's Smart auto-hide (<c>2</c>) when auto-hide is enabled, and no-ops cleanly if unchanged.
        /// </summary>
        public static bool SyncTaskbarBeautyToWinRust(TaskbarBeautyConfig cfg)
        {
            try
            {
                int autoHide, alignLeft, opacityPct;
                ComputeWinRustBarSyncValues(cfg, out autoHide, out alignLeft, out opacityPct);
                string sig = autoHide + "|" + alignLeft + "|" + opacityPct;

                lock (_winRustSyncLock)
                {
                    if (string.Equals(_lastSyncedBarSig, sig, StringComparison.Ordinal))
                        return false;

                    string progData = Environment.GetFolderPath(Environment.SpecialFolder.CommonApplicationData);
                    if (string.IsNullOrWhiteSpace(progData)) return false;
                    string wrDir = Path.Combine(progData, "WinRust");
                    if (!Directory.Exists(wrDir)) return false;

                    string autoHidePath = Path.Combine(wrDir, "autohide.txt");
                    string existingAutoHide = null;
                    if (File.Exists(autoHidePath))
                    {
                        try { existingAutoHide = File.ReadAllText(autoHidePath); }
                        catch (Exception diagEx) { DiagLog.Swallow("WinRustCompat.ReadExistingAutoHide", diagEx); }
                    }
                    int effectiveAutoHide = ResolveAutoHideSyncValue(autoHide, existingAutoHide);

                    bool anyChanged = false;
                    anyChanged |= WriteTextIfChanged(autoHidePath, effectiveAutoHide.ToString());
                    anyChanged |= WriteTextIfChanged(Path.Combine(wrDir, "align-left.txt"), alignLeft.ToString());
                    anyChanged |= WriteTextIfChanged(Path.Combine(wrDir, "bar-opacity.txt"), opacityPct.ToString());

                    string winLooks = Path.Combine(wrDir, "windows-looks.txt");
                    if (File.Exists(winLooks))
                    {
                        try { File.Delete(winLooks); anyChanged = true; }
                        catch (Exception diagEx) { DiagLog.Swallow("WinRustCompat.DeleteWinLooks", diagEx); }
                    }

                    _lastSyncedBarSig = sig;
                    if (anyChanged)
                    {
                        if (_winRustStyleChangedMsg == 0)
                            _winRustStyleChangedMsg = RegisterWindowMessageW("WinRustStyleChanged");
                        if (_winRustStyleChangedMsg != 0)
                        {
                            IntPtr topbarHwnd = FindWindowW(WinRustTopbarClass, null);
                            PostMessageW(topbarHwnd != IntPtr.Zero ? topbarHwnd : HWND_BROADCAST, _winRustStyleChangedMsg, IntPtr.Zero, IntPtr.Zero);
                        }
                    }
                    return anyChanged;
                }
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("WinRustCompat.SyncTaskbarBeautyToWinRust", diagEx);
                return false;
            }
        }

        private static bool WriteTextIfChanged(string path, string content)
        {
            try
            {
                if (File.Exists(path))
                {
                    string existing = File.ReadAllText(path).Trim();
                    if (string.Equals(existing, content, StringComparison.Ordinal))
                        return false;
                }
                File.WriteAllText(path, content, new System.Text.UTF8Encoding(false));
                return true;
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("WinRustCompat.WriteTextIfChanged", diagEx);
                return false;
            }
        }

        /// <summary>
        /// Fast O(1) detection of GXSZone/ClipboardX running on this desktop (zero process enumeration).
        /// </summary>
        public static bool IsClipboardXRunning()
        {
            try
            {
                return FindWindowW(ClipboardXLifecycleClass, null) != IntPtr.Zero
                    || FindWindowW(ClipboardXHotkeyClass, null) != IntPtr.Zero;
            }
            catch
            {
                return false;
            }
        }

        /// <summary>
        /// Discovers an installed ClipboardX executable without hardcoding drive letters.
        /// </summary>
        public static string TryFindClipboardXPath()
        {
            try
            {
                string localAppData = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
                string progFiles = Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles);
                string[] candidates = new[]
                {
                    string.IsNullOrWhiteSpace(localAppData) ? "" : Path.Combine(localAppData, "Programs", "ClipboardX", "ClipboardX.exe"),
                    string.IsNullOrWhiteSpace(localAppData) ? "" : Path.Combine(localAppData, "ClipboardX", "ClipboardX.exe"),
                    string.IsNullOrWhiteSpace(progFiles) ? "" : Path.Combine(progFiles, "ClipboardX", "ClipboardX.exe")
                };
                for (int i = 0; i < candidates.Length; i++)
                {
                    if (!string.IsNullOrEmpty(candidates[i]) && File.Exists(candidates[i]))
                        return candidates[i];
                }
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("WinRustCompat.TryFindClipboardXPath", diagEx);
            }
            return null;
        }

        /// <summary>
        /// Determines whether DeskPilot should suspend its built-in <c>AddClipboardFormatListener</c>
        /// and eager <c>ClipboardHistoryService</c> initialization (zero copy wakeups &amp; zero duplicate
        /// thumbnail/PNG memory) because clipboard history is disabled or ClipboardX owns clipboard sovereignty.
        /// </summary>
        public static bool ShouldSuspendBuiltInClipboardCapture(bool configEnabled, bool clipboardXRunning)
        {
            return !configEnabled || clipboardXRunning;
        }

        /// <summary>
        /// Determines whether DeskPilot should yield its global clipboard hotkey registration to avoid
        /// colliding with ClipboardX's default Alt+V shortcut while ClipboardX is active.
        /// </summary>
        public static bool ShouldYieldClipboardHotkey(string configuredHotkey, bool clipboardXRunning)
        {
            if (!clipboardXRunning || string.IsNullOrWhiteSpace(configuredHotkey))
                return false;
            string norm = configuredHotkey.Replace(" ", "").Trim().ToUpperInvariant();
            return norm == "ALT+V";
        }

        /// <summary>
        /// Summons ClipboardX when running (via atomic Alt+V chord) so DeskPilot triggers seamlessly hand off to ClipboardX.
        /// Returns false when ClipboardX is not running so DeskPilot falls back to its built-in ClipboardHistoryWindow.
        /// </summary>
        public static bool TrySummonClipboardX()
        {
            if (!IsClipboardXRunning())
                return false;
            try
            {
                int cbSize = Marshal.SizeOf(typeof(INPUT));
                var inputs = new INPUT[]
                {
                    new INPUT { Type = INPUT_KEYBOARD, Data = new INPUTUNION { Keyboard = new KEYBDINPUT { wVk = VK_MENU, dwFlags = 0 } } },
                    new INPUT { Type = INPUT_KEYBOARD, Data = new INPUTUNION { Keyboard = new KEYBDINPUT { wVk = VK_V, dwFlags = 0 } } },
                    new INPUT { Type = INPUT_KEYBOARD, Data = new INPUTUNION { Keyboard = new KEYBDINPUT { wVk = VK_V, dwFlags = KEYEVENTF_KEYUP } } },
                    new INPUT { Type = INPUT_KEYBOARD, Data = new INPUTUNION { Keyboard = new KEYBDINPUT { wVk = VK_MENU, dwFlags = KEYEVENTF_KEYUP } } }
                };
                return SendInput((uint)inputs.Length, inputs, cbSize) > 0;
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("WinRustCompat.TrySummonClipboardX", diagEx);
                return false;
            }
        }

        /// <summary>
        /// Pure decision helper determining whether a background rust-settings.exe process has remained
        /// windowless past the safety grace period and can be safely reaped without interrupting active UI.
        /// </summary>
        public static bool ShouldReapZombieProcess(bool hasVisibleWindow, DateTime firstObservedWindowlessUtc, DateTime nowUtc, double graceSeconds = 15.0)
        {
            if (hasVisibleWindow || firstObservedWindowlessUtc == DateTime.MinValue)
                return false;
            return (nowUtc - firstObservedWindowlessUtc).TotalSeconds >= Math.Max(1.0, graceSeconds);
        }

        /// <summary>
        /// Throttled (20s), zero-UI-thread-stall background sweep that reaps zombie WinRust rust-settings.exe
        /// processes left running without any visible window after the user closes Settings (grace >= 15s).
        /// Active/visible rust-settings windows are NEVER touched.
        /// </summary>
        public static void TryReapZombieRustSettingsAsync()
        {
            if (!IsWinRustTopbarActive()) return;
            long nowTicks = Stopwatch.GetTimestamp();
            long prevTicks = Interlocked.Read(ref _lastZombieSweepTicks);
            if (prevTicks != 0 && (nowTicks - prevTicks) < Stopwatch.Frequency * 20L)
                return;
            if (Interlocked.CompareExchange(ref _zombieSweepInFlight, 1, 0) != 0)
                return;
            Interlocked.Exchange(ref _lastZombieSweepTicks, nowTicks);

            Task.Run(delegate
            {
                try { ReapZombieRustSettingsCore(); }
                catch (Exception diagEx) { DiagLog.Swallow("WinRustCompat.TryReapZombieRustSettingsAsync", diagEx); }
                finally { Interlocked.Exchange(ref _zombieSweepInFlight, 0); }
            });
        }

        private static void ReapZombieRustSettingsCore()
        {
            Process[] procs = null;
            try { procs = Process.GetProcessesByName("rust-settings"); }
            catch { return; }

            if (procs == null || procs.Length == 0)
            {
                lock (_zombieLock) { _windowlessRustSettingsSinceUtc.Clear(); }
                return;
            }

            try
            {
                var alivePids = new HashSet<int>();
                for (int i = 0; i < procs.Length; i++) alivePids.Add(procs[i].Id);

                var pidsWithVisibleWindow = new HashSet<int>();
                EnumWindows(delegate(IntPtr hWnd, IntPtr lParam)
                {
                    if (!IsWindowVisible(hWnd)) return true;
                    uint wp;
                    GetWindowThreadProcessId(hWnd, out wp);
                    int pid = unchecked((int)wp);
                    if (alivePids.Contains(pid))
                        pidsWithVisibleWindow.Add(pid);
                    return true;
                }, IntPtr.Zero);

                DateTime nowUtc = DateTime.UtcNow;
                var toKill = new List<Process>();
                lock (_zombieLock)
                {
                    var staleKeys = new List<int>();
                    foreach (int k in _windowlessRustSettingsSinceUtc.Keys)
                        if (!alivePids.Contains(k)) staleKeys.Add(k);
                    for (int i = 0; i < staleKeys.Count; i++)
                        _windowlessRustSettingsSinceUtc.Remove(staleKeys[i]);

                    for (int i = 0; i < procs.Length; i++)
                    {
                        var p = procs[i];
                        bool hasWin = pidsWithVisibleWindow.Contains(p.Id) || p.MainWindowHandle != IntPtr.Zero;
                        if (hasWin)
                        {
                            _windowlessRustSettingsSinceUtc.Remove(p.Id);
                            continue;
                        }
                        DateTime firstSeen;
                        if (!_windowlessRustSettingsSinceUtc.TryGetValue(p.Id, out firstSeen))
                        {
                            _windowlessRustSettingsSinceUtc[p.Id] = nowUtc;
                            continue;
                        }
                        if (ShouldReapZombieProcess(false, firstSeen, nowUtc, 15.0))
                        {
                            _windowlessRustSettingsSinceUtc.Remove(p.Id);
                            toKill.Add(p);
                        }
                    }
                }

                for (int i = 0; i < toKill.Count; i++)
                {
                    try { toKill[i].Kill(); }
                    catch (Exception diagEx) { DiagLog.Swallow("WinRustCompat.ReapZombieRustSettingsCore.Kill", diagEx); }
                }
            }
            finally
            {
                for (int i = 0; i < procs.Length; i++)
                {
                    try { procs[i].Dispose(); }
                    catch (Exception diagEx) { DiagLog.Swallow("WinRustCompat.ReapZombieRustSettingsCore.Dispose", diagEx); }
                }
            }
        }
    }
}
