using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Windows.Interop;

namespace DeskPilot
{
    public struct PixelRect
    {
        public int Left;
        public int Top;
        public int Right;
        public int Bottom;
        public int X { get { return Left; } }
        public int Y { get { return Top; } }
        public int Width { get { return Right - Left; } }
        public int Height { get { return Bottom - Top; } }

        public PixelRect(int left, int top, int width, int height)
        {
            Left = left;
            Top = top;
            Right = left + width;
            Bottom = top + height;
        }
    }

    public static class NativeDisplayHelper
    {
        [StructLayout(LayoutKind.Sequential)]
        private struct POINT
        {
            public int X, Y;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct RECT
        {
            public int Left, Top, Right, Bottom;
        }

        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
        private struct MONITORINFO
        {
            public uint cbSize;
            public RECT rcMonitor;
            public RECT rcWork;
            public uint dwFlags;
        }

        [DllImport("user32.dll")]
        private static extern int GetSystemMetrics(int nIndex);

        [DllImport("user32.dll")]
        private static extern IntPtr MonitorFromPoint(POINT pt, uint dwFlags);

        [DllImport("user32.dll")]
        private static extern IntPtr MonitorFromRect(ref RECT lprc, uint dwFlags);

        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        private static extern bool GetMonitorInfoW(IntPtr hMonitor, ref MONITORINFO lpmi);

        [DllImport("powrprof.dll", SetLastError = true)]
        private static extern bool SetSuspendState(bool hibernate, bool forceCritical, bool disableWakeEvent);

        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
        private struct CHOOSECOLORW
        {
            public uint lStructSize;
            public IntPtr hwndOwner;
            public IntPtr hInstance;
            public uint rgbResult;
            public IntPtr lpCustColors;
            public uint Flags;
            public IntPtr lCustData;
            public IntPtr lpfnHook;
            public string lpTemplateName;
        }

