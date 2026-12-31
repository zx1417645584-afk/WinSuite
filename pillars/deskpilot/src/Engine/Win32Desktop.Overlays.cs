using System;
using System.Collections.Concurrent;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Windows;
using System.Windows.Interop;

namespace DeskPilot
{
    public static partial class Win32Desktop
    {
        private static readonly object _overlayLock = new object();
        private static readonly HashSet<IntPtr> _desktopOverlayHwnds = new HashSet<IntPtr>();
        private static volatile bool _inShowDesktopMode;
        private static volatile bool _showDesktopTopmostActive;
        private const uint SWP_SHOWWINDOW = 0x0040;
        private const uint SWP_NOREDRAW = 0x0008;
        [ThreadStatic]
        private static IntPtr _enforcingOverlayHwnd;
        [ThreadStatic]
        private static IntPtr _selfMovingOverlayHwnd;

        [DllImport("user32.dll")]
        private static extern IntPtr GetForegroundWindow();

        [DllImport("user32.dll")]
        private static extern IntPtr MonitorFromWindow(IntPtr hwnd, uint dwFlags);

        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        private static extern bool GetMonitorInfoW(IntPtr hMonitor, ref OVERLAY_MONITORINFO lpmi);

        private const uint MONITOR_DEFAULTTONEAREST = 0x00000002;

        [StructLayout(LayoutKind.Sequential)]
        private struct OVERLAY_MONITORINFO
        {
            public uint cbSize;
            public RECT rcMonitor;
            public RECT rcWork;
            public uint dwFlags;
        }

        /// <summary>
        /// Checks whether the current foreground window (excluding shell/system overlays and selfHwnd)
        /// covers the full monitor bounds of the display it resides on (primary or secondary).
        /// </summary>
        public static bool IsForegroundFullscreenOnAnyMonitor(IntPtr selfHwnd)
        {
            try
            {
                IntPtr fg = GetForegroundWindow();
                if (fg == IntPtr.Zero || fg == selfHwnd) return false;

                var sb = new StringBuilder(64);
                GetClassName(fg, sb, sb.Capacity);
                string cls = sb.ToString();
                if (IsShellTransientOrSystemClass(cls))
                    return false;

                RECT r;
                if (!GetWindowRect(fg, out r)) return false;

                IntPtr hMon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
                if (hMon == IntPtr.Zero) return false;
                var mi = new OVERLAY_MONITORINFO { cbSize = (uint)Marshal.SizeOf(typeof(OVERLAY_MONITORINFO)) };
                if (!GetMonitorInfoW(hMon, ref mi)) return false;

                return r.Left <= mi.rcMonitor.Left + 2
                    && r.Top <= mi.rcMonitor.Top + 2
                    && r.Right >= mi.rcMonitor.Right - 2
                    && r.Bottom >= mi.rcMonitor.Bottom - 2;
            }
            catch { return false; }
        }

        public static bool IsShowDesktopMode
        {
            get { return _inShowDesktopMode; }
        }

        public static bool IsShowDesktopTopmostActive
        {
            get { return _showDesktopTopmostActive; }
        }

        public static void RegisterDesktopOverlay(IntPtr hwnd)
        {
            if (hwnd == IntPtr.Zero) return;
            lock (_overlayLock) { _desktopOverlayHwnds.Add(hwnd); }
            try
            {
                // Exclude from Windows Aero Peek (hovering over the bottom-right "Show Desktop" corner button)
                int exclude = 1;
                DwmSetWindowAttribute(hwnd, DWMWA_EXCLUDED_FROM_PEEK, ref exclude, sizeof(int));
            }
            catch (Exception diagEx) { DiagLog.Swallow("Win32Desktop.RegisterDesktopOverlay", diagEx); }
        }

        public static void UnregisterDesktopOverlay(IntPtr hwnd)
        {
            if (hwnd == IntPtr.Zero) return;
            lock (_overlayLock) { _desktopOverlayHwnds.Remove(hwnd); }
        }

        private static bool IsRegisteredOverlay(IntPtr hwnd)
        {
            if (hwnd == IntPtr.Zero) return false;
            lock (_overlayLock) { return _desktopOverlayHwnds.Contains(hwnd); }
        }

        public static void PinClickThroughFrameToDesktop(Window win)
        {
            PinToDesktopLayer(win, true);
        }

        public static void PinDraggableHeaderToDesktop(Window win)
        {
            PinToDesktopLayer(win, false);
        }

