using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;

namespace DeskPilot
{
    public enum AppInstancePolicy
    {
        /// <summary>
        /// Standard multi-window desktop apps (browsers, editors, IDEs, file managers):
        /// Left-click activates/cycles existing windows; Shift+Click / Middle-click / Context menu opens a new window.
        /// </summary>
        MultiWindowReuse = 0,

        /// <summary>
        /// Single-instance or tray-resident apps (WeChat/Weixin, QQ, Steam, KuGou, NetEase Music, v2rayN, Telegram, Discord, etc.):
        /// Left-click restores even tray-hidden main windows and never accidentally spawns duplicate login windows.
        /// Explicit Shift+Click / Middle-click / Context menu still allows intentional multi-launch.
        /// </summary>
        SingleInstanceTrayReuse = 1
    }

    public enum DockActivateResult
    {
        /// <summary>Not running: caller should launch the target normally.</summary>
        NotRunning = 0,

        /// <summary>An existing visible or tray-hidden window was activated/restored/minimized.</summary>
        ActivatedOrToggled = 1,

        /// <summary>
        /// Process is already running as a tray-resident single-instance app without a standard restorable window;
        /// caller must NOT blindly spawn a duplicate login window on plain left-click.
        /// </summary>
        RunningInTrayBlockedDuplicate = 2
    }

    /// <summary>
    /// Zero-polling Win32 helper that matches Dock pinned targets (.exe / .lnk) to live top-level windows
    /// (including tray-hidden main windows such as WeChat 4.0 / QQ / Steam / KuGou) so clicking a pinned Dock icon
    /// smoothly activates/restores the running app instead of spawning duplicates.
    /// </summary>
    public static class RunningAppLinker
    {
        private const int SW_SHOW = 5;
        private const int SW_MINIMIZE = 6;
        private const int SW_RESTORE = 9;
        private const int GWL_STYLE = -16;
        private const int GWL_EXSTYLE = -20;
        private const int WS_CAPTION = 0x00C00000;
        private const int WS_THICKFRAME = 0x00040000;
        private const int WS_MINIMIZEBOX = 0x00020000;
        private const int WS_MAXIMIZEBOX = 0x00010000;
        private const int WS_SYSMENU = 0x00080000;
        private const int WS_EX_TOOLWINDOW = 0x00000080;
        private const int WS_EX_APPWINDOW = 0x00040000;
        private const int DWMWA_CLOAKED = 14;
        private const uint PROCESS_QUERY_LIMITED_INFORMATION = 0x1000;
        private const uint ASFW_ANY = unchecked((uint)-1);

        private static readonly HashSet<string> TrayResidentReuseApps = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            "weixin", "wechat", "qq", "tim", "wxwork", "dingtalk", "feishu", "lark",
            "telegram", "discord", "slack", "teams", "ms-teams",
            "steam", "epicgameslauncher", "wegame", "battle.net",
            "kugou", "cloudmusic", "qqmusic", "spotify", "foobar2000", "potplayer", "potplayermini64",
            "v2rayn", "clash-verge", "clash for windows", "mihomo-party", "flclash",
            "quarkclouddrive", "baidunetdisk", "aliyundrive", "thunder", "qbittorrent",
            "obs64", "snipaste", "pixpin", "everything", "clipboardx"
        };

        private static readonly Dictionary<string, string[]> AliasExeNames = new Dictionary<string, string[]>(StringComparer.OrdinalIgnoreCase)
        {
            { "wechat", new[] { "weixin" } },
            { "weixin", new[] { "wechat" } },
            { "steam", new[] { "steamwebhelper" } }
        };

        [StructLayout(LayoutKind.Sequential)]
        private struct RECT
        {
            public int Left;
            public int Top;
            public int Right;
            public int Bottom;
        }