        [DllImport("comdlg32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        private static extern bool ChooseColorW(ref CHOOSECOLORW lpcc);

        private static readonly uint[] _customColors = new uint[16];

        private const int SM_CXSCREEN = 0;
        private const int SM_CYSCREEN = 1;
        private const int SM_REMOTESESSION = 0x1000;
        private const uint MONITOR_DEFAULTTOPRIMARY = 1;
        private const uint MONITOR_DEFAULTTONEAREST = 2;

        public static PixelRect GetPrimaryScreenBounds()
        {
            int w = Math.Max(320, GetSystemMetrics(SM_CXSCREEN));
            int h = Math.Max(200, GetSystemMetrics(SM_CYSCREEN));
            return new PixelRect(0, 0, w, h);
        }

        public static void GetPrimaryMonitorInfo(out PixelRect bounds, out PixelRect workArea)
        {
            bounds = GetPrimaryScreenBounds();
            workArea = bounds;
            try
            {
                IntPtr mon = MonitorFromPoint(new POINT { X = 0, Y = 0 }, MONITOR_DEFAULTTOPRIMARY);
                if (mon != IntPtr.Zero)
                {
                    var mi = new MONITORINFO { cbSize = (uint)Marshal.SizeOf(typeof(MONITORINFO)) };
                    if (GetMonitorInfoW(mon, ref mi))
                    {
                        int bw = Math.Max(320, mi.rcMonitor.Right - mi.rcMonitor.Left);
                        int bh = Math.Max(200, mi.rcMonitor.Bottom - mi.rcMonitor.Top);
                        bounds = new PixelRect(mi.rcMonitor.Left, mi.rcMonitor.Top, bw, bh);
                        int ww = Math.Max(320, mi.rcWork.Right - mi.rcWork.Left);
                        int wh = Math.Max(200, mi.rcWork.Bottom - mi.rcWork.Top);
                        workArea = new PixelRect(mi.rcWork.Left, mi.rcWork.Top, ww, wh);
                    }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("NativeDisplayHelper.GetPrimaryMonitorInfo", diagEx); }
        }

        public static bool IsTerminalServerSession()
        {
            try { return GetSystemMetrics(SM_REMOTESESSION) != 0; }
            catch { return false; }
        }

        public static PixelRect GetMonitorBoundsForRect(int left, int top, int right, int bottom)
        {
            try
            {
                var r = new RECT { Left = left, Top = top, Right = Math.Max(left + 1, right), Bottom = Math.Max(top + 1, bottom) };
                IntPtr mon = MonitorFromRect(ref r, MONITOR_DEFAULTTONEAREST);
                if (mon != IntPtr.Zero)
                {
                    var mi = new MONITORINFO { cbSize = (uint)Marshal.SizeOf(typeof(MONITORINFO)) };
                    if (GetMonitorInfoW(mon, ref mi))
                    {
                        return new PixelRect(
                            mi.rcMonitor.Left,
                            mi.rcMonitor.Top,
                            Math.Max(1, mi.rcMonitor.Right - mi.rcMonitor.Left),
                            Math.Max(1, mi.rcMonitor.Bottom - mi.rcMonitor.Top));
                    }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("NativeDisplayHelper.GetMonitorBoundsForRect", diagEx); }
            return GetPrimaryScreenBounds();
        }

        public static PixelRect GetMonitorWorkAreaForRect(int left, int top, int right, int bottom)
        {
            try
            {
                var r = new RECT { Left = left, Top = top, Right = Math.Max(left + 1, right), Bottom = Math.Max(top + 1, bottom) };
                IntPtr mon = MonitorFromRect(ref r, MONITOR_DEFAULTTONEAREST);
                if (mon != IntPtr.Zero)
                {
                    var mi = new MONITORINFO { cbSize = (uint)Marshal.SizeOf(typeof(MONITORINFO)) };
                    if (GetMonitorInfoW(mon, ref mi))
                    {
                        return new PixelRect(
                            mi.rcWork.Left,
                            mi.rcWork.Top,
                            Math.Max(1, mi.rcWork.Right - mi.rcWork.Left),
                            Math.Max(1, mi.rcWork.Bottom - mi.rcWork.Top));
                    }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("NativeDisplayHelper.GetMonitorWorkAreaForRect", diagEx); }
            PixelRect b, wa;
            GetPrimaryMonitorInfo(out b, out wa);
            return wa;
        }

        public static bool ShowColorPickerDialog(IntPtr ownerHwnd, ref byte r, ref byte g, ref byte b)
        {
            GCHandle pin = GCHandle.Alloc(_customColors, GCHandleType.Pinned);
            try
            {
                var cc = new CHOOSECOLORW
                {
                    lStructSize = (uint)Marshal.SizeOf(typeof(CHOOSECOLORW)),
                    hwndOwner = ownerHwnd,
                    rgbResult = (uint)(r | (g << 8) | (b << 16)),
                    lpCustColors = pin.AddrOfPinnedObject(),
                    Flags = 0x00000001u | 0x00000002u // CC_RGBINIT | CC_FULLOPEN
                };
                if (!ChooseColorW(ref cc)) return false;
                r = (byte)(cc.rgbResult & 0xFFu);
                g = (byte)((cc.rgbResult >> 8) & 0xFFu);
                b = (byte)((cc.rgbResult >> 16) & 0xFFu);
                return true;
            }
            finally
            {
                pin.Free();
            }
        }

        public static bool SuspendComputer()
        {
            try { return SetSuspendState(false, false, false); }
            catch (Exception diagEx) { DiagLog.Swallow("NativeDisplayHelper.SuspendComputer", diagEx); return false; }
        }
    }

    public sealed class NativeTrayMenuItem
    {
        public bool IsSeparator;
        public string Text;
        public Action OnClick;

        public static NativeTrayMenuItem Separator()
        {
            return new NativeTrayMenuItem { IsSeparator = true };
        }

        public static NativeTrayMenuItem Item(string text, Action onClick)
        {
            return new NativeTrayMenuItem { Text = text ?? "", OnClick = onClick };
        }
    }

    /// <summary>
    /// Pure Win32 Shell_NotifyIconW + TrackPopupMenuEx system tray icon with ZERO System.Windows.Forms / GDI+ dependency.
    /// Automatically restores itself on Explorer restart (TaskbarCreated).
    /// </summary>
    public sealed class NativeTrayIcon : IDisposable
    {
        private const int WM_APP = 0x8000;
        private const int WM_TRAY = WM_APP + 0x42;
        private const int WM_NULL = 0x0000;
        private const int WM_LBUTTONDBLCLK = 0x0203;
        private const int WM_RBUTTONUP = 0x0205;
        private const int WM_CONTEXTMENU = 0x007B;

        private const uint NIM_ADD = 0x00000000;
        private const uint NIM_MODIFY = 0x00000001;
        private const uint NIM_DELETE = 0x00000002;

        private const uint NIF_MESSAGE = 0x00000001;
        private const uint NIF_ICON = 0x00000002;
        private const uint NIF_TIP = 0x00000004;
        private const uint NIF_INFO = 0x00000010;
        private const uint NIIF_INFO = 0x00000001;

        private const uint MF_STRING = 0x00000000;
        private const uint MF_SEPARATOR = 0x00000800;
        private const uint TPM_RIGHTBUTTON = 0x0002;
        private const uint TPM_RETURNCMD = 0x0100;

        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
        private struct NOTIFYICONDATA
        {
            public uint cbSize;
            public IntPtr hWnd;
            public uint uID;
            public uint uFlags;
            public uint uCallbackMessage;
            public IntPtr hIcon;
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 128)]
            public string szTip;
            public uint dwState;
            public uint dwStateMask;
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 256)]
            public string szInfo;
            public uint uTimeoutOrVersion;
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 64)]
            public string szInfoTitle;
            public uint dwInfoFlags;
            public Guid guidItem;
            public IntPtr hBalloonIcon;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct POINT
        {
            public int X;
            public int Y;
        }