        private static void PinToDesktopLayer(Window win, bool clickThrough)
        {
            IntPtr registeredHwnd = IntPtr.Zero;
            win.SourceInitialized += delegate
            {
                IntPtr hwnd = new WindowInteropHelper(win).Handle;
                registeredHwnd = hwnd;
                long ex = GetWindowLongPtr64(hwnd, GWL_EXSTYLE).ToInt64();
                if (clickThrough)
                    ex = (ex | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) & ~WS_EX_APPWINDOW;
                else
                    ex = (ex | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) & ~(WS_EX_APPWINDOW | WS_EX_TRANSPARENT);
                SetWindowLongPtr64(hwnd, GWL_EXSTYLE, new IntPtr(ex));
                // Detach WPF's invisible "Hidden Window" owner (created when ShowInTaskbar=false) so Win32
                // never drags this overlay down with a non-topmost owner during Show Desktop / Alt+Tab!
                SetWindowLongPtr64(hwnd, GWLP_HWNDPARENT, IntPtr.Zero);
                RegisterDesktopOverlay(hwnd);

                // CRITICAL ARCHITECTURAL RULE: NEVER set cross-process GWLP_HWNDPARENT = Progman!
                // Cross-process owner binds DeskPilot's UI thread input queue to explorer.exe's desktop thread,
                // which can deadlock Windows Taskbar/Desktop whenever DeskPilot shows a dialog or hiccups.
                // Instead, anchor directly ABOVE the active Desktop host (WorkerW/Progman) and BELOW all normal app windows,
                // and temporarily tuck under Shell_TrayWnd during Windows "Show Desktop" (Win+D / taskbar corner)!
                EnsureWindowAboveDesktop(hwnd);

                HwndSource src = HwndSource.FromHwnd(hwnd);
                if (src != null)
                {
                    src.AddHook(delegate(IntPtr h, int msg, IntPtr wParam, IntPtr lParam, ref bool handled)
                    {
                        return HandleDesktopOverlayMessage(h, msg, wParam, lParam, true, ref handled);
                    });
                }
            };
            win.Closed += delegate
            {
                if (registeredHwnd != IntPtr.Zero) UnregisterDesktopOverlay(registeredHwnd);
            };
        }

        /// <summary>
        /// Unified WndProc guard for all DeskPilot desktop overlays (ZoneFrame, ZoneDragHandle, TopSystemBar, DockBar):
        /// - Blocks mouse activation stealing
        /// - Blocks Win+D / Show Desktop minimization (SC_MINIMIZE) & off-screen (-32000, -32000) relocation
        /// - Preserves Z-order cleanly both in normal desktop layer AND during Show Desktop temporary promotion
        /// </summary>
        public static IntPtr HandleDesktopOverlayMessage(IntPtr hwnd, int msg, IntPtr wParam, IntPtr lParam, bool lockToDesktopLayer, ref bool handled)
        {
            if (msg == WM_MOUSEACTIVATE)
            {
                handled = true;
                return new IntPtr(MA_NOACTIVATE);
            }
            if (msg == WM_SYSCOMMAND)
            {
                int cmd = (int)(wParam.ToInt64() & 0xFFF0);
                if (cmd == SC_MINIMIZE)
                {
                    handled = true;
                    return IntPtr.Zero;
                }
            }
            if (msg == WM_WINDOWPOSCHANGING && lParam != IntPtr.Zero)
            {
                WINDOWPOS pos = (WINDOWPOS)Marshal.PtrToStructure(lParam, typeof(WINDOWPOS));
                bool modified = false;
                if ((pos.flags & SWP_NOMOVE) == 0 && (pos.x <= -30000 || pos.y <= -30000))
                {
                    pos.flags |= SWP_NOMOVE | SWP_NOSIZE;
                    modified = true;
                }
                bool isSelfMoveOrPureMove = (hwnd == _selfMovingOverlayHwnd)
                    || (((pos.flags & SWP_NOZORDER) != 0) && ((pos.flags & SWP_SHOWWINDOW) == 0));
                if (lockToDesktopLayer && hwnd != _enforcingOverlayHwnd && !isSelfMoveOrPureMove)
                {
                    if (!_showDesktopTopmostActive && IsForegroundDesktopHost(GetDesktopHostWindow()))
                    {
                        RefreshShowDesktopMode();
                    }
                    if (_showDesktopTopmostActive)
                    {
                        long ex = GetWindowLongPtr64(hwnd, GWL_EXSTYLE).ToInt64();
                        if ((ex & WS_EX_TOPMOST) == 0)
                        {
                            // Allow promotion into topmost band first!
                            pos.hwndInsertAfter = HWND_TOPMOST;
                        }
                        else
                        {
                            IntPtr host = GetDesktopHostWindow();
                            IntPtr trayAnchor = GetShowDesktopTopmostAnchor(hwnd, host);
                            pos.hwndInsertAfter = trayAnchor;
                        }
                        pos.flags &= ~SWP_NOZORDER;
                        pos.flags |= SWP_NOACTIVATE;
                        modified = true;
                    }
                    else
                    {
                        // Always anchor directly right above WorkerW (below all non-topmost windows, including minimized ones)
                        // so WS_EX_TOPMOST is reliably stripped and overlays NEVER jump above normal app windows!
                        pos.hwndInsertAfter = GetInsertAfterAboveDesktop(hwnd);
                        pos.flags &= ~SWP_NOZORDER;
                        pos.flags |= SWP_NOACTIVATE;
                        modified = true;
                    }
                }
                if (modified)
                {
                    Marshal.StructureToPtr(pos, lParam, false);
                }
            }
            return IntPtr.Zero;
        }

