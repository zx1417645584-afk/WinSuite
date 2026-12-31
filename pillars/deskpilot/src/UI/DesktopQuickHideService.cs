using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;
using System.Windows;
using System.Windows.Interop;
using System.Windows.Threading;

namespace DeskPilot
{
    /// <summary>
    /// Native, zero-blocking Desktop Quick-Hide controller:
    /// - Uses asynchronous Raw Input (WM_INPUT + RIDEV_INPUTSINK) via DeskPilot.NativeCore.dll (with managed Raw Input fallback)
    ///   so mouse cursor & third-party apps experience 0% hook blocking or cursor drift
    /// - Verifies empty desktop background (never hijacks double-clicking a desktop icon!)
    /// - Optionally auto-hides desktop icons after idle timeout (exempt during fullscreen/occluded desktop)
    /// - Always restores icons cleanly on disable or application exit
    /// </summary>
    public sealed class DesktopQuickHideService : IDisposable
    {
        private const int WM_INPUT = 0x00FF;
        private const uint RID_INPUT = 0x10000003;
        private const uint RIM_TYPEMOUSE = 0;
        private const ushort RI_MOUSE_LEFT_BUTTON_DOWN = 0x0001;
        private const ushort RI_MOUSE_RIGHT_BUTTON_DOWN = 0x0004;
        private const ushort RI_MOUSE_MIDDLE_BUTTON_DOWN = 0x0010;
        private const uint RIDEV_REMOVE = 0x00000001;
        private const uint RIDEV_INPUTSINK = 0x00000100;