        [DllImport("shell32.dll", CharSet = CharSet.Unicode)]
        private static extern bool Shell_NotifyIconW(uint dwMessage, ref NOTIFYICONDATA lpData);

        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        private static extern uint RegisterWindowMessageW(string lpString);

        [DllImport("user32.dll")]
        private static extern IntPtr CreatePopupMenu();

        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        private static extern bool AppendMenuW(IntPtr hMenu, uint uFlags, UIntPtr uIDNewItem, string lpNewItem);

        [DllImport("user32.dll")]
        private static extern uint TrackPopupMenuEx(IntPtr hMenu, uint uFlags, int x, int y, IntPtr hwnd, IntPtr lptpm);

        [DllImport("user32.dll")]
        private static extern bool DestroyMenu(IntPtr hMenu);

        [DllImport("user32.dll")]
        private static extern bool SetForegroundWindow(IntPtr hWnd);

        [DllImport("user32.dll")]
        private static extern bool PostMessageW(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);

        [DllImport("user32.dll")]
        private static extern bool GetCursorPos(out POINT lpPoint);

        [DllImport("user32.dll")]
        private static extern bool DestroyIcon(IntPtr hIcon);

        private readonly HwndSource _hwndSource;
        private readonly uint _taskbarCreatedMsg;
        private readonly uint _iconId = 1;
        private IntPtr _hIcon;
        private bool _ownsIcon;
        private bool _visible;
        private bool _disposed;
        private string _text = "DeskPilot";
        private List<NativeTrayMenuItem> _menuItems = new List<NativeTrayMenuItem>();

        public event EventHandler DoubleClick;

        public string Text
        {
            get { return _text; }
            set
            {
                _text = Truncate(value ?? "", 127);
                if (_visible && !_disposed) UpdateTrayIcon(NIM_MODIFY);
            }
        }

        public bool Visible
        {
            get { return _visible; }
            set
            {
                if (_disposed) return;
                if (value == _visible) return;
                _visible = value;
                UpdateTrayIcon(value ? NIM_ADD : NIM_DELETE);
            }
        }

        public NativeTrayIcon(IntPtr hIcon, bool ownsIcon, string tooltip)
        {
            _hIcon = hIcon;
            _ownsIcon = ownsIcon;
            _text = Truncate(tooltip ?? "DeskPilot", 127);
            _taskbarCreatedMsg = RegisterWindowMessageW("TaskbarCreated");

            var p = new HwndSourceParameters("DeskPilot.NativeTrayHost")
            {
                Width = 0,
                Height = 0,
                PositionX = -32000,
                PositionY = -32000,
                WindowStyle = unchecked((int)0x80000000)
            };
            _hwndSource = new HwndSource(p);
            _hwndSource.AddHook(WndProc);
        }

        public void SetMenuItems(List<NativeTrayMenuItem> items)
        {
            _menuItems = items ?? new List<NativeTrayMenuItem>();
        }

        public void ShowBalloonTip(int timeoutMs, string title, string text)
        {
            if (_disposed || !_visible || _hwndSource == null) return;
            try
            {
                var nid = CreateBaseData();
                nid.uFlags |= NIF_INFO;
                nid.szInfoTitle = Truncate(title ?? "DeskPilot", 63);
                nid.szInfo = Truncate(text ?? "", 255);
                nid.uTimeoutOrVersion = (uint)Math.Max(1000, Math.Min(30000, timeoutMs));
                nid.dwInfoFlags = NIIF_INFO;
                Shell_NotifyIconW(NIM_MODIFY, ref nid);
            }
            catch (Exception diagEx) { DiagLog.Swallow("NativeTrayIcon.ShowBalloonTip", diagEx); }
        }