        public static IntPtr GetDesktopHostWindow()
        {
            IntPtr dv = FindDesktopShellDefView();
            if (dv != IntPtr.Zero)
            {
                IntPtr parent = GetParent(dv);
                if (parent != IntPtr.Zero) return parent;
            }
            return FindWindow("Progman", null);
        }

        private static bool IsWindowCloaked(IntPtr hwnd)
        {
            int cloaked = 0;
            return DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, out cloaked, sizeof(int)) == 0 && cloaked != 0;
        }

        private static HashSet<IntPtr> SnapshotRegisteredOverlays()
        {
            lock (_overlayLock)
            {
                return new HashSet<IntPtr>(_desktopOverlayHwnds);
            }
        }

        internal static bool IsShellTransientOrSystemClass(string cls)
        {
            if (string.IsNullOrEmpty(cls)) return false;
            return cls == "Progman" || cls == "WorkerW" || cls == "Shell_TrayWnd" || cls == "Shell_SecondaryTrayWnd"
                || cls == "Button" || cls == "DummyDWMListenerWindow" || cls == "ForegroundStaging"
                || cls == "EdgeUiInputTopWndClass" || cls == "EdgeUiInputWndClass"
                || cls == "Shell_InputSwitchTopLevelWindow" || cls == "Windows.UI.Core.CoreWindow"
                || cls == "MultitaskingViewFrame" || cls == "TaskSwitcherWnd" || cls == "TaskSwitcherOverlayWnd"
                || cls == "TaskListThumbnailWnd" || cls == "XamlExplorerHostIslandWindow"
                || cls == "Shell_LightDismissOverlay" || cls == "NotifyIconOverflowWindow"
                || cls == "TopLevelWindowForOverflowXamlIsland" || cls == "ApplicationManager_DesktopShellWindow"
                || cls == "DesktopWindowXamlSource" || cls == "Windows.UI.Input.InputSite.WindowClass"
                || cls == "NarratorHelperWindow" || cls == "CEF-OSC-WIDGET"
                || cls == "CiceroUIWndFrame" || cls == "MSCTFIME UI" || cls == "IME";
        }

        internal static bool ComputeNextShowDesktopMode(
            bool currentMode,
            bool hasDesktopHost,
            bool normalAppAboveHost,
            bool raisedAboveSomething,
            bool foregroundIsDesktopHost)
        {
            if (!hasDesktopHost || normalAppAboveHost)
                return false;
            if (raisedAboveSomething || foregroundIsDesktopHost)
                return true;
            return currentMode;
        }

        /// <summary>
        /// Only promote desktop overlays to WS_EX_TOPMOST when Show Desktop actually raised WorkerW/Progman
        /// above overlays or app windows (prevents empty-desktop clicks from leaving overlays topmost over the next opened app!).
        /// </summary>
        internal static bool ShouldPromoteOverlaysForShowDesktop(
            bool inShowDesktopMode,
            bool raisedAboveSomething,
            bool anyOverlayBelowHost)
        {
            return inShowDesktopMode && (raisedAboveSomething || anyOverlayBelowHost);
        }

        private static bool IsDesktopHostCandidate(IntPtr cur, IntPtr primaryHost)
        {
            if (cur == IntPtr.Zero) return false;
            if (cur == primaryHost) return true;
            string cls = GetWindowClassNameSafe(cur);
            if (cls != "WorkerW" && cls != "Progman") return false;
            if (!IsWindowVisible(cur)) return false;
            RECT r;
            if (!GetWindowRect(cur, out r)) return false;
            return (r.Right - r.Left) >= 640 && (r.Bottom - r.Top) >= 480;
        }

