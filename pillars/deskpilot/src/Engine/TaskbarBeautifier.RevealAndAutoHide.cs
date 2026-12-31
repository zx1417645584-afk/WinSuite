using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Windows;
using Microsoft.Win32;


namespace DeskPilot
{
    public partial class TaskbarBeautifier
    {
        public static bool GetSystemTaskbarAutoHide()
        {
            try
            {
                var abd = new APPBARDATA { cbSize = Marshal.SizeOf(typeof(APPBARDATA)) };
                int state = SHAppBarMessage(ABM_GETSTATE, ref abd).ToInt32();
                return (state & ABS_AUTOHIDE) != 0;
            }
            catch { return false; }
        }

        private static void SetSystemTaskbarAutoHide(bool enable)
        {
            try
            {
                IntPtr tray = FindWindowW("Shell_TrayWnd", null);
                var abd = new APPBARDATA
                {
                    cbSize = Marshal.SizeOf(typeof(APPBARDATA)),
                    hWnd = tray,
                    lParam = new IntPtr(enable ? ABS_AUTOHIDE : 0)
                };
                SHAppBarMessage(ABM_SETSTATE, ref abd);
            }
            catch (Exception diagEx) { DiagLog.Swallow("TaskbarBeautifier.SetSystemTaskbarAutoHide", diagEx); }
        }

        private static int ReadHkcuDword(string subKey, string valueName, int defaultValue)
        {
            try
            {
                using (var key = Registry.CurrentUser.OpenSubKey(subKey, false))
                {
                    if (key == null) return defaultValue;
                    object val = key.GetValue(valueName);
                    if (val == null) return defaultValue;
                    return Convert.ToInt32(val);
                }
            }
            catch { return defaultValue; }
        }

        private static bool WriteHkcuDwordIfChanged(string subKey, string valueName, int targetValue)
        {
            try
            {
                using (var key = Registry.CurrentUser.CreateSubKey(subKey))
                {
                    if (key == null) return false;
                    object cur = key.GetValue(valueName);
                    if (cur != null && Convert.ToInt32(cur) == targetValue) return false;
                    key.SetValue(valueName, targetValue, RegistryValueKind.DWord);
                    return true;
                }
            }
            catch { return false; }
        }