        private delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);

        [DllImport("user32.dll")]
        private static extern bool EnumWindows(EnumWindowsProc lpEnumFunc, IntPtr lParam);

        [DllImport("user32.dll")]
        private static extern bool IsWindowVisible(IntPtr hWnd);

        [DllImport("user32.dll")]
        private static extern bool IsIconic(IntPtr hWnd);

        [DllImport("user32.dll")]
        private static extern IntPtr GetForegroundWindow();

        [DllImport("user32.dll")]
        private static extern bool SetForegroundWindow(IntPtr hWnd);

        [DllImport("user32.dll")]
        private static extern bool AllowSetForegroundWindow(uint dwProcessId);

        [DllImport("user32.dll")]
        private static extern bool ShowWindowAsync(IntPtr hWnd, int nCmdShow);

        [DllImport("user32.dll")]
        private static extern bool GetWindowRect(IntPtr hWnd, out RECT lpRect);

        [DllImport("user32.dll")]
        private static extern int GetWindowLong(IntPtr hWnd, int nIndex);

        [DllImport("user32.dll")]
        private static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);

        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        private static extern int InternalGetWindowText(IntPtr hWnd, StringBuilder lpString, int nMaxCount);

        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        private static extern int GetClassNameW(IntPtr hWnd, StringBuilder lpClassName, int nMaxCount);

        [DllImport("dwmapi.dll")]
        private static extern int DwmGetWindowAttribute(IntPtr hwnd, int dwAttribute, out int pvAttribute, int cbAttribute);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern IntPtr OpenProcess(uint dwDesiredAccess, bool bInheritHandle, uint dwProcessId);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool CloseHandle(IntPtr hObject);

        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        private static extern bool QueryFullProcessImageNameW(IntPtr hProcess, int dwFlags, StringBuilder lpExeName, ref int lpdwSize);

        private static readonly Dictionary<string, string> _lnkTargetCache =
            new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);

        public static AppInstancePolicy ClassifyAppPolicy(string exeName)
        {
            if (string.IsNullOrWhiteSpace(exeName))
                return AppInstancePolicy.MultiWindowReuse;
            string clean = exeName.Trim();
            if (clean.EndsWith(".exe", StringComparison.OrdinalIgnoreCase))
                clean = clean.Substring(0, clean.Length - 4);
            return TrayResidentReuseApps.Contains(clean)
                ? AppInstancePolicy.SingleInstanceTrayReuse
                : AppInstancePolicy.MultiWindowReuse;
        }

        /// <summary>
        /// Pure classifier distinguishing a real tray-hidden main window (e.g. WeChat 4.0 1030x732 Qt51514QWindowIcon)
        /// from message-only, IME, tray-hook, and tiny utility popups.
        /// </summary>
        internal static bool IsLikelyHiddenMainWindow(string className, string title, int widthPx, int heightPx, int style, int exStyle)
        {
            if ((exStyle & WS_EX_TOOLWINDOW) != 0) return false;
            if (string.IsNullOrWhiteSpace(title)) return false;
            if (widthPx < 260 || heightPx < 200) return false;

            string cls = className ?? "";
            if (cls.IndexOf("MessageWindow", StringComparison.OrdinalIgnoreCase) >= 0
                || cls.IndexOf("TrayIcon", StringComparison.OrdinalIgnoreCase) >= 0
                || string.Equals(cls, "IME", StringComparison.OrdinalIgnoreCase)
                || string.Equals(cls, "MSCTFIME UI", StringComparison.OrdinalIgnoreCase)
                || string.Equals(cls, "GDI+ Hook Window Class", StringComparison.OrdinalIgnoreCase))
                return false;

            if (title.IndexOf("MessageWindow", StringComparison.OrdinalIgnoreCase) >= 0
                || string.Equals(title, "Default IME", StringComparison.OrdinalIgnoreCase))
                return false;

            bool hasMainStyle = (style & (WS_CAPTION | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_SYSMENU)) != 0
                || (exStyle & WS_EX_APPWINDOW) != 0;
            return hasMainStyle;
        }

        public static string ResolveExecutableName(string targetPath)
        {
            if (string.IsNullOrWhiteSpace(targetPath)) return "";
            string p = targetPath.Trim().Trim('"');
            try
            {
                string ext = Path.GetExtension(p);
                if (string.Equals(ext, ".lnk", StringComparison.OrdinalIgnoreCase))
                {
                    string cached;
                    lock (_lnkTargetCache)
                    {
                        if (_lnkTargetCache.TryGetValue(p, out cached)) return cached;
                    }
                    string resolved = ResolveShortcutExe(p);
                    lock (_lnkTargetCache)
                    {
                        if (_lnkTargetCache.Count < 256) _lnkTargetCache[p] = resolved;
                    }
                    return resolved;
                }
                if (string.Equals(ext, ".exe", StringComparison.OrdinalIgnoreCase))
                {
                    return Path.GetFileNameWithoutExtension(p) ?? "";
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("RunningAppLinker.ResolveExecutableName", diagEx); }
            return "";
        }

        private static string ResolveShortcutExe(string lnkPath)
        {
            try
            {
                if (!File.Exists(lnkPath)) return "";
                Type shellType = Type.GetTypeFromProgID("WScript.Shell");
                if (shellType == null) return "";
                object shell = Activator.CreateInstance(shellType);
                try
                {
                    object sc = shellType.InvokeMember("CreateShortcut",
                        System.Reflection.BindingFlags.InvokeMethod, null, shell, new object[] { lnkPath });
                    if (sc == null) return "";
                    try
                    {
                        object tp = sc.GetType().InvokeMember("TargetPath",
                            System.Reflection.BindingFlags.GetProperty, null, sc, null);
                        string target = Convert.ToString(tp ?? "");
                        if (target.EndsWith(".exe", StringComparison.OrdinalIgnoreCase))
                            return Path.GetFileNameWithoutExtension(target) ?? "";
                    }
                    finally
                    {
                        try { Marshal.FinalReleaseComObject(sc); } catch (Exception diagEx) { DiagLog.Swallow("RunningAppLinker.ResolveShortcutExe", diagEx); }
                    }
                }
                finally
                {
                    try { Marshal.FinalReleaseComObject(shell); } catch (Exception diagEx) { DiagLog.Swallow("RunningAppLinker.ResolveShortcutExe", diagEx); }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("RunningAppLinker.ResolveShortcutExe", diagEx); }
            return "";
        }

        /// <summary>
        /// Collects a snapshot map of running visible top-level window executable names -> primary HWND.
        /// Kept for backward compatibility; prefer <see cref="SnapshotRunningAppWindows"/> for Dock indicators.
        /// </summary>
        public static Dictionary<string, IntPtr> SnapshotVisibleAppWindows()
        {
            return SnapshotRunningAppWindows(false);
        }

        /// <summary>
        /// Collects a snapshot map of running app executable names -> primary HWND.
        /// When <paramref name="includeHiddenTrayMains"/> is true, tray-resident apps (e.g. WeChat/QQ/Steam/KuGou)
        /// minimized to the system tray are also matched via their hidden main window so Dock indicators stay accurate.
        /// </summary>
        public static Dictionary<string, IntPtr> SnapshotRunningAppWindows(bool includeHiddenTrayMains)
        {
            var visibleMap = new Dictionary<string, IntPtr>(StringComparer.OrdinalIgnoreCase);
            var hiddenBest = new Dictionary<string, (IntPtr Hwnd, long Area)>(StringComparer.OrdinalIgnoreCase);
            var pidExeCache = new Dictionary<uint, string>();
            var titleBuf = new StringBuilder(96);
            var classBuf = new StringBuilder(96);
            uint selfPid = (uint)Environment.ProcessId;

            EnumWindows(delegate(IntPtr hwnd, IntPtr lp)
            {
                try
                {
                    bool vis = IsWindowVisible(hwnd);
                    if (!vis && !includeHiddenTrayMains) return true;

                    int ex = GetWindowLong(hwnd, GWL_EXSTYLE);
                    if ((ex & WS_EX_TOOLWINDOW) != 0) return true;

                    titleBuf.Length = 0;
                    if (InternalGetWindowText(hwnd, titleBuf, titleBuf.Capacity) <= 0) return true;

                    uint pid;
                    GetWindowThreadProcessId(hwnd, out pid);
                    if (pid == 0 || pid == selfPid) return true;

                    string exeName;
                    if (!pidExeCache.TryGetValue(pid, out exeName))
                    {
                        exeName = QueryProcessNameWithoutExt(pid);
                        pidExeCache[pid] = exeName;
                    }
                    if (string.IsNullOrEmpty(exeName)) return true;

                    if (vis)
                    {
                        int cloaked = 0;
                        if (DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, out cloaked, sizeof(int)) == 0 && cloaked != 0)
                            return true;
                        if (!visibleMap.ContainsKey(exeName))
                            visibleMap[exeName] = hwnd;
                    }
                    else if (!visibleMap.ContainsKey(exeName) && ClassifyAppPolicy(exeName) == AppInstancePolicy.SingleInstanceTrayReuse)
                    {
                        RECT rc;
                        if (!GetWindowRect(hwnd, out rc)) return true;
                        int w = rc.Right - rc.Left;
                        int h = rc.Bottom - rc.Top;
                        int st = GetWindowLong(hwnd, GWL_STYLE);
                        classBuf.Length = 0;
                        GetClassNameW(hwnd, classBuf, classBuf.Capacity);
                        if (IsLikelyHiddenMainWindow(classBuf.ToString(), titleBuf.ToString(), w, h, st, ex))
                        {
                            long area = (long)w * h;
                            if (!hiddenBest.TryGetValue(exeName, out var prev) || area > prev.Area)
                                hiddenBest[exeName] = (hwnd, area);
                        }
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("RunningAppLinker.SnapshotRunningAppWindows", diagEx); }
                return true;
            }, IntPtr.Zero);

            foreach (var kv in hiddenBest)
            {
                if (!visibleMap.ContainsKey(kv.Key))
                    visibleMap[kv.Key] = kv.Value.Hwnd;
            }
            return visibleMap;
        }

        public sealed class RunningAppEntry
        {
            public string ExeName;
            public string ExePath;
            public IntPtr Hwnd;
        }

        public static List<RunningAppEntry> SnapshotVisibleAppsDetailed()
        {
            var list = new List<RunningAppEntry>();
            var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            var titleBuf = new StringBuilder(8);
            uint selfPid = (uint)Environment.ProcessId;

            EnumWindows(delegate(IntPtr hwnd, IntPtr lp)
            {
                try
                {
                    if (!IsWindowVisible(hwnd)) return true;
                    int ex = GetWindowLong(hwnd, GWL_EXSTYLE);
                    if ((ex & WS_EX_TOOLWINDOW) != 0) return true;
                    titleBuf.Length = 0;
                    if (InternalGetWindowText(hwnd, titleBuf, titleBuf.Capacity) <= 0) return true;
                    int cloaked = 0;
                    if (DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, out cloaked, sizeof(int)) == 0 && cloaked != 0)
                        return true;

                    uint pid;
                    GetWindowThreadProcessId(hwnd, out pid);
                    if (pid == 0 || pid == selfPid) return true;

                    string fullPath = QueryProcessFullPath(pid);
                    if (string.IsNullOrEmpty(fullPath)) return true;
                    string exeName = Path.GetFileNameWithoutExtension(fullPath) ?? "";
                    if (string.IsNullOrEmpty(exeName)) return true;
                    if (string.Equals(exeName, "explorer", StringComparison.OrdinalIgnoreCase)
                        || string.Equals(exeName, "TextInputHost", StringComparison.OrdinalIgnoreCase)
                        || string.Equals(exeName, "ApplicationFrameHost", StringComparison.OrdinalIgnoreCase))
                        return true;

                    if (seen.Add(exeName))
                    {
                        list.Add(new RunningAppEntry { ExeName = exeName, ExePath = fullPath, Hwnd = hwnd });
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("RunningAppLinker.SnapshotVisibleAppsDetailed", diagEx); }
                return true;
            }, IntPtr.Zero);

            return list;
        }

        private static string QueryProcessFullPath(uint pid)
        {
            IntPtr h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid);
            if (h == IntPtr.Zero) return "";
            try
            {
                var sb = new StringBuilder(512);
                int len = sb.Capacity;
                if (QueryFullProcessImageNameW(h, 0, sb, ref len) && len > 0)
                    return sb.ToString(0, len);
            }
            catch (Exception diagEx) { DiagLog.Swallow("RunningAppLinker.QueryProcessFullPath", diagEx); }
            finally { CloseHandle(h); }
            return "";
        }

        private static string QueryProcessNameWithoutExt(uint pid)
        {
            string full = QueryProcessFullPath(pid);
            if (!string.IsNullOrEmpty(full))
                return Path.GetFileNameWithoutExtension(full) ?? "";
            try
            {
                using var p = Process.GetProcessById((int)pid);
                return p.ProcessName ?? "";
            }
            catch
            {
                return "";
            }
        }

        public static bool ContainsRunningExe(Dictionary<string, IntPtr> runningMap, string targetExe)
        {
            if (runningMap == null || string.IsNullOrEmpty(targetExe)) return false;
            if (runningMap.ContainsKey(targetExe)) return true;
            if (AliasExeNames.TryGetValue(targetExe, out string[] aliases))
            {
                for (int i = 0; i < aliases.Length; i++)
                {
                    if (runningMap.ContainsKey(aliases[i])) return true;
                }
            }
            return false;
        }

        private static bool MatchesTargetExe(string candidateExe, string targetExe)
        {
            if (string.IsNullOrEmpty(candidateExe) || string.IsNullOrEmpty(targetExe)) return false;
            if (string.Equals(candidateExe, targetExe, StringComparison.OrdinalIgnoreCase)) return true;
            if (AliasExeNames.TryGetValue(targetExe, out string[] aliases))
            {
                for (int i = 0; i < aliases.Length; i++)
                {
                    if (string.Equals(candidateExe, aliases[i], StringComparison.OrdinalIgnoreCase))
                        return true;
                }
            }
            return false;
        }

        private static bool HasRunningProcess(string exeName)
        {
            if (string.IsNullOrWhiteSpace(exeName)) return false;
            try
            {
                var procs = Process.GetProcessesByName(exeName);
                bool alive = procs != null && procs.Length > 0;
                if (procs != null)
                {
                    for (int i = 0; i < procs.Length; i++) procs[i].Dispose();
                }
                if (alive) return true;
                if (AliasExeNames.TryGetValue(exeName, out string[] aliases))
                {
                    for (int a = 0; a < aliases.Length; a++)
                    {
                        var ap = Process.GetProcessesByName(aliases[a]);
                        bool found = ap != null && ap.Length > 0;
                        if (ap != null)
                        {
                            for (int i = 0; i < ap.Length; i++) ap[i].Dispose();
                        }
                        if (found) return true;
                    }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("RunningAppLinker.HasRunningProcess", diagEx); }
            return false;
        }

        /// <summary>
        /// Activates/restores (including tray-hidden main windows) or cycles/minimizes running windows for <paramref name="targetPath"/>.
        /// Distinguishes multi-window reuse vs single-instance/tray-resident apps so plain left-clicks never spawn unwanted duplicates.
        /// </summary>
        public static DockActivateResult TryActivateOrToggleRunningAppDetailed(string targetPath)
        {
            string exeName = ResolveExecutableName(targetPath);
            if (string.IsNullOrEmpty(exeName)) return DockActivateResult.NotRunning;

            var policy = ClassifyAppPolicy(exeName);
            var visibleMatches = new List<IntPtr>();
            IntPtr bestHiddenHwnd = IntPtr.Zero;
            long bestHiddenArea = -1;

            var pidExeCache = new Dictionary<uint, string>();
            var titleBuf = new StringBuilder(128);
            var classBuf = new StringBuilder(128);
            uint selfPid = (uint)Environment.ProcessId;

            EnumWindows(delegate(IntPtr hwnd, IntPtr lp)
            {
                try
                {
                    int ex = GetWindowLong(hwnd, GWL_EXSTYLE);
                    if ((ex & WS_EX_TOOLWINDOW) != 0) return true;

                    titleBuf.Length = 0;
                    if (InternalGetWindowText(hwnd, titleBuf, titleBuf.Capacity) <= 0) return true;

                    uint pid;
                    GetWindowThreadProcessId(hwnd, out pid);
                    if (pid == 0 || pid == selfPid) return true;

                    string procExe;
                    if (!pidExeCache.TryGetValue(pid, out procExe))
                    {
                        procExe = QueryProcessNameWithoutExt(pid);
                        pidExeCache[pid] = procExe;
                    }
                    if (!MatchesTargetExe(procExe, exeName)) return true;

                    if (IsWindowVisible(hwnd))
                    {
                        int cloaked = 0;
                        if (DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, out cloaked, sizeof(int)) == 0 && cloaked != 0)
                            return true;
                        visibleMatches.Add(hwnd);
                    }
                    else
                    {
                        RECT rc;
                        if (!GetWindowRect(hwnd, out rc)) return true;
                        int w = rc.Right - rc.Left;
                        int h = rc.Bottom - rc.Top;
                        int st = GetWindowLong(hwnd, GWL_STYLE);
                        classBuf.Length = 0;
                        GetClassNameW(hwnd, classBuf, classBuf.Capacity);
                        if (IsLikelyHiddenMainWindow(classBuf.ToString(), titleBuf.ToString(), w, h, st, ex))
                        {
                            long area = (long)w * h;
                            if (area > bestHiddenArea)
                            {
                                bestHiddenArea = area;
                                bestHiddenHwnd = hwnd;
                            }
                        }
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("RunningAppLinker.TryActivateOrToggleRunningAppDetailed", diagEx); }
                return true;
            }, IntPtr.Zero);

            try
            {
                if (visibleMatches.Count > 0)
                {
                    IntPtr fg = GetForegroundWindow();
                    int fgIdx = visibleMatches.IndexOf(fg);
                    if (fgIdx >= 0)
                    {
                        if (visibleMatches.Count > 1)
                        {
                            // Multiple windows of same app open -> cycle cleanly to next window
                            IntPtr next = visibleMatches[(fgIdx + 1) % visibleMatches.Count];
                            BringWindowToFront(next, false);
                        }
                        else
                        {
                            ShowWindowAsync(fg, SW_MINIMIZE);
                        }
                        return DockActivateResult.ActivatedOrToggled;
                    }

                    // Prefer first non-minimized visible window, else restore first minimized window
                    IntPtr pick = visibleMatches[0];
                    for (int i = 0; i < visibleMatches.Count; i++)
                    {
                        if (!IsIconic(visibleMatches[i]))
                        {
                            pick = visibleMatches[i];
                            break;
                        }
                    }
                    BringWindowToFront(pick, false);
                    return DockActivateResult.ActivatedOrToggled;
                }

                if (bestHiddenHwnd != IntPtr.Zero)
                {
                    // Restore tray-hidden main window (e.g. WeChat 4.0 / QQ / Steam / KuGou) without spawning a duplicate!
                    BringWindowToFront(bestHiddenHwnd, true);
                    return DockActivateResult.ActivatedOrToggled;
                }

                // Single-instance/tray-resident app is running without an exposed window (e.g. WeChat destroyed frame):
                // block accidental duplicate launch on plain left-click (Shift+Click / Middle-click still forces new instance).
                if (policy == AppInstancePolicy.SingleInstanceTrayReuse && HasRunningProcess(exeName))
                {
                    return DockActivateResult.RunningInTrayBlockedDuplicate;
                }

                return DockActivateResult.NotRunning;
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("RunningAppLinker.TryActivateOrToggleRunningAppDetailed", diagEx);
                return DockActivateResult.NotRunning;
            }
        }

        private static void BringWindowToFront(IntPtr hwnd, bool wasHidden)
        {
            if (hwnd == IntPtr.Zero) return;
            try { AllowSetForegroundWindow(ASFW_ANY); }
            catch (Exception diagEx) { DiagLog.Swallow("RunningAppLinker.AllowSetForegroundWindow", diagEx); }
            if (wasHidden)
            {
                ShowWindowAsync(hwnd, SW_SHOW);
            }
            if (IsIconic(hwnd))
            {
                ShowWindowAsync(hwnd, SW_RESTORE);
            }
            SetForegroundWindow(hwnd);
        }

        /// <summary>
        /// Backward-compatible wrapper: returns true if an existing app was activated/toggled or safely blocked from duplicate launch.
        /// </summary>
        public static bool TryActivateOrToggleRunningApp(string targetPath)
        {
            return TryActivateOrToggleRunningAppDetailed(targetPath) != DockActivateResult.NotRunning;
        }
    }
}