        private static bool IsForegroundDesktopHost(IntPtr primaryHost)
        {
            try
            {
                IntPtr fg = GetForegroundWindow();
                if (fg == IntPtr.Zero) return false;
                if (primaryHost != IntPtr.Zero && fg == primaryHost) return true;
                IntPtr root = GetAncestor(fg, GA_ROOT);
                if (primaryHost != IntPtr.Zero && root == primaryHost) return true;
                string fgCls = GetWindowClassNameSafe(fg);
                if (fgCls == "Progman" || fgCls == "WorkerW" || fgCls == "SHELLDLL_DefView" || fgCls == "SysListView32")
                    return true;
                if (root != IntPtr.Zero && root != fg)
                {
                    string rootCls = GetWindowClassNameSafe(root);
                    if (rootCls == "Progman" || rootCls == "WorkerW")
                        return true;
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("Win32Desktop.IsForegroundDesktopHost", diagEx); }
            return false;
        }

        private static bool IsWindowAboveInZOrder(IntPtr upper, IntPtr lower)
        {
            if (upper == IntPtr.Zero || lower == IntPtr.Zero || upper == lower) return true;
            IntPtr cur = GetWindow(upper, GW_HWNDNEXT);
            for (int k = 0; k < 512 && cur != IntPtr.Zero; k++)
            {
                if (cur == lower) return true;
                cur = GetWindow(cur, GW_HWNDNEXT);
            }
            return false;
        }

        private static bool IsNormalAppWindowFast(IntPtr hwnd, HashSet<IntPtr> overlays)
        {
            if (hwnd == IntPtr.Zero || (overlays != null && overlays.Contains(hwnd))) return false;
            if (!IsWindowVisible(hwnd) || IsIconic(hwnd) || IsWindowCloaked(hwnd)) return false;

            long ex = GetWindowLongPtr64(hwnd, GWL_EXSTYLE).ToInt64();
            if ((ex & WS_EX_TOPMOST) != 0) return false;
            if ((ex & WS_EX_TOOLWINDOW) != 0 && (ex & WS_EX_APPWINDOW) == 0) return false;
            if ((ex & WS_EX_TRANSPARENT) != 0 && (ex & WS_EX_NOACTIVATE) != 0) return false;

            string cls = GetWindowClassNameSafe(hwnd);
            if (IsShellTransientOrSystemClass(cls))
            {
                return false;
            }

            RECT r;
            if (!GetWindowRect(hwnd, out r)) return false;
            if (r.Right <= -30000 || r.Bottom <= -30000) return false;
            return (r.Right - r.Left) > 1 && (r.Bottom - r.Top) > 1;
        }

        private static bool IsNormalAppWindow(IntPtr hwnd)
        {
            if (hwnd == IntPtr.Zero || IsRegisteredOverlay(hwnd)) return false;
            return IsNormalAppWindowFast(hwnd, null);
        }

        private static IntPtr GetShowDesktopTopmostAnchor(IntPtr selfHwnd, IntPtr desktopHost)
        {
            IntPtr tray = FindWindow("Shell_TrayWnd", null);
            if (tray != IntPtr.Zero && tray != selfHwnd && IsWindowVisible(tray))
            {
                long ex = GetWindowLongPtr64(tray, GWL_EXSTYLE).ToInt64();
                if ((ex & WS_EX_TOPMOST) != 0)
                {
                    if (desktopHost == IntPtr.Zero || IsWindowAboveInZOrder(tray, desktopHost))
                        return tray;
                }
            }
            return HWND_TOPMOST;
        }

        /// <summary>
        /// Detects whether Windows Explorer's "Show Desktop" (Win+D / bottom-right TrayShowDesktopButtonWClass /
        /// Alt+Tab -> Desktop) has raised the Desktop host (WorkerW/Progman) above normal application windows or
        /// visible desktop overlays, or activated the Desktop host with no normal apps above it.
        /// Immediately returns false the instant ANY real normal app window sits above the desktop host.
        /// </summary>
        public static bool RefreshShowDesktopMode()
        {
            IntPtr host = GetDesktopHostWindow();
            if (host == IntPtr.Zero)
            {
                _inShowDesktopMode = false;
                _showDesktopTopmostActive = false;
                return false;
            }

            var overlays = SnapshotRegisteredOverlays();
            bool seenHost = false;
            bool normalAppAboveHost = false;
            bool raisedAboveSomething = false;
            bool overlayBelowHost = false;

            EnumWindows(delegate(IntPtr cur, IntPtr lParam)
            {
                if (!seenHost && IsDesktopHostCandidate(cur, host))
                {
                    seenHost = true;
                    return true;
                }
                if (!IsWindowVisible(cur)) return true;
                if (!seenHost)
                {
                    if (IsNormalAppWindowFast(cur, overlays))
                    {
                        normalAppAboveHost = true;
                        return false;
                    }
                    return true;
                }
                if (overlays.Contains(cur))
                {
                    raisedAboveSomething = true;
                    overlayBelowHost = true;
                    return false;
                }
                if (IsNormalAppWindowFast(cur, overlays))
                {
                    raisedAboveSomething = true;
                    return false;
                }
                return true;
            }, IntPtr.Zero);

            _inShowDesktopMode = ComputeNextShowDesktopMode(
                _inShowDesktopMode,
                seenHost,
                normalAppAboveHost,
                raisedAboveSomething,
                IsForegroundDesktopHost(host));
            _showDesktopTopmostActive = ShouldPromoteOverlaysForShowDesktop(_inShowDesktopMode, raisedAboveSomething, overlayBelowHost);
            return _inShowDesktopMode;
        }

        /// <summary>
        /// Single-pass Z-order synchronizer for ALL desktop-layer overlays (ZoneFrames, DragHandles, TopSystemBar, DockBar,
        /// DynamicIsland, DesktopOrganizer, Widgets):
        /// replaces 14-16 separate EnumWindows calls on the WPF UI thread with ONE ultra-fast snapshot pass (&lt; 0.3ms),
        /// simultaneously updating Show Desktop state (covering Win+D, taskbar Show Desktop button, Alt+Tab -> Desktop,
        /// and Wallpaper Engine sibling WorkerW) and only issuing SetWindowPos for overlays that actually drifted!
        /// </summary>
        public static void SyncDesktopOverlaysZOrder(IList<IntPtr> lockedOverlays)
        {
            if (lockedOverlays == null || lockedOverlays.Count == 0)
            {
                RefreshShowDesktopMode();
                return;
            }

            IntPtr host = GetDesktopHostWindow();
            if (host == IntPtr.Zero)
            {
                _inShowDesktopMode = false;
                _showDesktopTopmostActive = false;
                return;
            }

            var overlays = SnapshotRegisteredOverlays();
            var targetSet = new HashSet<IntPtr>();
            for (int i = 0; i < lockedOverlays.Count; i++)
            {
                IntPtr h = lockedOverlays[i];
                if (h != IntPtr.Zero) targetSet.Add(h);
            }
            if (targetSet.Count == 0)
            {
                RefreshShowDesktopMode();
                return;
            }

            IntPtr trayHwnd = FindWindow("Shell_TrayWnd", null);
            var targetRank = new Dictionary<IntPtr, int>(targetSet.Count);
            int topDesktopRank = -1;
            IntPtr topDesktopHwnd = IntPtr.Zero;
            int trayRank = -1;
            int lowestNormalAppRank = -1;
            int lastVisibleNonTopmostRank = -1;
            bool normalAppAboveHost = false;
            bool raisedAboveSomething = false;
            IntPtr lowestNormalAppAboveHost = IntPtr.Zero;
            IntPtr lastNonTopmostAboveHost = IntPtr.Zero;
            var bottomNonTopmostAnchors = new List<IntPtr>(8);
            int rank = 0;

            EnumWindows(delegate(IntPtr cur, IntPtr lParam)
            {
                int r = rank++;
                if (trayHwnd != IntPtr.Zero && cur == trayHwnd)
                {
                    trayRank = r;
                }
                if (topDesktopRank < 0 && IsDesktopHostCandidate(cur, host))
                {
                    topDesktopRank = r;
                    topDesktopHwnd = cur;
                    return true;
                }
                if (targetSet.Contains(cur))
                {
                    targetRank[cur] = r;
                }
                if (!IsWindowVisible(cur))
                {
                    if (topDesktopRank < 0 && !overlays.Contains(cur))
                    {
                        long exHidden = GetWindowLongPtr64(cur, GWL_EXSTYLE).ToInt64();
                        if ((exHidden & WS_EX_TOPMOST) == 0) lastNonTopmostAboveHost = cur;
                    }
                    return true;
                }
                if (topDesktopRank < 0)
                {
                    if (!overlays.Contains(cur))
                    {
                        long ex = GetWindowLongPtr64(cur, GWL_EXSTYLE).ToInt64();
                        if ((ex & WS_EX_TOPMOST) == 0)
                        {
                            lastNonTopmostAboveHost = cur;
                            lastVisibleNonTopmostRank = r;
                            if (bottomNonTopmostAnchors.Count >= 6) bottomNonTopmostAnchors.RemoveAt(0);
                            bottomNonTopmostAnchors.Add(cur);
                            if (IsNormalAppWindowFast(cur, overlays))
                            {
                                normalAppAboveHost = true;
                                lowestNormalAppAboveHost = cur;
                                lowestNormalAppRank = r;
                            }
                        }
                    }
                }
                else if (!normalAppAboveHost && !raisedAboveSomething)
                {
                    if (overlays.Contains(cur) || IsNormalAppWindowFast(cur, overlays))
                    {
                        raisedAboveSomething = true;
                    }
                }
                return true;
            }, IntPtr.Zero);

            bool anyTargetBelowHost = false;
            for (int i = 0; i < lockedOverlays.Count; i++)
            {
                IntPtr h = lockedOverlays[i];
                if (h == IntPtr.Zero || !IsWindowVisible(h)) continue;
                int mr;
                if (!targetRank.TryGetValue(h, out mr) || (topDesktopRank >= 0 && mr > topDesktopRank))
                {
                    anyTargetBelowHost = true;
                    break;
                }
            }

            bool fgIsDesktop = IsForegroundDesktopHost(host);
            _inShowDesktopMode = ComputeNextShowDesktopMode(
                _inShowDesktopMode,
                topDesktopRank >= 0,
                normalAppAboveHost,
                raisedAboveSomething,
                fgIsDesktop);
            bool promoteTopmost = ShouldPromoteOverlaysForShowDesktop(_inShowDesktopMode, raisedAboveSomething, anyTargetBelowHost);
            _showDesktopTopmostActive = promoteTopmost;

            IntPtr effectiveDesktopHost = topDesktopHwnd != IntPtr.Zero ? topDesktopHwnd : host;
            bool trayAboveDesktop = trayHwnd != IntPtr.Zero
                && trayRank >= 0
                && (topDesktopRank < 0 || trayRank < topDesktopRank)
                && IsWindowVisible(trayHwnd)
                && ((GetWindowLongPtr64(trayHwnd, GWL_EXSTYLE).ToInt64() & WS_EX_TOPMOST) != 0);
            IntPtr trayAnchor = (promoteTopmost && trayAboveDesktop) ? trayHwnd : HWND_TOPMOST;
            int requiredBelowRank = Math.Max(lowestNormalAppRank, lastVisibleNonTopmostRank);

            for (int i = 0; i < lockedOverlays.Count; i++)
            {
                IntPtr hwnd = lockedOverlays[i];
                if (hwnd == IntPtr.Zero) continue;
                if (IsIconic(hwnd))
                {
                    ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                }
                else if (!IsWindowVisible(hwnd))
                {
                    continue;
                }

                long exSelf = GetWindowLongPtr64(hwnd, GWL_EXSTYLE).ToInt64();
                bool isTopmost = (exSelf & WS_EX_TOPMOST) != 0;
                int myRank;
                bool hasRank = targetRank.TryGetValue(hwnd, out myRank);
                bool belowHost = !hasRank || (topDesktopRank >= 0 && myRank > topDesktopRank);

                if (promoteTopmost)
                {
                    bool alreadyBelowTrayAndAboveHost = false;
                    if (isTopmost && !belowHost)
                    {
                        if (trayAnchor == HWND_TOPMOST || trayAnchor == hwnd)
                        {
                            alreadyBelowTrayAndAboveHost = true;
                        }
                        else
                        {
                            IntPtr prev = GetWindow(hwnd, GW_HWNDPREV);
                            for (int k = 0; k < 256 && prev != IntPtr.Zero; k++)
                            {
                                if (prev == trayAnchor) { alreadyBelowTrayAndAboveHost = true; break; }
                                prev = GetWindow(prev, GW_HWNDPREV);
                            }
                        }
                    }

                    if (!isTopmost || belowHost || !alreadyBelowTrayAndAboveHost)
                    {
                        if (!isTopmost || belowHost)
                        {
                            SetOverlayZOrderDirect(hwnd, HWND_TOPMOST);
                        }
                        if (trayAnchor != IntPtr.Zero && trayAnchor != HWND_TOPMOST && trayAnchor != hwnd)
                        {
                            SetOverlayZOrderDirect(hwnd, trayAnchor);
                            // Safety verify: if Windows/Wallpaper Engine wedged WorkerW right below Shell_TrayWnd,
                            // never allow the overlay to stay trapped beneath the desktop host!
                            if (effectiveDesktopHost != IntPtr.Zero && !IsWindowAboveInZOrder(hwnd, effectiveDesktopHost))
                            {
                                SetOverlayZOrderDirect(hwnd, HWND_TOPMOST);
                            }
                        }
                    }
                    continue;
                }

                bool aboveAnyNonTopmost = hasRank && requiredBelowRank >= 0 && myRank < requiredBelowRank;

                if (isTopmost || !hasRank || belowHost || aboveAnyNonTopmost || topDesktopRank < 0)
                {
                    if (isTopmost)
                    {
                        SetOverlayZOrderDirect(hwnd, HWND_NOTOPMOST, SWP_NOREDRAW);
                    }
                    bool placed = false;
                    for (int ai = bottomNonTopmostAnchors.Count - 1; ai >= 0; ai--)
                    {
                        IntPtr anc = bottomNonTopmostAnchors[ai];
                        if (anc != IntPtr.Zero && anc != hwnd && SetOverlayZOrderDirect(hwnd, anc))
                        {
                            placed = true;
                            break;
                        }
                    }
                    if (!placed && lastNonTopmostAboveHost != IntPtr.Zero && lastNonTopmostAboveHost != hwnd)
                    {
                        placed = SetOverlayZOrderDirect(hwnd, lastNonTopmostAboveHost);
                    }
                    if (!placed && lowestNormalAppAboveHost != IntPtr.Zero && lowestNormalAppAboveHost != hwnd)
                    {
                        placed = SetOverlayZOrderDirect(hwnd, lowestNormalAppAboveHost);
                    }
                    if (!placed)
                    {
                        SetOverlayZOrderDirect(hwnd, HWND_NOTOPMOST);
                    }
                }
            }
        }

        /// <summary>
        /// Returns the exact Z-order anchor right ABOVE the active Desktop host (WorkerW/Progman)
        /// and right BELOW all visible normal application windows (or HWND_NOTOPMOST when no normal apps sit above host).
        /// Uses full EnumWindows TOP->BOTTOM enumeration so busy desktops with 500+ hidden helper HWNDs NEVER fall back to HWND_TOP!
        /// </summary>
        public static IntPtr GetInsertAfterAboveDesktop(IntPtr selfHwnd)
        {
            IntPtr fallback;
            return ResolveDesktopInsertAnchor(selfHwnd, GetDesktopHostWindow(), out fallback);
        }

        private static IntPtr ResolveDesktopInsertAnchor(IntPtr selfHwnd, IntPtr host, out IntPtr fallbackNonTopmostAboveHost)
        {
            fallbackNonTopmostAboveHost = IntPtr.Zero;
            if (host == IntPtr.Zero) return HWND_BOTTOM;

            var overlays = SnapshotRegisteredOverlays();
            IntPtr lastVisibleNonTopmostAboveHost = IntPtr.Zero;
            IntPtr lowestNormalAppAboveHost = IntPtr.Zero;
            IntPtr lastNonTopmostAboveHost = IntPtr.Zero;

            EnumWindows(delegate(IntPtr cur, IntPtr lParam)
            {
                if (IsDesktopHostCandidate(cur, host))
                {
                    return false;
                }
                if (cur == selfHwnd || overlays.Contains(cur))
                {
                    return true;
                }
                long ex = GetWindowLongPtr64(cur, GWL_EXSTYLE).ToInt64();
                if ((ex & WS_EX_TOPMOST) == 0)
                {
                    lastNonTopmostAboveHost = cur;
                    if (IsWindowVisible(cur))
                    {
                        lastVisibleNonTopmostAboveHost = cur;
                        if (IsNormalAppWindowFast(cur, overlays))
                        {
                            lowestNormalAppAboveHost = cur;
                        }
                    }
                }
                return true;
            }, IntPtr.Zero);

            fallbackNonTopmostAboveHost = lastNonTopmostAboveHost;
            if (lastVisibleNonTopmostAboveHost != IntPtr.Zero) return lastVisibleNonTopmostAboveHost;
            if (lowestNormalAppAboveHost != IntPtr.Zero) return lowestNormalAppAboveHost;
            return (lastNonTopmostAboveHost != IntPtr.Zero) ? lastNonTopmostAboveHost : HWND_NOTOPMOST;
        }

        /// <summary>
        /// Moves a desktop overlay HWND atomically in physical pixels without triggering Z-order EnumWindows scans.
        /// </summary>
        public static void MoveOverlayPxAtomic(IntPtr hwnd, int xPx, int yPx)
        {
            if (hwnd == IntPtr.Zero) return;
            IntPtr prev = _selfMovingOverlayHwnd;
            _selfMovingOverlayHwnd = hwnd;
            try
            {
                SetWindowPos(hwnd, IntPtr.Zero, xPx, yPx, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            }
            finally
            {
                _selfMovingOverlayHwnd = prev;
            }
        }

        /// <summary>
        /// Updates a Window's position and size in a single atomic SetWindowPos call (eliminating 4 sequential
        /// Left/Top/Width/Height DWM/WM_WINDOWPOSCHANGING roundtrips). Falls back to DIP properties before Show().
        /// </summary>
        public static void SetOverlayBoundsDipAtomic(Window win, double leftDip, double topDip, double widthDip, double heightDip)
        {
            if (win == null) return;
            IntPtr hwnd = new WindowInteropHelper(win).Handle;
            if (hwnd == IntPtr.Zero)
            {
                win.Left = leftDip;
                win.Top = topDip;
                win.Width = widthDip;
                win.Height = heightDip;
                return;
            }

            double dpiX = 1.0, dpiY = 1.0;
            try
            {
                var src = PresentationSource.FromVisual(win);
                if (src != null && src.CompositionTarget != null)
                {
                    dpiX = src.CompositionTarget.TransformToDevice.M11;
                    dpiY = src.CompositionTarget.TransformToDevice.M22;
                }
                else
                {
                    var m = GetFastScreenMetrics();
                    if (m.DpiScaleX >= 0.5) dpiX = m.DpiScaleX;
                    if (m.DpiScaleY >= 0.5) dpiY = m.DpiScaleY;
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("Win32Desktop.SetOverlayBoundsDipAtomic", diagEx); }

            int pxX = (int)Math.Round(leftDip * dpiX);
            int pxY = (int)Math.Round(topDip * dpiY);
            int pxW = Math.Max(1, (int)Math.Round(widthDip * dpiX));
            int pxH = Math.Max(1, (int)Math.Round(heightDip * dpiY));

            IntPtr prev = _selfMovingOverlayHwnd;
            _selfMovingOverlayHwnd = hwnd;
            try
            {
                SetWindowPos(hwnd, IntPtr.Zero, pxX, pxY, pxW, pxH, SWP_NOZORDER | SWP_NOACTIVATE);
                // Sync WPF local Left/Top/Width/Height so ResizeMode.NoResize + AllowsTransparency windows
                // update ActualWidth/ActualHeight and Content layout without clipping to prior collapsed bounds.
                if (double.IsNaN(win.Left) || Math.Abs(win.Left - leftDip) > 0.05) win.Left = leftDip;
                if (double.IsNaN(win.Top) || Math.Abs(win.Top - topDip) > 0.05) win.Top = topDip;
                if (double.IsNaN(win.Width) || Math.Abs(win.Width - widthDip) > 0.05) win.Width = widthDip;
                if (double.IsNaN(win.Height) || Math.Abs(win.Height - heightDip) > 0.05) win.Height = heightDip;
            }
            finally
            {
                _selfMovingOverlayHwnd = prev;
            }
        }

        private static bool SetOverlayZOrderDirect(IntPtr hwnd, IntPtr insertAfter, uint extraFlags = 0)
        {
            IntPtr prev = _enforcingOverlayHwnd;
            _enforcingOverlayHwnd = hwnd;
            try
            {
                return SetWindowPos(hwnd, insertAfter, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | extraFlags);
            }
            finally
            {
                _enforcingOverlayHwnd = prev;
            }
        }

        /// <summary>
        /// Ensures a desktop-layer window stays strictly ABOVE the Desktop host (surviving Windows "Show Desktop"
        /// by temporarily tucking right under Shell_TrayWnd while WorkerW is raised) and strictly BELOW all
        /// non-topmost application windows (including minimized ones) the instant any app window is restored or opened!
        /// </summary>
        public static void EnsureWindowAboveDesktop(IntPtr hwnd, bool allowHidden = false)
        {
            if (hwnd == IntPtr.Zero) return;

            if (IsIconic(hwnd))
            {
                ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
            else if (!allowHidden && !IsWindowVisible(hwnd))
            {
                return;
            }

            long exSelf = GetWindowLongPtr64(hwnd, GWL_EXSTYLE).ToInt64();
            bool isTopmost = (exSelf & WS_EX_TOPMOST) != 0;

            IntPtr host = GetDesktopHostWindow();

            if (_showDesktopTopmostActive)
            {
                bool belowDesktop = host != IntPtr.Zero && !IsWindowAboveInZOrder(hwnd, host);
                if (!isTopmost || belowDesktop)
                {
                    SetOverlayZOrderDirect(hwnd, HWND_TOPMOST);
                }
                IntPtr trayAnchor = GetShowDesktopTopmostAnchor(hwnd, host);
                if (trayAnchor != HWND_TOPMOST && trayAnchor != hwnd)
                {
                    // Skip redundant Z-order churn ONLY if already topmost, above desktop host, AND tucked below Shell_TrayWnd
                    bool alreadyBelowTray = false;
                    if (isTopmost && !belowDesktop)
                    {
                        IntPtr prev = GetWindow(hwnd, GW_HWNDPREV);
                        for (int i = 0; i < 512 && prev != IntPtr.Zero; i++)
                        {
                            if (prev == trayAnchor) { alreadyBelowTray = true; break; }
                            prev = GetWindow(prev, GW_HWNDPREV);
                        }
                    }
                    if (!alreadyBelowTray)
                    {
                        SetOverlayZOrderDirect(hwnd, trayAnchor);
                        if (host != IntPtr.Zero && !IsWindowAboveInZOrder(hwnd, host))
                        {
                            SetOverlayZOrderDirect(hwnd, HWND_TOPMOST);
                        }
                    }
                }
                return;
            }

            if (host == IntPtr.Zero)
            {
                if (isTopmost) SetOverlayZOrderDirect(hwnd, HWND_NOTOPMOST);
                return;
            }

            // Single full EnumWindows pass: anchor directly right above WorkerW (below ALL visible/minimized non-topmost apps).
            bool seenSelf = false;
            bool seenHost = false;
            bool belowHost = false;
            bool aboveAnyNonTopmost = false;
            IntPtr lowestNormalAppAboveHost = IntPtr.Zero;
            IntPtr lastNonTopmostAboveHost = IntPtr.Zero;
            var bottomNonTopmostAnchors = new List<IntPtr>(8);
            var overlays = SnapshotRegisteredOverlays();

            EnumWindows(delegate(IntPtr cur, IntPtr lParam)
            {
                if (cur == hwnd)
                {
                    seenSelf = true;
                    if (seenHost) belowHost = true;
                    return true;
                }
                if (!seenHost && IsDesktopHostCandidate(cur, host))
                {
                    seenHost = true;
                    return true;
                }
                if (!seenHost && !overlays.Contains(cur))
                {
                    long ex = GetWindowLongPtr64(cur, GWL_EXSTYLE).ToInt64();
                    if ((ex & WS_EX_TOPMOST) == 0)
                    {
                        lastNonTopmostAboveHost = cur;
                        if (IsWindowVisible(cur))
                        {
                            if (bottomNonTopmostAnchors.Count >= 6) bottomNonTopmostAnchors.RemoveAt(0);
                            bottomNonTopmostAnchors.Add(cur);
                            if (seenSelf) aboveAnyNonTopmost = true;
                            if (IsNormalAppWindowFast(cur, overlays))
                            {
                                lowestNormalAppAboveHost = cur;
                            }
                        }
                    }
                }
                return true;
            }, IntPtr.Zero);

            if (allowHidden || isTopmost || belowHost || aboveAnyNonTopmost || !seenHost)
            {
                if (isTopmost)
                {
                    // Explicitly strip WS_EX_TOPMOST without intermediate redraw before inserting at the desktop bottom slot
                    SetOverlayZOrderDirect(hwnd, HWND_NOTOPMOST, SWP_NOREDRAW);
                }
                bool placed = false;
                for (int ai = bottomNonTopmostAnchors.Count - 1; ai >= 0; ai--)
                {
                    IntPtr anc = bottomNonTopmostAnchors[ai];
                    if (anc != IntPtr.Zero && anc != hwnd && SetOverlayZOrderDirect(hwnd, anc))
                    {
                        placed = true;
                        break;
                    }
                }
                if (!placed && lastNonTopmostAboveHost != IntPtr.Zero && lastNonTopmostAboveHost != hwnd)
                {
                    placed = SetOverlayZOrderDirect(hwnd, lastNonTopmostAboveHost);
                }
                if (!placed && lowestNormalAppAboveHost != IntPtr.Zero && lowestNormalAppAboveHost != hwnd)
                {
                    placed = SetOverlayZOrderDirect(hwnd, lowestNormalAppAboveHost);
                }
                if (!placed)
                {
                    SetOverlayZOrderDirect(hwnd, HWND_NOTOPMOST);
                }
            }
        }
    }
}