        private NOTIFYICONDATA CreateBaseData()
        {
            return new NOTIFYICONDATA
            {
                cbSize = (uint)Marshal.SizeOf(typeof(NOTIFYICONDATA)),
                hWnd = _hwndSource != null ? _hwndSource.Handle : IntPtr.Zero,
                uID = _iconId,
                uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP,
                uCallbackMessage = WM_TRAY,
                hIcon = _hIcon,
                szTip = _text
            };
        }

        private void UpdateTrayIcon(uint action)
        {
            if (_hwndSource == null || _hwndSource.Handle == IntPtr.Zero) return;
            try
            {
                var nid = CreateBaseData();
                Shell_NotifyIconW(action, ref nid);
            }
            catch (Exception diagEx) { DiagLog.Swallow("NativeTrayIcon.UpdateTrayIcon", diagEx); }
        }

        private IntPtr WndProc(IntPtr hwnd, int msg, IntPtr wParam, IntPtr lParam, ref bool handled)
        {
            if (_disposed) return IntPtr.Zero;
            if (_taskbarCreatedMsg != 0 && (uint)msg == _taskbarCreatedMsg)
            {
                if (_visible) UpdateTrayIcon(NIM_ADD);
                return IntPtr.Zero;
            }
            if (msg == WM_TRAY)
            {
                int ev = (int)(lParam.ToInt64() & 0xFFFF);
                if (ev == WM_LBUTTONDBLCLK)
                {
                    handled = true;
                    var dc = DoubleClick;
                    if (dc != null)
                    {
                        try { dc(this, EventArgs.Empty); }
                        catch (Exception diagEx) { DiagLog.Swallow("NativeTrayIcon.DoubleClick", diagEx); }
                    }
                }
                else if (ev == WM_RBUTTONUP || ev == WM_CONTEXTMENU)
                {
                    handled = true;
                    ShowContextMenu(hwnd);
                }
            }
            return IntPtr.Zero;
        }

        private void ShowContextMenu(IntPtr hwnd)
        {
            var items = _menuItems;
            if (items == null || items.Count == 0) return;

            IntPtr hMenu = CreatePopupMenu();
            if (hMenu == IntPtr.Zero) return;
            try
            {
                var actions = new Dictionary<uint, Action>();
                uint nextCmd = 1001;
                for (int i = 0; i < items.Count; i++)
                {
                    var it = items[i];
                    if (it == null) continue;
                    if (it.IsSeparator)
                    {
                        AppendMenuW(hMenu, MF_SEPARATOR, UIntPtr.Zero, null);
                    }
                    else
                    {
                        uint cmdId = nextCmd++;
                        AppendMenuW(hMenu, MF_STRING, (UIntPtr)cmdId, it.Text ?? "");
                        if (it.OnClick != null) actions[cmdId] = it.OnClick;
                    }
                }

                POINT pt;
                GetCursorPos(out pt);
                SetForegroundWindow(hwnd);
                uint chosen = TrackPopupMenuEx(hMenu, TPM_RIGHTBUTTON | TPM_RETURNCMD, pt.X, pt.Y, hwnd, IntPtr.Zero);
                PostMessageW(hwnd, WM_NULL, IntPtr.Zero, IntPtr.Zero);

                Action act;
                if (chosen != 0 && actions.TryGetValue(chosen, out act) && act != null)
                {
                    try { act(); }
                    catch (Exception diagEx) { DiagLog.Swallow("NativeTrayIcon.MenuInvoke", diagEx); }
                }
            }
            finally
            {
                DestroyMenu(hMenu);
            }
        }

        private static string Truncate(string s, int maxLen)
        {
            if (string.IsNullOrEmpty(s)) return "";
            return s.Length <= maxLen ? s : s.Substring(0, maxLen);
        }

        public void Dispose()
        {
            if (_disposed) return;
            _disposed = true;
            if (_visible)
            {
                _visible = false;
                UpdateTrayIcon(NIM_DELETE);
            }
            if (_hwndSource != null)
            {
                try { _hwndSource.RemoveHook(WndProc); } catch (Exception diagEx) { DiagLog.Swallow("NativeTrayIcon.RemoveHook", diagEx); }
                try { _hwndSource.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("NativeTrayIcon.DisposeHwnd", diagEx); }
            }
            if (_ownsIcon && _hIcon != IntPtr.Zero)
            {
                try { DestroyIcon(_hIcon); } catch (Exception diagEx) { DiagLog.Swallow("NativeTrayIcon.DestroyIcon", diagEx); }
                _hIcon = IntPtr.Zero;
            }
        }
    }
}