        private void ApplyManagedSystemStates(TaskbarBeautyConfig cfg)
        {
            if (cfg == null) return;
            lock (_osStateLock)
            {
                bool configDirty = false;
                bool shellChanged = false;

                // 1. Reversible Taskbar Auto-Hide takeover
                if (cfg.Enabled && cfg.AutoHideTaskbar)
                {
                    bool curAutoHide = GetSystemTaskbarAutoHide();
                    if (cfg.OriginalAutoHideState < 0)
                    {
                        cfg.OriginalAutoHideState = curAutoHide ? 1 : 0;
                        configDirty = true;
                    }
                    if (!curAutoHide) SetSystemTaskbarAutoHide(true);
                    _cachedSystemAutoHide = true;
                    _lastAutoHideCheckUtc = DateTime.UtcNow;
                }
                else if (cfg.OriginalAutoHideState >= 0)
                {
                    bool orig = (cfg.OriginalAutoHideState == 1);
                    if (GetSystemTaskbarAutoHide() != orig) SetSystemTaskbarAutoHide(orig);
                    cfg.OriginalAutoHideState = -1;
                    configDirty = true;
                    _cachedSystemAutoHide = orig;
                    _lastAutoHideCheckUtc = DateTime.UtcNow;
                }

                // 2. Reversible Desktop Bottom-Layer Icons hide takeover
                if (cfg.Enabled && cfg.HideDesktopIcons)
                {
                    bool curVis = Win32Desktop.AreDesktopIconsVisible();
                    if (cfg.OriginalDesktopIconsVisible < 0)
                    {
                        cfg.OriginalDesktopIconsVisible = curVis ? 1 : 0;
                        configDirty = true;
                    }
                    if (curVis) Win32Desktop.SetDesktopIconsVisible(false);
                }
                else if (cfg.OriginalDesktopIconsVisible >= 0)
                {
                    Win32Desktop.SetDesktopIconsVisible(cfg.OriginalDesktopIconsVisible == 1);
                    cfg.OriginalDesktopIconsVisible = -1;
                    configDirty = true;
                }

                // 3. Reversible Taskbar Search box hide
                const string searchSubKey = @"Software\Microsoft\Windows\CurrentVersion\Search";
                if (cfg.Enabled && cfg.HideTaskbarSearch)
                {
                    if (cfg.OriginalSearchMode < 0)
                    {
                        cfg.OriginalSearchMode = ReadHkcuDword(searchSubKey, "SearchboxTaskbarMode", 1);
                        configDirty = true;
                    }
                    if (WriteHkcuDwordIfChanged(searchSubKey, "SearchboxTaskbarMode", 0)) shellChanged = true;
                }
                else if (cfg.OriginalSearchMode >= 0)
                {
                    if (WriteHkcuDwordIfChanged(searchSubKey, "SearchboxTaskbarMode", cfg.OriginalSearchMode)) shellChanged = true;
                    cfg.OriginalSearchMode = -1;
                    configDirty = true;
                }

                // 4. Reversible Taskbar Task View button hide
                const string advSubKey = @"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced";
                if (cfg.Enabled && cfg.HideTaskbarTaskView)
                {
                    if (cfg.OriginalTaskViewState < 0)
                    {
                        cfg.OriginalTaskViewState = ReadHkcuDword(advSubKey, "ShowTaskViewButton", 1);
                        configDirty = true;
                    }
                    if (WriteHkcuDwordIfChanged(advSubKey, "ShowTaskViewButton", 0)) shellChanged = true;
                }
                else if (cfg.OriginalTaskViewState >= 0)
                {
                    if (WriteHkcuDwordIfChanged(advSubKey, "ShowTaskViewButton", cfg.OriginalTaskViewState)) shellChanged = true;
                    cfg.OriginalTaskViewState = -1;
                    configDirty = true;
                }

                // 5. Reversible Taskbar Icons/Clock Contrast Mode:
                //    - "auto": fixed crisp white icons (set ONCE, NEVER broadcast ImmersiveColorSet at runtime!) + flicker-free DWM dark smoked-glass scrim on bright white backdrops
                //    - "white": fixed crisp white icons, always preserve user transparency
                //    - "system": restore OS original SystemUsesLightTheme
                bool themeChanged = false;
                string contrastMode = ResolveContrastMode(cfg);
                if (contrastMode == "white" || contrastMode == "auto")
                {
                    if (cfg.OriginalSystemUsesLightTheme < 0)
                    {
                        cfg.OriginalSystemUsesLightTheme = ReadHkcuDword(PersonalizeThemeSubKey, "SystemUsesLightTheme", 1);
                        configDirty = true;
                    }
                    if (WriteHkcuDwordIfChanged(PersonalizeThemeSubKey, "SystemUsesLightTheme", 0)) themeChanged = true;
                    if (contrastMode == "auto")
                    {
                        _adaptiveForceSample = true;
                        changed.Set();
                    }
                    else
                    {
                        _targetScrimAlpha = 0.0;
                        _currentScrimAlpha = 0.0;
                    }
                }
                else if (cfg.OriginalSystemUsesLightTheme >= 0)
                {
                    if (WriteHkcuDwordIfChanged(PersonalizeThemeSubKey, "SystemUsesLightTheme", cfg.OriginalSystemUsesLightTheme)) themeChanged = true;
                    cfg.OriginalSystemUsesLightTheme = -1;
                    _targetScrimAlpha = 0.0;
                    _currentScrimAlpha = 0.0;
                    configDirty = true;
                }

                if (shellChanged)
                {
                    try { SendNotifyMessageW(HWND_BROADCAST, WM_SETTINGCHANGE, IntPtr.Zero, "TraySettings"); } catch (Exception diagEx) { DiagLog.Swallow("TaskbarBeautifier.ApplyManagedSystemStates", diagEx); }
                }
                if (themeChanged)
                {
                    try { SendNotifyMessageW(HWND_BROADCAST, WM_SETTINGCHANGE, IntPtr.Zero, "ImmersiveColorSet"); } catch (Exception diagEx) { DiagLog.Swallow("TaskbarBeautifier.ApplyManagedSystemStates", diagEx); }
                    _accentResetRequested = true;
                    changed.Set();
                }
                if (configDirty)
                {
                    try { _engine.SaveConfig(); } catch (Exception diagEx) { DiagLog.Swallow("TaskbarBeautifier.ApplyManagedSystemStates", diagEx); }
                }
            }
        }