        [StructLayout(LayoutKind.Sequential)]
        private struct RECT
        {
            public int Left;
            public int Top;
            public int Right;
            public int Bottom;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct POINT
        {
            public int X;
            public int Y;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct RAWINPUTDEVICE
        {
            public ushort usUsagePage;
            public ushort usUsage;
            public uint dwFlags;
            public IntPtr hwndTarget;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct RAWINPUTHEADER
        {
            public uint dwType;
            public uint dwSize;
            public IntPtr hDevice;
            public IntPtr wParam;
        }

        [StructLayout(LayoutKind.Explicit)]
        private struct RAWMOUSE
        {
            [FieldOffset(0)] public ushort usFlags;
            [FieldOffset(4)] public uint ulButtons;
            [FieldOffset(4)] public ushort usButtonFlags;
            [FieldOffset(6)] public ushort usButtonData;
            [FieldOffset(8)] public uint ulRawButtons;
            [FieldOffset(12)] public int lLastX;
            [FieldOffset(16)] public int lLastY;
            [FieldOffset(20)] public uint ulExtraInformation;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct RAWINPUT
        {
            public RAWINPUTHEADER header;
            public RAWMOUSE mouse;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct LASTINPUTINFO
        {
            public uint cbSize;
            public uint dwTime;
        }

        [DllImport("user32.dll", SetLastError = true)]
        private static extern bool RegisterRawInputDevices(RAWINPUTDEVICE[] pRawInputDevices, uint uiNumDevices, uint cbSize);

        [DllImport("user32.dll", SetLastError = true)]
        private static extern uint GetRawInputData(IntPtr hRawInput, uint uiCommand, out RAWINPUT pData, ref uint pcbSize, uint cbSizeHeader);

        [DllImport("user32.dll")]
        private static extern bool GetCursorPos(out POINT lpPoint);

        [DllImport("user32.dll")]
        private static extern IntPtr WindowFromPoint(POINT pt);

        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        private static extern int GetClassNameW(IntPtr hWnd, StringBuilder lpClassName, int nMaxCount);

        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        private static extern IntPtr FindWindowW(string lpClassName, string lpWindowName);

        [DllImport("user32.dll")]
        private static extern bool IsWindowVisible(IntPtr hWnd);

        [DllImport("user32.dll")]
        private static extern bool GetWindowRect(IntPtr hWnd, out RECT lpRect);

        [DllImport("user32.dll")]
        private static extern IntPtr GetParent(IntPtr hWnd);

        [DllImport("user32.dll")]
        private static extern uint GetDoubleClickTime();

        [DllImport("user32.dll")]
        private static extern bool GetLastInputInfo(ref LASTINPUTINFO plii);

        [DllImport("user32.dll")]
        private static extern bool ScreenToClient(IntPtr hWnd, ref POINT lpPoint);

        [DllImport("user32.dll")]
        private static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);

        [DllImport("user32.dll", SetLastError = true)]
        private static extern IntPtr SendMessageTimeout(IntPtr hWnd, uint Msg, IntPtr wParam, IntPtr lParam, uint fuFlags, uint uTimeout, out IntPtr lpdwResult);

        private const uint SMTO_ABORTIFHUNG = 0x0002;

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern IntPtr OpenProcess(uint dwDesiredAccess, bool bInheritHandle, uint dwProcessId);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern IntPtr VirtualAllocEx(IntPtr hProcess, IntPtr lpAddress, uint dwSize, uint flAllocationType, uint flProtect);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool VirtualFreeEx(IntPtr hProcess, IntPtr lpAddress, uint dwSize, uint dwFreeType);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool WriteProcessMemory(IntPtr hProcess, IntPtr lpBaseAddress, byte[] lpBuffer, uint nSize, out IntPtr lpNumberOfBytesWritten);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool CloseHandle(IntPtr hObject);

        private const uint LVM_HITTEST = 0x1012;
        private const uint PROCESS_VM_OPERATION = 0x0008;
        private const uint PROCESS_VM_WRITE = 0x0020;
        private const uint MEM_COMMIT = 0x1000;
        private const uint MEM_RESERVE = 0x2000;
        private const uint MEM_RELEASE = 0x8000;
        private const uint PAGE_READWRITE = 0x04;

        private readonly DesktopIconHidePolicy _policy = new DesktopIconHidePolicy();
        private readonly Action _onVisibilityChanged;
        private readonly Dispatcher _dispatcher;
        private readonly DispatcherTimer _idleTimer;
        private readonly NativeCoreInterop.MouseDoubleClickCallback _nativeDblClickProc;
        private readonly NativeCoreInterop.MouseInputCallback _nativeWakeProc;
        private HwndSource _rawInputHost;
        private bool _usingNativeRawInput;
        private DesktopQuickHideConfig _config = new DesktopQuickHideConfig();

        private long _lastClickTickMs;
        private int _lastClickX;
        private int _lastClickY;
        private long _lastMoveSignalMs;
        private bool _desktopCovered;
        private bool _disposed;
        private int _toggleInFlight;

        public bool IsHiddenByPolicy { get { return _policy.IsHiddenByPolicy; } }
        internal bool IsMouseHookRunningForTest { get { return _usingNativeRawInput || _rawInputHost != null; } }

        public DesktopQuickHideService(Dispatcher dispatcher, Action onVisibilityChanged)
        {
            _dispatcher = dispatcher ?? Dispatcher.CurrentDispatcher;
            _onVisibilityChanged = onVisibilityChanged;
            _nativeDblClickProc = OnNativeDoubleClick;
            _nativeWakeProc = OnNativeInputWake;
            _idleTimer = new DispatcherTimer(DispatcherPriority.Background, _dispatcher)
            {
                Interval = TimeSpan.FromSeconds(1)
            };
            _idleTimer.Tick += OnIdleTimerTick;
        }

        public void SetDesktopCovered(bool covered)
        {
            if (_desktopCovered == covered) return;
            _desktopCovered = covered;
            SyncMouseHookActivation();
        }

        private void SyncMouseHookActivation()
        {
            if (_disposed) return;
            bool featureNeedsMouse = _config != null && _config.Enabled
                && (_config.DoubleClickDesktopToToggle || (_config.AutoHideIdleEnabled && _config.ShowOnDesktopInput));
            // CRITICAL for zero mouse drift / zero cursor lag in external apps & games:
            // Unregister Raw Input (RIDEV_INPUTSINK) completely whenever the desktop is covered by any foreground app
            // (unless icons are currently auto-hidden and waiting for wake input).
            bool shouldListen = featureNeedsMouse && (!_desktopCovered || _policy.IsAutoHidden);
            if (shouldListen) EnsureMouseHook();
            else RemoveMouseHook();

            if (_config != null && _config.Enabled && _config.AutoHideIdleEnabled && (!_desktopCovered || _policy.IsAutoHidden))
            {
                if (!_idleTimer.IsEnabled) _idleTimer.Start();
            }
            else
            {
                if (_idleTimer.IsEnabled) _idleTimer.Stop();
            }
        }

        public void ApplyConfig(DesktopQuickHideConfig config)
        {
            if (_disposed) return;
            _config = config ?? new DesktopQuickHideConfig();
            _policy.Configure(_config);

            if (!_config.Enabled)
            {
                StopHooksAndRestore();
                return;
            }

            if (!_config.AutoHideIdleEnabled && _policy.IsAutoHidden)
            {
                ExecutePolicyAction(DesktopHideAction.RestoreAutomatically);
            }
            SyncMouseHookActivation();
        }

        public bool ToggleNow()
        {
            if (_disposed) return false;
            DesktopHideObservation obs = BuildObservation();
            DesktopHideAction act = _policy.OnManualToggleCommand(obs);
            return ExecutePolicyAction(act);
        }

        public void RestoreIfHidden()
        {
            DesktopHideObservation obs = BuildObservation();
            DesktopHideAction act = _policy.OnStop(obs);
            if (act != DesktopHideAction.None)
                ExecutePolicyAction(act);
        }

        private void StopHooksAndRestore()
        {
            _idleTimer.Stop();
            RemoveMouseHook();
            RestoreIfHidden();
        }

        private void EnsureMouseHook()
        {
            if (_usingNativeRawInput || _rawInputHost != null) return;
            try
            {
                // Prefer GC-immune dedicated native Win32 Raw Input (WM_INPUT + RIDEV_INPUTSINK) thread from DeskPilot.NativeCore.dll
                if (NativeCoreInterop.TryStartMouseHook(_nativeDblClickProc, _nativeWakeProc, 160))
                {
                    _usingNativeRawInput = true;
                    NativeCoreInterop.SetMouseHookNotifyMove(_policy.IsAutoHidden);
                    return;
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("DesktopQuickHideService.EnsureMouseHook.Native", diagEx); }

            // Managed asynchronous WM_INPUT + RIDEV_INPUTSINK fallback (zero WH_MOUSE_LL hook blocking)
            try
            {
                var p = new HwndSourceParameters("DeskPilot.QuickHideRawInput")
                {
                    WindowStyle = 0,
                    Width = 0,
                    Height = 0,
                    ParentWindow = new IntPtr(-3) // HWND_MESSAGE
                };
                _rawInputHost = new HwndSource(p);
                _rawInputHost.AddHook(OnManagedRawInputWndProc);
                var rid = new[]
                {
                    new RAWINPUTDEVICE
                    {
                        usUsagePage = 0x01,
                        usUsage = 0x02,
                        dwFlags = RIDEV_INPUTSINK,
                        hwndTarget = _rawInputHost.Handle
                    }
                };
                if (!RegisterRawInputDevices(rid, 1, (uint)Marshal.SizeOf(typeof(RAWINPUTDEVICE))))
                {
                    _rawInputHost.RemoveHook(OnManagedRawInputWndProc);
                    _rawInputHost.Dispose();
                    _rawInputHost = null;
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("DesktopQuickHideService.EnsureMouseHook.ManagedRawInput", diagEx); }
        }

        private void RemoveMouseHook()
        {
            if (_usingNativeRawInput)
            {
                _usingNativeRawInput = false;
                try { NativeCoreInterop.StopMouseHook(); } catch (Exception diagEx) { DiagLog.Swallow("DesktopQuickHideService.RemoveMouseHook.Native", diagEx); }
            }
            if (_rawInputHost == null) return;
            try
            {
                var rid = new[]
                {
                    new RAWINPUTDEVICE
                    {
                        usUsagePage = 0x01,
                        usUsage = 0x02,
                        dwFlags = RIDEV_REMOVE,
                        hwndTarget = IntPtr.Zero
                    }
                };
                RegisterRawInputDevices(rid, 1, (uint)Marshal.SizeOf(typeof(RAWINPUTDEVICE)));
                _rawInputHost.RemoveHook(OnManagedRawInputWndProc);
                _rawInputHost.Dispose();
            }
            catch (Exception diagEx) { DiagLog.Swallow("DesktopQuickHideService.RemoveMouseHook", diagEx); }
            _rawInputHost = null;
        }

        private void OnNativeDoubleClick(int screenX, int screenY)
        {
            if (_disposed) return;
            _dispatcher.BeginInvoke(DispatcherPriority.Input, new Action(delegate
            {
                HandlePotentialDesktopDoubleClick(screenX, screenY);
            }));
        }

        private void OnNativeInputWake()
        {
            if (_disposed || !_policy.IsAutoHidden) return;
            _dispatcher.BeginInvoke(DispatcherPriority.Background, new Action(HandleDesktopInputRestore));
        }

        private IntPtr OnManagedRawInputWndProc(IntPtr hwnd, int msg, IntPtr wParam, IntPtr lParam, ref bool handled)
        {
            if (msg == WM_INPUT && !_disposed && lParam != IntPtr.Zero)
            {
                RAWINPUT raw;
                uint cbSize = (uint)Marshal.SizeOf(typeof(RAWINPUT));
                uint cbHeader = (uint)Marshal.SizeOf(typeof(RAWINPUTHEADER));
                if (GetRawInputData(lParam, RID_INPUT, out raw, ref cbSize, cbHeader) != unchecked((uint)-1)
                    && raw.header.dwType == RIM_TYPEMOUSE)
                {
                    if ((raw.mouse.usButtonFlags & (RI_MOUSE_RIGHT_BUTTON_DOWN | RI_MOUSE_MIDDLE_BUTTON_DOWN)) != 0)
                    {
                        _lastClickTickMs = 0;
                    }
                    else if ((raw.mouse.usButtonFlags & RI_MOUSE_LEFT_BUTTON_DOWN) != 0)
                    {
                        POINT pt;
                        if (GetCursorPos(out pt) && IsPointOnDesktopSurfaceSync(pt.X, pt.Y))
                        {
                            long now = Environment.TickCount & 0x7FFFFFFF;
                            uint dblMs = GetDoubleClickTime();
                            if (dblMs < 180 || dblMs > 1200) dblMs = 500;

                            int dx = Math.Abs(pt.X - _lastClickX);
                            int dy = Math.Abs(pt.Y - _lastClickY);
                            long dt = now - _lastClickTickMs;

                            if (ShouldTriggerDesktopDoubleClick(_lastClickTickMs != 0, true, dt, dblMs, dx, dy))
                            {
                                _lastClickTickMs = 0;
                                HandlePotentialDesktopDoubleClick(pt.X, pt.Y);
                            }
                            else
                            {
                                _lastClickTickMs = now;
                                _lastClickX = pt.X;
                                _lastClickY = pt.Y;
                                if (_policy.IsAutoHidden)
                                    HandleDesktopInputRestore();
                            }
                        }
                        else
                        {
                            _lastClickTickMs = 0;
                        }
                    }
                    else if ((raw.mouse.lLastX != 0 || raw.mouse.lLastY != 0) && _policy.IsAutoHidden)
                    {
                        long now = Environment.TickCount & 0x7FFFFFFF;
                        if (now - _lastMoveSignalMs >= 160)
                        {
                            POINT pt;
                            if (GetCursorPos(out pt) && IsPointOnDesktopSurfaceSync(pt.X, pt.Y))
                            {
                                _lastMoveSignalMs = now;
                                HandleDesktopInputRestore();
                            }
                        }
                    }
                }
            }
            return IntPtr.Zero;
        }

        private void HandleDesktopInputRestore()
        {
            if (_disposed || !_policy.IsAutoHidden || _desktopCovered) return;
            POINT pt;
            if (!GetCursorPos(out pt) || !IsPointOnDesktopSurfaceSync(pt.X, pt.Y)) return;
            DesktopHideObservation obs = BuildObservation();
            DesktopHideAction act = _policy.OnDesktopInput(obs);
            ExecutePolicyAction(act);
        }

        internal static bool ShouldTriggerDesktopDoubleClick(bool firstClickOnDesktop, bool secondClickOnDesktop, long dtMs, long maxDblMs, int dx, int dy)
        {
            return firstClickOnDesktop && secondClickOnDesktop && dtMs >= 40 && dtMs <= maxDblMs && dx <= 8 && dy <= 8;
        }

        private static readonly string[] ExcludedShellBarClasses = new[]
        {
            "topbar",
            "topbar_trayfly",
            "topbar_preview",
            "Shell_TrayWnd",
            "Shell_SecondaryTrayWnd",
            "NotifyIconOverflowWindow",
            "TopLevelOverflowWindow",
            "#32768"
        };

        private static bool IsPointInsideExcludedShellWindow(int screenX, int screenY)
        {
            for (int i = 0; i < ExcludedShellBarClasses.Length; i++)
            {
                IntPtr h = FindWindowW(ExcludedShellBarClasses[i], null);
                if (h == IntPtr.Zero || !IsWindowVisible(h)) continue;
                RECT rc;
                if (GetWindowRect(h, out rc)
                    && screenX >= rc.Left && screenX < rc.Right
                    && screenY >= rc.Top && screenY < rc.Bottom)
                {
                    return true;
                }
            }
            return false;
        }

        private static bool IsPointOnDesktopSurfaceSync(int screenX, int screenY)
        {
            try
            {
                if (IsPointInsideExcludedShellWindow(screenX, screenY)) return false;
                var pt = new POINT { X = screenX, Y = screenY };
                IntPtr hwnd = WindowFromPoint(pt);
                if (hwnd == IntPtr.Zero) return false;

                var cls = new StringBuilder(64);
                GetClassNameW(hwnd, cls, cls.Capacity);
                string className = cls.ToString();
                if (string.Equals(className, "SHELLDLL_DefView", StringComparison.OrdinalIgnoreCase)
                    || string.Equals(className, "WorkerW", StringComparison.OrdinalIgnoreCase)
                    || string.Equals(className, "Progman", StringComparison.OrdinalIgnoreCase))
                {
                    return true;
                }
                IntPtr parent = GetParent(hwnd);
                if (parent == IntPtr.Zero) return false;
                var pcls = new StringBuilder(64);
                GetClassNameW(parent, pcls, pcls.Capacity);
                string parentClass = pcls.ToString();
                if (string.Equals(className, "SysListView32", StringComparison.OrdinalIgnoreCase))
                {
                    return string.Equals(parentClass, "SHELLDLL_DefView", StringComparison.OrdinalIgnoreCase);
                }
                // Live wallpaper render children hosted inside WorkerW / Progman (e.g. WPEDesktopDX11Window,
                // DeskPilotNativeWallpaper, FrameRustWallpaperWindow_*) are part of the desktop surface.
                return string.Equals(parentClass, "WorkerW", StringComparison.OrdinalIgnoreCase)
                    || string.Equals(parentClass, "Progman", StringComparison.OrdinalIgnoreCase);
            }
            catch
            {
                return false;
            }
        }

        private void HandlePotentialDesktopDoubleClick(int screenX, int screenY)
        {
            if (_disposed || !_config.Enabled || !_config.DoubleClickDesktopToToggle) return;
            if (!IsPointOnEmptyDesktop(screenX, screenY)) return;

            DesktopHideObservation obs = BuildObservation();
            DesktopHideAction act = _policy.OnEmptyDesktopDoubleClick(obs);
            ExecutePolicyAction(act);
        }

        private static bool IsPointOnEmptyDesktop(int screenX, int screenY)
        {
            try
            {
                if (!IsPointOnDesktopSurfaceSync(screenX, screenY)) return false;

                IntPtr lv = Win32Desktop.FindDesktopListView();
                IntPtr dv = lv != IntPtr.Zero ? IntPtr.Zero : Win32Desktop.FindDesktopShellDefView();
                if (lv == IntPtr.Zero && dv == IntPtr.Zero) return false;

                var pt = new POINT { X = screenX, Y = screenY };
                IntPtr hwnd = WindowFromPoint(pt);
                if (hwnd == IntPtr.Zero) return false;
                var cls = new StringBuilder(64);
                GetClassNameW(hwnd, cls, cls.Capacity);
                if (string.Equals(cls.ToString(), "SysListView32", StringComparison.OrdinalIgnoreCase) && lv != IntPtr.Zero && hwnd != lv)
                    return false;

                // Fast <0.1ms LVM_HITTEST check against Explorer SysListView32 (ZERO 45-icon cross-process string loop!)
                if (lv != IntPtr.Zero && Win32Desktop.AreDesktopIconsVisible())
                {
                    var clientPt = new POINT { X = screenX, Y = screenY };
                    ScreenToClient(lv, ref clientPt);
                    if (HitTestsDesktopIconFast(lv, clientPt.X, clientPt.Y))
                        return false;
                }
                return true;
            }
            catch
            {
                return false;
            }
        }

        private static bool HitTestsDesktopIconFast(IntPtr lv, int clientX, int clientY)
        {
            if (NativeCoreInterop.TryHitTestDesktopIcon(lv, clientX, clientY, out bool nativeHit))
                return nativeHit;

            uint pid;
            GetWindowThreadProcessId(lv, out pid);
            if (pid == 0) return false;
            IntPtr hProc = OpenProcess(PROCESS_VM_OPERATION | PROCESS_VM_WRITE, false, pid);
            if (hProc == IntPtr.Zero) return false;
            IntPtr remoteMem = IntPtr.Zero;
            try
            {
                // LVHITTESTINFO: POINT pt (8 bytes) + uint flags (4) + int iItem (4) + int iSubItem (4) + int iGroup (4) = 24 bytes
                remoteMem = VirtualAllocEx(hProc, IntPtr.Zero, 32, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
                if (remoteMem == IntPtr.Zero) return false;
                byte[] buf = new byte[24];
                Buffer.BlockCopy(BitConverter.GetBytes(clientX), 0, buf, 0, 4);
                Buffer.BlockCopy(BitConverter.GetBytes(clientY), 0, buf, 4, 4);
                IntPtr written;
                if (!WriteProcessMemory(hProc, remoteMem, buf, (uint)buf.Length, out written)) return false;
                IntPtr hitRes;
                if (SendMessageTimeout(lv, LVM_HITTEST, IntPtr.Zero, remoteMem, SMTO_ABORTIFHUNG, 120, out hitRes) == IntPtr.Zero)
                    return false;
                return hitRes.ToInt32() >= 0;
            }
            catch { return false; }
            finally
            {
                if (remoteMem != IntPtr.Zero) try { VirtualFreeEx(hProc, remoteMem, 0, MEM_RELEASE); } catch (Exception diagEx) { DiagLog.Swallow("DesktopQuickHideService.HitTestsDesktopIconFast", diagEx); }
                try { CloseHandle(hProc); } catch (Exception diagEx) { DiagLog.Swallow("DesktopQuickHideService.HitTestsDesktopIconFast", diagEx); }
            }
        }

        private void OnIdleTimerTick(object sender, EventArgs e)
        {
            if (_disposed || !_config.Enabled || !_config.AutoHideIdleEnabled) return;
            DesktopHideObservation obs = BuildObservation();
            DesktopHideAction act = _policy.OnIdleTick(obs);
            ExecutePolicyAction(act);
        }

        private DesktopHideObservation BuildObservation()
        {
            long nowMs = Environment.TickCount & 0x7FFFFFFF;
            long lastInputMs = nowMs;
            try
            {
                var lii = new LASTINPUTINFO { cbSize = (uint)Marshal.SizeOf(typeof(LASTINPUTINFO)) };
                if (GetLastInputInfo(ref lii))
                    lastInputMs = lii.dwTime & 0x7FFFFFFF;
            }
            catch (Exception diagEx) { DiagLog.Swallow("DesktopQuickHideService.BuildObservation", diagEx); }

            IntPtr lv = Win32Desktop.FindDesktopListView();
            bool hasDesktop = lv != IntPtr.Zero || Win32Desktop.FindDesktopShellDefView() != IntPtr.Zero;
            return new DesktopHideObservation
            {
                DesktopAvailable = hasDesktop,
                IconsCurrentlyVisible = lv != IntPtr.Zero && Win32Desktop.AreDesktopIconsVisible(),
                FullscreenOrCovered = _desktopCovered,
                NowMs = nowMs,
                LastInputMs = lastInputMs
            };
        }

        private bool ExecutePolicyAction(DesktopHideAction action)
        {
            if (action == DesktopHideAction.None) return false;
            bool targetVisible = (action == DesktopHideAction.ShowManually
                || action == DesktopHideAction.RestoreAutomatically
                || action == DesktopHideAction.RestoreOnStop);

            // Synchronous path only for RestoreOnStop (app shutdown); interactive double-click runs Explorer IPC off-UI-thread for 0ms stutter!
            if (action == DesktopHideAction.RestoreOnStop)
            {
                try
                {
                    bool actual = Win32Desktop.SetDesktopIconsVisible(targetVisible);
                    if (actual == targetVisible)
                    {
                        _policy.Confirm(action, Environment.TickCount & 0x7FFFFFFF);
                        if (_onVisibilityChanged != null) _onVisibilityChanged();
                        return true;
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("DesktopQuickHideService.ExecutePolicyAction", diagEx); }
                return false;
            }

            if (System.Threading.Interlocked.CompareExchange(ref _toggleInFlight, 1, 0) != 0)
                return false;

            // Optimistically update policy + toggle warm ZoneFrame HWNDs immediately (<1ms UI response!)
            _policy.Confirm(action, Environment.TickCount & 0x7FFFFFFF);
            if (_usingNativeRawInput)
            {
                try { NativeCoreInterop.SetMouseHookNotifyMove(_policy.IsAutoHidden); } catch (Exception diagEx) { DiagLog.Swallow("DesktopQuickHideService.SetMouseHookNotifyMove", diagEx); }
            }
            if (_onVisibilityChanged != null)
            {
                try { _onVisibilityChanged(); } catch (Exception diagEx) { DiagLog.Swallow("DesktopQuickHideService.ExecutePolicyAction", diagEx); }
            }

            System.Threading.Tasks.Task.Run(delegate
            {
                bool actual = targetVisible;
                try
                {
                    actual = Win32Desktop.SetDesktopIconsVisible(targetVisible);
                    for (int retry = 0; actual != targetVisible && retry < 4 && !_disposed; retry++)
                    {
                        System.Threading.Thread.Sleep(20);
                        actual = Win32Desktop.AreDesktopIconsVisible();
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("DesktopQuickHideService.ExecutePolicyAction", diagEx); }
                finally
                {
                    System.Threading.Interlocked.Exchange(ref _toggleInFlight, 0);
                }

                if (!_disposed && actual != targetVisible)
                {
                    _dispatcher.BeginInvoke(DispatcherPriority.Background, new Action(delegate
                    {
                        if (_disposed) return;
                        DesktopHideAction reconcile = actual ? DesktopHideAction.ShowManually : DesktopHideAction.HideManually;
                        _policy.Confirm(reconcile, Environment.TickCount & 0x7FFFFFFF);
                        if (_onVisibilityChanged != null) _onVisibilityChanged();
                    }));
                }
            });
            return true;
        }

        public void Dispose()
        {
            if (_disposed) return;
            _disposed = true;
            StopHooksAndRestore();
        }
    }
}