        private void RestoreManagedSystemStates()
        {
            var cfg = (_engine != null && _engine.Config != null) ? _engine.Config.TaskbarBeauty : null;
            if (cfg == null) return;
            lock (_osStateLock)
            {
                bool configDirty = false;
                bool shellChanged = false;

                if (cfg.OriginalAutoHideState >= 0)
                {
                    bool orig = (cfg.OriginalAutoHideState == 1);
                    if (GetSystemTaskbarAutoHide() != orig) SetSystemTaskbarAutoHide(orig);
                    cfg.OriginalAutoHideState = -1;
                    configDirty = true;
                }
                if (cfg.OriginalDesktopIconsVisible >= 0)
                {
                    Win32Desktop.SetDesktopIconsVisible(cfg.OriginalDesktopIconsVisible == 1);
                    cfg.OriginalDesktopIconsVisible = -1;
                    configDirty = true;
                }
                if (cfg.OriginalSearchMode >= 0)
                {
                    if (WriteHkcuDwordIfChanged(@"Software\Microsoft\Windows\CurrentVersion\Search", "SearchboxTaskbarMode", cfg.OriginalSearchMode))
                        shellChanged = true;
                    cfg.OriginalSearchMode = -1;
                    configDirty = true;
                }
                if (cfg.OriginalTaskViewState >= 0)
                {
                    if (WriteHkcuDwordIfChanged(@"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced", "ShowTaskViewButton", cfg.OriginalTaskViewState))
                        shellChanged = true;
                    cfg.OriginalTaskViewState = -1;
                    configDirty = true;
                }
                bool themeChanged = false;
                if (cfg.OriginalSystemUsesLightTheme >= 0)
                {
                    if (WriteHkcuDwordIfChanged(@"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize", "SystemUsesLightTheme", cfg.OriginalSystemUsesLightTheme))
                        themeChanged = true;
                    cfg.OriginalSystemUsesLightTheme = -1;
                    configDirty = true;
                }

                if (shellChanged)
                {
                    try { SendNotifyMessageW(HWND_BROADCAST, WM_SETTINGCHANGE, IntPtr.Zero, "TraySettings"); } catch (Exception diagEx) { DiagLog.Swallow("TaskbarBeautifier.RestoreManagedSystemStates", diagEx); }
                }
                if (themeChanged)
                {
                    try { SendNotifyMessageW(HWND_BROADCAST, WM_SETTINGCHANGE, IntPtr.Zero, "ImmersiveColorSet"); } catch (Exception diagEx) { DiagLog.Swallow("TaskbarBeautifier.RestoreManagedSystemStates", diagEx); }
                }
                if (configDirty)
                {
                    try { _engine.SaveConfig(); } catch (Exception diagEx) { DiagLog.Swallow("TaskbarBeautifier.RestoreManagedSystemStates", diagEx); }
                }
            }
        }

        private static bool IsAnyModifierOrMouseHeld()
        {
            return (GetAsyncKeyState(VK_LBUTTON) & 0x8000) != 0
                || (GetAsyncKeyState(VK_RBUTTON) & 0x8000) != 0
                || (GetAsyncKeyState(VK_SHIFT) & 0x8000) != 0
                || (GetAsyncKeyState(VK_CONTROL) & 0x8000) != 0
                || (GetAsyncKeyState(VK_MENU) & 0x8000) != 0
                || (GetAsyncKeyState(VK_LWIN) & 0x8000) != 0
                || (GetAsyncKeyState(VK_RWIN) & 0x8000) != 0;
        }

        private static bool IsForegroundCoveringScreenEdge(IntPtr trayHwnd, PixelRect scr)
        {
            IntPtr fg = GetForegroundWindow();
            if (fg == IntPtr.Zero || fg == trayHwnd || IsDesktopHostClass(fg)) return false;
            RECT r;
            if (!GetWindowRect(fg, out r)) return false;
            // Only true fullscreen / borderless fullscreen windows cover the entire monitor (including the 2px auto-hide strip).
            // Normal & maximized windows stop above or let Explorer's native auto-hide reveal cleanly without focus hijacking!
            return r.Left <= scr.Left + 2 && r.Top <= scr.Top + 2
                && r.Right >= scr.Right - 2 && r.Bottom >= scr.Bottom - 2;
        }

        private static void RevealTaskbarWithoutTrayFocus(IntPtr trayHwnd, POINT pt, RECT tr)
        {
            // NEVER send Win+B! Win+B jumps keyboard focus onto the "^" (Show hidden icons) chevron button
            // and leaves a stuck white focus rectangle + "显示隐藏的图标" tooltip on the taskbar!
            // Instead, lift Shell_TrayWnd above the fullscreen window without activating focus and nudge hover cleanly.
            SetWindowPos(trayHwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
            int relX = Math.Max(1, pt.X - tr.Left);
            int relY = Math.Max(1, pt.Y - tr.Top);
            IntPtr lParam = new IntPtr((relY << 16) | (relX & 0xFFFF));
            PostMessage(trayHwnd, WM_MOUSEMOVE, IntPtr.Zero, lParam);
        }

        private static void SendEscapeKey()
        {
            var inputs = new INPUT[2];
            inputs[0].type = INPUT_KEYBOARD;
            inputs[0].u.ki.wVk = VK_ESCAPE;
            inputs[1].type = INPUT_KEYBOARD;
            inputs[1].u.ki.wVk = VK_ESCAPE;
            inputs[1].u.ki.dwFlags = KEYEVENTF_KEYUP;
            SendInput((uint)inputs.Length, inputs, Marshal.SizeOf(typeof(INPUT)));
        }

        private static bool IsDesktopHostClass(IntPtr hwnd)
        {
            if (hwnd == IntPtr.Zero) return false;
            var sb = new StringBuilder(48);
            if (GetClassNameW(hwnd, sb, sb.Capacity) <= 0) return false;
            string cls = sb.ToString();
            return cls == "Progman" || cls == "WorkerW";
        }

        private void ReleaseTaskbarFocus(IntPtr trayHwnd, IntPtr preferredFg)
        {
            // 1. If user had a normal app window focused before, restore focus to it FIRST (never leak VK_ESCAPE into a fullscreen browser/video!)
            if (preferredFg != IntPtr.Zero && preferredFg != trayHwnd && !IsDesktopHostClass(preferredFg)
                && IsWindow(preferredFg) && IsWindowVisible(preferredFg) && !IsIconic(preferredFg))
            {
                if (GetForegroundWindow() == trayHwnd)
                {
                    SwitchToThisWindow(preferredFg, true);
                    SetForegroundWindow(preferredFg);
                }
            }
            // 2. Fallback for empty Desktop (or if tray still holds focus): native Explorer Esc dismiss
            if (GetForegroundWindow() == trayHwnd)
            {
                SendEscapeKey();
            }
        }

        private static bool IsPointInPopupWindow(string className, POINT pt, int pad)
        {
            IntPtr h = FindWindowW(className, null);
            if (h == IntPtr.Zero || !IsWindowVisible(h)) return false;
            RECT r;
            if (!GetWindowRect(h, out r)) return false;
            return pt.X >= r.Left - pad && pt.X <= r.Right + pad && pt.Y >= r.Top - pad && pt.Y <= r.Bottom + pad;
        }

        internal static bool IsTaskbarHiddenRect(
            int left, int top, int right, int bottom,
            int scrLeft, int scrTop, int scrRight, int scrBottom)
        {
            int w = right - left;
            int h = bottom - top;
            if (w <= 6 || h <= 6) return true;
            int scrW = scrRight - scrLeft;
            int scrH = scrBottom - scrTop;
            if (bottom >= scrBottom - 2 && top > scrTop + scrH / 2)
                return (top >= scrBottom - 6) || (h <= 6);
            if (top <= scrTop + 2 && bottom < scrTop + scrH / 2)
                return (bottom <= scrTop + 6) || (h <= 6);
            if (left <= scrLeft + 2 && right < scrLeft + scrW / 2)
                return (right <= scrLeft + 6) || (w <= 6);
            if (right >= scrRight - 2 && left > scrLeft + scrW / 2)
                return (left >= scrRight - 6) || (w <= 6);
            return false;
        }

        private static bool IsTaskbarHidden(RECT tr, PixelRect scr)
        {
            return IsTaskbarHiddenRect(tr.Left, tr.Top, tr.Right, tr.Bottom, scr.Left, scr.Top, scr.Right, scr.Bottom);
        }

        internal static bool ShouldApplyAccentTick(
            bool isHidden,
            bool styleChanged,
            bool reassertRequested,
            bool justEmergedOrSliding,
            double msSinceLastAccentApply,
            double keepaliveIntervalMs)
        {
            if (isHidden) return false;
            return styleChanged || reassertRequested || justEmergedOrSliding || msSinceLastAccentApply >= keepaliveIntervalMs;
        }

        private static bool IsTaskbarFullyVisible(RECT tr, PixelRect scr)
        {
            int w = tr.Right - tr.Left;
            int h = tr.Bottom - tr.Top;
            if (w <= 8 || h <= 8) return false;
            if (tr.Bottom >= scr.Bottom - 2 && tr.Top > scr.Top + scr.Height / 2)
                return tr.Top <= scr.Bottom - 24 && tr.Bottom <= scr.Bottom + 4;
            if (tr.Top <= scr.Top + 2 && tr.Bottom < scr.Top + scr.Height / 2)
                return tr.Bottom >= scr.Top + 24 && tr.Top >= scr.Top - 4;
            if (tr.Left <= scr.Left + 2 && tr.Right < scr.Left + scr.Width / 2)
                return tr.Right >= scr.Left + 24 && tr.Left >= scr.Left - 4;
            if (tr.Right >= scr.Right - 2 && tr.Left > scr.Left + scr.Width / 2)
                return tr.Left <= scr.Right - 24 && tr.Right <= scr.Right + 4;
            return true;
        }

        private static readonly HashSet<string> GameWindowClasses = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            "RiotWindowClass", "UnrealWindow", "LaunchUnrealUWindowsClient", "UnityWndClass",
            "SDL_app", "CryENGINE", "Frostbite", "GLFW30", "LWJGL", "Valve001",
            "GxWindowClass", "GxWindowClassD3d", "Direct3DWindowClass", "grcWindow", "TslGame"
        };

        private static readonly string[] GamePathMarkers = new[]
        {
            @"\steamapps\common\", @"\wegameapps\", @"\epic games\", @"\riot games\",
            @"\league of legends\", @"\ea games\", @"\ubisoft\", @"\blizzard\",
            @"\mihoyo\", @"\hoyoverse\", @"\kk对战平台\", @"\war3\"
        };

        private static readonly HashSet<string> KnownGameProcesses = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            "League of Legends", "TslGame", "cs2", "csgo", "dota2", "VALORANT-Win64-Shipping",
            "YuanShen", "GenshinImpact", "StarRail", "NarakaBladepoint", "Client-Win64-Shipping",
            "eldenring", "Cyberpunk2077", "GTA5", "RDR2", "r5apex", "Overwatch", "Wow", "WowClassic",
            "War3", "Minecraft.Windows"
        };

        private static string TryQueryProcessImagePath(uint pid)
        {
            IntPtr hProc = IntPtr.Zero;
            try
            {
                hProc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid);
                if (hProc == IntPtr.Zero) return "";
                var sb = new StringBuilder(520);
                int len = sb.Capacity;
                if (QueryFullProcessImageNameW(hProc, 0, sb, ref len) && len > 0)
                    return sb.ToString();
            }
            catch (Exception diagEx) { DiagLog.Swallow("TaskbarBeautifier.TryQueryProcessImagePath", diagEx); }
            finally
            {
                if (hProc != IntPtr.Zero) { try { CloseHandle(hProc); } catch (Exception diagEx) { DiagLog.Swallow("TaskbarBeautifier.TryQueryProcessImagePath", diagEx); } }
            }
            return "";
        }

        private static bool IsGameFullscreenSuppressingReveal(PixelRect scr)
        {
            try
            {
                // 1. OS-official Exclusive Direct3D / Vulkan fullscreen game check (0 false positives on browsers/apps!)
                int quns;
                if (SHQueryUserNotificationState(out quns) == 0 && quns == QUNS_RUNNING_D3D_FULL_SCREEN)
                    return true;

                IntPtr fg = GetForegroundWindow();
                if (fg == IntPtr.Zero) return false;

                RECT r;
                if (!GetWindowRect(fg, out r)) return false;
                bool coversMonitor = r.Left <= scr.Left + 2 && r.Top <= scr.Top + 2
                    && r.Right >= scr.Right - 2 && r.Bottom >= scr.Bottom - 2;
                if (!coversMonitor) return false;

                // 2. Hidden OS cursor on a full-monitor window (3D game / custom cursor game)
                var ci = new CURSORINFO { cbSize = Marshal.SizeOf(typeof(CURSORINFO)) };
                if (GetCursorInfo(ref ci) && (ci.flags & CURSOR_SHOWING) == 0)
                    return true;

                // 3. Game engine window class (instant, works even under Vanguard / ACE / BattlEye / EAC anti-cheat!)
                var clsSb = new StringBuilder(96);
                if (GetClassNameW(fg, clsSb, clsSb.Capacity) > 0)
                {
                    string cls = clsSb.ToString();
                    if (cls == "Progman" || cls == "WorkerW" || cls == "Shell_TrayWnd") return false;
                    if (GameWindowClasses.Contains(cls)) return true;
                }

                // 4. Process name / game library install path check (catches borderless fullscreen Steam/WeGame/Riot/Epic games!)
                uint pid;
                GetWindowThreadProcessId(fg, out pid);
                if (pid != 0)
                {
                    string imgPath = TryQueryProcessImagePath(pid);
                    if (!string.IsNullOrEmpty(imgPath))
                    {
                        string lowerPath = imgPath.ToLowerInvariant();
                        for (int i = 0; i < GamePathMarkers.Length; i++)
                        {
                            if (lowerPath.IndexOf(GamePathMarkers[i], StringComparison.Ordinal) >= 0)
                                return true;
                        }
                        string exeName = System.IO.Path.GetFileNameWithoutExtension(imgPath);
                        if (!string.IsNullOrEmpty(exeName) && KnownGameProcesses.Contains(exeName))
                            return true;
                    }
                    else
                    {
                        try
                        {
                            using (var p = Process.GetProcessById((int)pid))
                            {
                                if (KnownGameProcesses.Contains(p.ProcessName)) return true;
                            }
                        }
                        catch (Exception diagEx) { DiagLog.Swallow("TaskbarBeautifier.IsGameFullscreenSuppressingReveal", diagEx); }
                    }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("TaskbarBeautifier.IsGameFullscreenSuppressingReveal", diagEx); }
            return false;
        }

        private bool CheckAndRevealHiddenTaskbar(IntPtr trayHwnd, TaskbarBeautyConfig cfg, DateTime nowUtc)
        {
            if (trayHwnd == IntPtr.Zero || cfg == null || !cfg.RevealOnFullscreenEdge)
            {
                _revealedByUs = false;
                _gameFullscreenSuppressing = false;
                return false;
            }

            bool autoHide = cfg.AutoHideTaskbar;
            if (!autoHide)
            {
                if ((nowUtc - _lastAutoHideCheckUtc).TotalMilliseconds >= 3000)
                {
                    _cachedSystemAutoHide = GetSystemTaskbarAutoHide();
                    _lastAutoHideCheckUtc = nowUtc;
                }
                autoHide = _cachedSystemAutoHide;
            }
            if (!autoHide)
            {
                _edgeHoverStartUtc = DateTime.MinValue;
                _edgeRevealTriggered = false;
                _revealedByUs = false;
                _gameFullscreenSuppressing = false;
                return false;
            }

            RECT tr;
            if (!GetWindowRect(trayHwnd, out tr)) return false;
            var scr = NativeDisplayHelper.GetPrimaryScreenBounds();
            POINT pt;
            if (!GetCursorPos(out pt)) return false;

            IntPtr overflowHwnd = FindWindowW("NotifyIconOverflowWindow", null);
            bool overflowVisible = overflowHwnd != IntPtr.Zero && IsWindowVisible(overflowHwnd);
            IntPtr curFgNow = GetForegroundWindow();
            if (curFgNow != IntPtr.Zero && curFgNow != trayHwnd && curFgNow != overflowHwnd)
            {
                _lastNormalFg = curFgNow;
            }

            // Auto-dismiss Windows's click-sticky NotifyIconOverflowWindow (^) once mouse leaves both the popup and taskbar!
            if (overflowVisible)
            {
                if (!_overflowWasVisible)
                {
                    _overflowWasVisible = true;
                    _overflowOpenedAtUtc = nowUtc;
                    _overflowOutsideSinceUtc = DateTime.MinValue;
                }
                else if ((nowUtc - _overflowOpenedAtUtc).TotalMilliseconds >= 320)
                {
                    IntPtr stdMenu = FindWindowW("#32768", null);
                    bool menuOpen = stdMenu != IntPtr.Zero && IsWindowVisible(stdMenu);
                    bool fgIsOverflowOrTray = (curFgNow == overflowHwnd || curFgNow == trayHwnd);
                    RECT ovRect;
                    bool onOverflow = GetWindowRect(overflowHwnd, out ovRect)
                        && pt.X >= ovRect.Left - 24 && pt.X <= ovRect.Right + 24
                        && pt.Y >= ovRect.Top - 24 && pt.Y <= ovRect.Bottom + 24;
                    bool onTray = pt.X >= tr.Left - 14 && pt.X <= tr.Right + 14
                        && pt.Y >= tr.Top - 16 && pt.Y <= tr.Bottom + 16;

                    if (menuOpen || !fgIsOverflowOrTray || onOverflow || onTray || IsAnyModifierOrMouseHeld())
                    {
                        _overflowOutsideSinceUtc = DateTime.MinValue;
                    }
                    else
                    {
                        if (_overflowOutsideSinceUtc == DateTime.MinValue)
                        {
                            _overflowOutsideSinceUtc = nowUtc;
                        }
                        else if ((nowUtc - _overflowOutsideSinceUtc).TotalMilliseconds >= 220)
                        {
                            if (GetForegroundWindow() == overflowHwnd)
                            {
                                SendEscapeKey();
                            }
                            PostMessage(overflowHwnd, WM_ACTIVATE, IntPtr.Zero, IntPtr.Zero);
                            // Arm tray-focus release so if focus lands on Shell_TrayWnd (^) next tick, taskbar hides too!
                            _revealedByUs = true;
                            _revealedPrevFg = _lastNormalFg;
                            _revealedAtUtc = nowUtc.AddMilliseconds(-260);
                            _outsideSinceUtc = nowUtc;
                            _overflowOutsideSinceUtc = DateTime.MinValue;
                        }
                    }
                }
            }
            else
            {
                _overflowWasVisible = false;
                _overflowOutsideSinceUtc = DateTime.MinValue;
            }

            // Identify taskbar dock edge + hidden state across bottom/top/left/right
            bool atEdge = false;
            bool nearEdge = false;
            bool farFromEdge = false;
            bool isHidden = IsTaskbarHidden(tr, scr);
            bool insideX = pt.X >= scr.Left && pt.X <= scr.Right;
            bool insideY = pt.Y >= scr.Top && pt.Y <= scr.Bottom;

            if (tr.Bottom >= scr.Bottom - 2 && tr.Top > scr.Top + scr.Height / 2)
            {
                // Bottom taskbar
                atEdge = insideX && pt.Y >= scr.Bottom - 2 && pt.Y <= scr.Bottom + 1;
                nearEdge = insideX && pt.Y >= scr.Bottom - 72;
                farFromEdge = pt.Y < scr.Bottom - 76;
            }
            else if (tr.Top <= scr.Top + 2 && tr.Bottom < scr.Top + scr.Height / 2)
            {
                // Top taskbar
                atEdge = insideX && pt.Y <= scr.Top + 2 && pt.Y >= scr.Top - 1;
                nearEdge = insideX && pt.Y <= scr.Top + 72;
                farFromEdge = pt.Y > scr.Top + 76;
            }
            else if (tr.Left <= scr.Left + 2 && tr.Right < scr.Left + scr.Width / 2)
            {
                // Left taskbar
                atEdge = insideY && pt.X <= scr.Left + 2 && pt.X >= scr.Left - 1;
                nearEdge = insideY && pt.X <= scr.Left + 72;
                farFromEdge = pt.X > scr.Left + 76;
            }
            else if (tr.Right >= scr.Right - 2 && tr.Left > scr.Left + scr.Width / 2)
            {
                // Right taskbar
                atEdge = insideY && pt.X >= scr.Right - 2 && pt.X <= scr.Right + 1;
                nearEdge = insideY && pt.X >= scr.Right - 72;
                farFromEdge = pt.X < scr.Right - 76;
            }
            _cursorNearAutoHideEdge = isHidden && nearEdge;
            if (!cfg.SkipEdgeRevealInGames)
            {
                _gameFullscreenSuppressing = false;
            }
            else if ((nowUtc - _lastGameSuppressCheckUtc).TotalMilliseconds >= 600)
            {
                _lastGameSuppressCheckUtc = nowUtc;
                _gameFullscreenSuppressing = IsGameFullscreenSuppressingReveal(scr);
            }

            // Auto-dismiss our Win+B focus cleanly as soon as the user moves the mouse away from the taskbar!
            if (_revealedByUs)
            {
                if (isHidden)
                {
                    _revealedByUs = false;
                    _outsideSinceUtc = DateTime.MinValue;
                }
                else if ((nowUtc - _revealedAtUtc).TotalMilliseconds >= 350)
                {
                    IntPtr curFg = GetForegroundWindow();
                    if (curFg != trayHwnd)
                    {
                        // User clicked Start menu, tray flyout, or another app -> hand control back to Windows immediately!
                        _revealedByUs = false;
                        _outsideSinceUtc = DateTime.MinValue;
                    }
                    else
                    {
                        bool onBar = pt.X >= tr.Left - 12 && pt.X <= tr.Right + 12 && pt.Y >= tr.Top - 14 && pt.Y <= tr.Bottom + 14;
                        bool onPopup = IsPointInPopupWindow("TaskListThumbnailWnd", pt, 16)
                            || IsPointInPopupWindow("NotifyIconOverflowWindow", pt, 16)
                            || IsPointInPopupWindow("#32768", pt, 16)
                            || IsPointInPopupWindow("Windows.UI.Core.CoreWindow", pt, 12);
                        IntPtr stdMenu2 = FindWindowW("#32768", null);
                        bool ctxMenuOpen = stdMenu2 != IntPtr.Zero && IsWindowVisible(stdMenu2);
                        if (onBar || onPopup || ctxMenuOpen || IsAnyModifierOrMouseHeld())
                        {
                            _outsideSinceUtc = DateTime.MinValue;
                        }
                        else
                        {
                            if (_outsideSinceUtc == DateTime.MinValue)
                            {
                                _outsideSinceUtc = nowUtc;
                            }
                            else if ((nowUtc - _outsideSinceUtc).TotalMilliseconds >= 160)
                            {
                                ReleaseTaskbarFocus(trayHwnd, _revealedPrevFg);
                                _revealedByUs = false;
                                _outsideSinceUtc = DateTime.MinValue;
                            }
                        }
                    }
                }
            }

            if (farFromEdge) _edgeRevealTriggered = false;
            if (!isHidden || !atEdge || _edgeRevealTriggered || IsAnyModifierOrMouseHeld())
            {
                _edgeHoverStartUtc = DateTime.MinValue;
                return false;
            }

            if (_edgeHoverStartUtc == DateTime.MinValue)
            {
                _edgeHoverStartUtc = nowUtc;
                return false;
            }

            int delayMs = Math.Max(0, Math.Min(500, cfg.EdgeRevealDelayMs));
            if ((nowUtc - _edgeHoverStartUtc).TotalMilliseconds < delayMs) return false;

            if (cfg.SkipEdgeRevealInGames && IsGameFullscreenSuppressingReveal(scr))
            {
                _gameFullscreenSuppressing = true;
                _lastGameSuppressCheckUtc = nowUtc;
                _edgeHoverStartUtc = DateTime.MinValue;
                return false;
            }
            _gameFullscreenSuppressing = false;

            // Only intervene when a true fullscreen window is actually blocking Explorer's native auto-hide edge!
            // On normal/maximized windows, Windows Explorer slides out the taskbar cleanly with ZERO focus/cursor glitches.
            if (!IsForegroundCoveringScreenEdge(trayHwnd, scr))
            {
                _edgeRevealTriggered = true;
                _edgeHoverStartUtc = DateTime.MinValue;
                return false;
            }

            // Lift Shell_TrayWnd above fullscreen/borderless app WITHOUT sending Win+B (zero "^" focus box or cursor hijack!)
            IntPtr prevFg = GetForegroundWindow();
            _revealedPrevFg = (prevFg != trayHwnd) ? prevFg : IntPtr.Zero;
            _revealedByUs = true;
            _revealedAtUtc = nowUtc;
            _outsideSinceUtc = DateTime.MinValue;
            _edgeRevealTriggered = true;
            _edgeHoverStartUtc = DateTime.MinValue;
            RevealTaskbarWithoutTrayFocus(trayHwnd, pt, tr);
            return true;
        }

    }
}
