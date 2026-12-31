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
    public struct DesktopMetrics
    {
        public int ScreenW;
        public int ScreenH;
        public int WorkLeft;
        public int WorkTop;
        public int WorkW;
        public int WorkH;
        public double DpiScaleX;
        public double DpiScaleY;
        public int CellW;
        public int CellH;
        public int GridOriginX;       // Exact native Windows Explorer grid origin X (posX % CellW) -> F5 Refresh NEVER shifts!
        public int GridOriginY;       // Exact native Windows Explorer grid origin Y (posY % CellH) -> F5 Refresh NEVER shifts!
        public int IconBoundsOffsetX; // Real delta: rcBounds.Left - itemPos.X
        public int IconBoundsOffsetY; // Real delta: rcBounds.Top - itemPos.Y
        public int IconBoundsW;       // Real rendered icon+label width from LVM_GETITEMRECT
        public int IconBoundsH;       // Real rendered icon+label height from LVM_GETITEMRECT
        public int ListViewScreenOriginX; // ClientToScreen(lv, (0,0)).X for multi-monitor setups with monitors left/above primary
        public int ListViewScreenOriginY; // ClientToScreen(lv, (0,0)).Y for multi-monitor setups with monitors left/above primary
        public int TotalCols;
        public int TotalRows;
        public bool IsValidDesktopSpacing;
    }

    /// <summary>
    /// Native Windows Desktop SysListView32 controller + Shell utilities.
    /// Reads REAL icon bounds (LVM_GETITEMRECT), REAL grid spacing, and REAL screen/DPI metrics so
    /// layouts adapt accurately across ANY resolution, DPI scale, or icon size!
    /// </summary>
    public static partial class Win32Desktop
    {
        private const int GWL_STYLE = -16;
        private const int GWL_EXSTYLE = -20;
        private const int GWLP_HWNDPARENT = -8;
        private const int WS_EX_TOPMOST = 0x00000008;
        private const int WS_EX_TRANSPARENT = 0x00000020;
        private const int WS_EX_TOOLWINDOW = 0x00000080;
        private const int WS_EX_APPWINDOW = 0x00040000;
        private const int WS_EX_NOACTIVATE = 0x08000000;
        private const int WM_WINDOWPOSCHANGING = 0x0046;
        private const int WM_MOUSEACTIVATE = 0x0021;
        private const int WM_SYSCOMMAND = 0x0112;
        private const int SC_MINIMIZE = 0xF020;
        private const int MA_NOACTIVATE = 3;
        private static readonly IntPtr HWND_TOP = IntPtr.Zero;
        private static readonly IntPtr HWND_BOTTOM = new IntPtr(1);
        private static readonly IntPtr HWND_TOPMOST = new IntPtr(-1);
        private static readonly IntPtr HWND_NOTOPMOST = new IntPtr(-2);
        private const uint GW_HWNDNEXT = 2;
        private const uint GW_HWNDPREV = 3;
        private const int DWMWA_EXCLUDED_FROM_PEEK = 12;
        private const int DWMWA_CLOAKED = 14;
        private const int SW_SHOWNOACTIVATE = 4;
        private const uint SWP_NOSIZE = 0x0001;
        private const uint SWP_NOMOVE = 0x0002;
        private const uint SWP_NOZORDER = 0x0004;
        private const uint SWP_NOACTIVATE = 0x0010;
        private const int LVS_AUTOARRANGE = 0x0100;

        private const int LVM_FIRST = 0x1000;
        private const int LVM_GETITEMCOUNT = LVM_FIRST + 4;
        private const int LVM_GETITEMRECT = LVM_FIRST + 14;
        private const int LVM_SETITEMPOSITION = LVM_FIRST + 15;
        private const int LVM_GETITEMPOSITION = LVM_FIRST + 16;
        private const int LVM_GETITEMSTATE = LVM_FIRST + 44;
        private const int LVM_GETITEMSPACING = LVM_FIRST + 51;
        private const int LVM_SETEXTENDEDLISTVIEWSTYLE = LVM_FIRST + 54;
        private const int LVM_GETEXTENDEDLISTVIEWSTYLE = LVM_FIRST + 55;
        private const int LVM_GETITEMTEXTW = LVM_FIRST + 115;
        private const int LVIS_SELECTED = 0x0002;
        private const int LVS_EX_SNAPTOGRID = 0x00080000;
        private const int LVIR_BOUNDS = 0;

        private const uint PROCESS_VM_OPERATION = 0x0008;
        private const uint PROCESS_VM_READ = 0x0010;
        private const uint PROCESS_VM_WRITE = 0x0020;
        private const uint MEM_COMMIT = 0x1000;
        private const uint MEM_RESERVE = 0x2000;
        private const uint MEM_RELEASE = 0x8000;
        private const uint PAGE_READWRITE = 0x04;

        private const int WM_COMMAND = 0x0111;
        private const int IDM_AUTO_ARRANGE = 0x7071;
        private const int IDM_TOGGLE_DESKTOP_ICONS = 0x7402;

        [StructLayout(LayoutKind.Sequential)]
        private struct WINDOWPOS
        {
            public IntPtr hwnd;
            public IntPtr hwndInsertAfter;
            public int x;
            public int y;
            public int cx;
            public int cy;
            public uint flags;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct POINT
        {
            public int X;
            public int Y;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct RECT
        {
            public int Left;
            public int Top;
            public int Right;
            public int Bottom;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct LVITEM64
        {
            public uint mask;
            public int iItem;
            public int iSubItem;
            public uint state;
            public uint stateMask;
            public IntPtr pszText;
            public int cchTextMax;
            public int iImage;
            public IntPtr lParam;
            public int iGroupId;
            public uint cColumns;
            public IntPtr puColumns;
            public IntPtr piColFmt;
            public int iGroup;
        }

        [DllImport("user32.dll")]
        private static extern bool SetProcessDPIAware();

        [DllImport("user32.dll")]
        private static extern bool SetProcessDpiAwarenessContext(IntPtr dpiContext);

        [DllImport("shcore.dll")]
        private static extern int SetProcessDpiAwareness(int awareness);

        /// <summary>
        /// MUST be called at the very start of Main() before any Screen/WPF API!
        /// Without Per-Monitor DPI Awareness, Windows DWM bitmap-stretches ZoneFrameWindow by 1.25x-1.5x
        /// on scaled displays while SysListView32 stays in true physical pixels, causing massive misalignment!
        /// </summary>
        public static void EnablePerMonitorDpiAwareness()
        {
            try
            {
                // DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2 = -4
                if (SetProcessDpiAwarenessContext(new IntPtr(-4))) return;
            }
            catch (Exception diagEx) { DiagLog.Swallow("Win32Desktop.EnablePerMonitorDpiAwareness", diagEx); }
            try
            {
                // PROCESS_PER_MONITOR_DPI_AWARE = 2
                if (SetProcessDpiAwareness(2) == 0) return;
            }
            catch (Exception diagEx) { DiagLog.Swallow("Win32Desktop.EnablePerMonitorDpiAwareness", diagEx); }
            try
            {
                SetProcessDPIAware();
            }
            catch (Exception diagEx) { DiagLog.Swallow("Win32Desktop.EnablePerMonitorDpiAwareness", diagEx); }
        }

        [DllImport("shell32.dll")]
        private static extern int SHQueryUserNotificationState(out int pquns);

        /// <summary>
        /// Detects ONLY true exclusive Direct3D full-screen games (QUNS_RUNNING_D3D_FULL_SCREEN = 3).
        /// NEVER blocks on QUNS_BUSY (2), because Windows returns QUNS_BUSY even on normal desktops with Wallpaper Engine / ToDesk!
        /// </summary>
        public static bool IsFullScreenBusy()
        {
            try
            {
                int state;
                if (SHQueryUserNotificationState(out state) == 0)
                {
                    return state == 3;
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("Win32Desktop.IsFullScreenBusy", diagEx); }
            return false;
        }

        [DllImport("shell32.dll", CharSet = CharSet.Unicode)]
        private static extern void SHChangeNotify(int wEventId, uint uFlags, string dwItem1, IntPtr dwItem2);

        private const int SHCNE_UPDATEDIR = 0x00001000;
        private const int SHCNE_ASSOCCHANGED = 0x08000000;
        private const uint SHCNF_PATHW = 0x0005;
        private const uint SHCNF_FLUSH = 0x1000;

        public static void NotifyDesktopDirectoryChanged(string desktopDir)
        {
            try
            {
                SHChangeNotify(SHCNE_UPDATEDIR, SHCNF_PATHW | SHCNF_FLUSH, desktopDir, IntPtr.Zero);
            }
            catch (Exception diagEx) { DiagLog.Swallow("Win32Desktop.NotifyDesktopDirectoryChanged", diagEx); }
        }

        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        private static extern IntPtr FindWindow(string lpClassName, string lpWindowName);

        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        private static extern IntPtr FindWindowEx(IntPtr hwndParent, IntPtr hwndChildAfter, string lpszClass, string lpszWindow);

        [DllImport("user32.dll")]
        private static extern int GetWindowLong(IntPtr hWnd, int nIndex);

        [DllImport("user32.dll", EntryPoint = "GetWindowLongPtrW")]
        private static extern IntPtr GetWindowLongPtr64(IntPtr hWnd, int nIndex);

        [DllImport("user32.dll", EntryPoint = "SetWindowLongPtrW")]
        private static extern IntPtr SetWindowLongPtr64(IntPtr hWnd, int nIndex, IntPtr dwNewLong);

        [DllImport("user32.dll")]
        private static extern bool SetWindowPos(IntPtr hWnd, IntPtr hWndInsertAfter, int X, int Y, int cx, int cy, uint uFlags);

        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        private static extern IntPtr SendMessageTimeoutW(IntPtr hWnd, int Msg, IntPtr wParam, IntPtr lParam, uint fuFlags, uint uTimeout, out IntPtr lpdwResult);

        [DllImport("user32.dll")]
        private static extern bool IsHungAppWindow(IntPtr hwnd);

        [DllImport("user32.dll")]
        private static extern IntPtr GetAncestor(IntPtr hwnd, uint gaFlags);

        [DllImport("user32.dll")]
        private static extern IntPtr WindowFromPoint(POINT point);

        private const uint GA_ROOT = 2;

        /// <summary>
        /// Returns true if the screen point (screenX, screenY) hits selfHwnd or the native Desktop host (Progman/WorkerW),
        /// and false if another application window or popup is covering that coordinate.
        /// </summary>
        public static bool IsPointOnWindowOrDesktop(int screenX, int screenY, IntPtr selfHwnd)
        {
            try
            {
                IntPtr hit = WindowFromPoint(new POINT { X = screenX, Y = screenY });
                if (hit == IntPtr.Zero) return false;
                IntPtr root = GetAncestor(hit, GA_ROOT);
                if (root == IntPtr.Zero) root = hit;
                if (selfHwnd != IntPtr.Zero && root == selfHwnd) return true;
                var sb = new StringBuilder(64);
                int len = GetClassName(root, sb, sb.Capacity);
                if (len <= 0) return false;
                string cls = sb.ToString();
                return cls == "Progman" || cls == "WorkerW";
            }
            catch { return true; }
        }

        /// <summary>
        /// Checks hung state strictly on the top-level root host window (Progman/WorkerW), never on a child SysListView32 control!
        /// </summary>
        private static bool IsDesktopWindowHung(IntPtr hwnd)
        {
            if (hwnd == IntPtr.Zero) return false;
            try
            {
                IntPtr root = GetAncestor(hwnd, GA_ROOT);
                return root != IntPtr.Zero && IsHungAppWindow(root);
            }
            catch { return false; }
        }

        private const uint SMTO_NORMAL = 0x0000;
        private const uint SMTO_ABORTIFHUNG = 0x0002;

        /// <summary>
        /// Timeout-protected cross-process SendMessage wrapper.
        /// NEVER blocks indefinitely on explorer.exe even if Explorer is busy or restarting!
        /// </summary>
        private static IntPtr SendMessageSafe(IntPtr hWnd, int msg, IntPtr wParam, IntPtr lParam, uint timeoutMs = 1200)
        {
            if (hWnd == IntPtr.Zero) return IntPtr.Zero;
            IntPtr result;
            IntPtr ok = SendMessageTimeoutW(hWnd, msg, wParam, lParam, SMTO_ABORTIFHUNG | SMTO_NORMAL, timeoutMs, out result);
            return ok != IntPtr.Zero ? result : IntPtr.Zero;
        }

        [DllImport("user32.dll")]
        private static extern IntPtr SendMessage(IntPtr hWnd, int Msg, IntPtr wParam, IntPtr lParam);

        [DllImport("user32.dll")]
        private static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);

        [DllImport("user32.dll")]
        private static extern bool InvalidateRect(IntPtr hWnd, IntPtr lpRect, bool bErase);

        [DllImport("user32.dll")]
        private static extern bool IsWindowVisible(IntPtr hWnd);

        [DllImport("user32.dll")]
        private static extern bool IsIconic(IntPtr hWnd);

        [DllImport("user32.dll")]
        private static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);

        [DllImport("user32.dll")]
        private static extern bool GetWindowRect(IntPtr hWnd, out RECT lpRect);

        [DllImport("user32.dll")]
        private static extern bool ClientToScreen(IntPtr hWnd, ref POINT lpPoint);

        [DllImport("user32.dll")]
        private static extern IntPtr GetParent(IntPtr hWnd);

        [DllImport("user32.dll")]
        private static extern IntPtr GetWindow(IntPtr hWnd, uint uCmd);

        private delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);

        [DllImport("user32.dll")]
        private static extern bool EnumWindows(EnumWindowsProc lpEnumFunc, IntPtr lParam);

        [DllImport("dwmapi.dll")]
        private static extern int DwmGetWindowAttribute(IntPtr hwnd, int dwAttribute, out int pvAttribute, int cbAttribute);

        [DllImport("dwmapi.dll")]
        private static extern int DwmSetWindowAttribute(IntPtr hwnd, int dwAttribute, ref int pvAttribute, int cbAttribute);

        [StructLayout(LayoutKind.Sequential)]
        private struct AccentPolicy
        {
            public int AccentState;
            public int AccentFlags;
            public uint GradientColor;
            public int AnimationId;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct WindowCompositionAttributeData
        {
            public int Attribute;
            public IntPtr Data;
            public int SizeOfData;
        }

        [DllImport("user32.dll")]
        private static extern int SetWindowCompositionAttribute(IntPtr hwnd, ref WindowCompositionAttributeData data);

        [DllImport("gdi32.dll")]
        private static extern bool DeleteObject(IntPtr hObject);

        [DllImport("user32.dll")]
        private static extern IntPtr GetDC(IntPtr hWnd);

        [DllImport("user32.dll")]
        private static extern int ReleaseDC(IntPtr hWnd, IntPtr hDC);

        [DllImport("gdi32.dll")]
        private static extern IntPtr CreateCompatibleDC(IntPtr hdc);

        [DllImport("gdi32.dll")]
        private static extern bool DeleteDC(IntPtr hdc);

        [DllImport("gdi32.dll")]
        private static extern IntPtr SelectObject(IntPtr hdc, IntPtr hgdiobj);

        [DllImport("gdi32.dll")]
        private static extern int SetStretchBltMode(IntPtr hdc, int mode);

        [DllImport("gdi32.dll")]
        private static extern bool SetBrushOrgEx(IntPtr hdc, int x, int y, IntPtr lppt);

        [DllImport("gdi32.dll")]
        private static extern bool StretchBlt(
            IntPtr hdcDest, int xDest, int yDest, int wDest, int hDest,
            IntPtr hdcSrc, int xSrc, int ySrc, int wSrc, int hSrc, uint rop);

        [StructLayout(LayoutKind.Sequential)]
        private struct BITMAPINFOHEADER_DIB
        {
            public uint biSize;
            public int biWidth;
            public int biHeight;
            public ushort biPlanes;
            public ushort biBitCount;
            public uint biCompression;
            public uint biSizeImage;
            public int biXPelsPerMeter;
            public int biYPelsPerMeter;
            public uint biClrUsed;
            public uint biClrImportant;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct BITMAPINFO_DIB
        {
            public BITMAPINFOHEADER_DIB bmiHeader;
            public uint bmiColors0;
        }

        [DllImport("gdi32.dll")]
        private static extern IntPtr CreateDIBSection(IntPtr hdc, ref BITMAPINFO_DIB pbmi, uint usage, out IntPtr ppvBits, IntPtr hSection, uint offset);

        private const int HALFTONE_BLT = 4;
        private const uint SRCCOPY_BLT = 0x00CC0020u;

        [DllImport("user32.dll")]
        private static extern bool PrintWindow(IntPtr hwnd, IntPtr hdcBlt, uint nFlags);

        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        private static extern bool SystemParametersInfoW(uint uiAction, uint uiParam, StringBuilder pvParam, uint fWinIni);

        private const uint PW_RENDERFULLCONTENT = 2;
        private const uint SPI_GETDESKWALLPAPER = 0x0073;

        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        private static extern int GetClassName(IntPtr hWnd, StringBuilder lpClassName, int nMaxCount);

        private const int WM_SETREDRAW = 0x000B;

        private static bool HasDynamicWallpaperEngineRunning()
        {
            string[] engines = new[] { "deskpilot-wallpaper", "wallpaper64", "wallpaper32", "lively", "upupoo", "weebp" };
            foreach (string name in engines)
            {
                try
                {
                    var procs = Process.GetProcessesByName(name);
                    bool any = procs.Length > 0;
                    for (int i = 0; i < procs.Length; i++) procs[i].Dispose();
                    if (any) return true;
                }
                catch (Exception diagEx) { DiagLog.Swallow("Win32Desktop.HasDynamicWallpaperEngineRunning", diagEx); }
            }
            return false;
        }

        private static string GetWindowClassNameSafe(IntPtr hwnd)
        {
            try
            {
                var sb = new StringBuilder(128);
                int len = GetClassName(hwnd, sb, sb.Capacity);
                return len > 0 ? sb.ToString() : "";
            }
            catch { return ""; }
        }

        /// <summary>
        /// Captures a crisp 16:9 thumbnail of the user's REAL desktop wallpaper (supports BOTH live Wallpaper Engine
        /// animated scenes via WorkerW PrintWindow / preview fallback AND native Windows static wallpapers).
        /// NEVER captures SHELLDLL_DefView / desktop icons on standard static-wallpaper PCs!
        /// </summary>
        public static System.Windows.Media.Imaging.BitmapSource CaptureDesktopWallpaperThumbnail(int maxWidth)
        {
            // Priority 1: Live capture ONLY when a dynamic wallpaper engine (Wallpaper Engine / Lively / etc.) is running!
            // On standard static-wallpaper PCs, skip straight to TranscodedWallpaper so desktop icons are NEVER captured!
            if (HasDynamicWallpaperEngineRunning())
            {
                try
                {
                    IntPtr wpHwnd = FindWallpaperRenderWindow();
                    if (wpHwnd != IntPtr.Zero)
                    {
                        var liveBmp = CaptureHwndToThumbnail(wpHwnd, maxWidth);
                        if (liveBmp != null) return liveBmp;
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("Win32Desktop.CaptureDesktopWallpaperThumbnail", diagEx); }

                // Priority 2: Wallpaper Engine's active workshop item preview.jpg / preview.png / preview.gif
                try
                {
                    string wePreview = FindActiveWallpaperEnginePreviewPath();
                    if (!string.IsNullOrEmpty(wePreview) && File.Exists(wePreview))
                    {
                        var bmp = LoadWallpaperImageFile(wePreview, maxWidth);
                        if (bmp != null) return bmp;
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("Win32Desktop.CaptureDesktopWallpaperThumbnail", diagEx); }
            }

            // Priority 3: Windows native static wallpaper (TranscodedWallpaper or SPI_GETDESKWALLPAPER)
            try
            {
                string transcoded = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData), @"Microsoft\Windows\Themes\TranscodedWallpaper");
                if (File.Exists(transcoded))
                {
                    var bmp = LoadWallpaperImageFile(transcoded, maxWidth);
                    if (bmp != null) return bmp;
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("Win32Desktop.CaptureDesktopWallpaperThumbnail", diagEx); }

            try
            {
                var sb = new StringBuilder(520);
                if (SystemParametersInfoW(SPI_GETDESKWALLPAPER, (uint)sb.Capacity, sb, 0))
                {
                    string wp = sb.ToString().Trim();
                    if (!string.IsNullOrEmpty(wp) && File.Exists(wp))
                    {
                        var bmp = LoadWallpaperImageFile(wp, maxWidth);
                        if (bmp != null) return bmp;
                    }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("Win32Desktop.CaptureDesktopWallpaperThumbnail", diagEx); }

            return null;
        }

        private static IntPtr FindWallpaperRenderWindow()
        {
            // Wallpaper Engine attaches a child window inside the WorkerW that sits behind SHELLDLL_DefView.
            // STRICTLY exclude SHELLDLL_DefView / SysListView32 so desktop icons are NEVER captured!
            IntPtr worker = IntPtr.Zero;
            for (int i = 0; i < 64; i++)
            {
                worker = FindWindowEx(IntPtr.Zero, worker, "WorkerW", null);
                if (worker == IntPtr.Zero) break;
                IntPtr dv = FindWindowEx(worker, IntPtr.Zero, "SHELLDLL_DefView", null);
                if (dv != IntPtr.Zero) continue; // skip icon container
                IntPtr child = FindWindowEx(worker, IntPtr.Zero, null, null);
                while (child != IntPtr.Zero)
                {
                    string cls = GetWindowClassNameSafe(child);
                    if (IsWindowVisible(child) &&
                        !cls.Equals("SHELLDLL_DefView", StringComparison.OrdinalIgnoreCase) &&
                        !cls.Equals("SysListView32", StringComparison.OrdinalIgnoreCase))
                    {
                        return child;
                    }
                    child = FindWindowEx(worker, child, null, null);
                }
            }
            return IntPtr.Zero;
        }

        private static bool TryCreateTopDownDib(IntPtr dc, int w, int h, out IntPtr hBmp, out IntPtr pBits)
        {
            hBmp = IntPtr.Zero;
            pBits = IntPtr.Zero;
            var bmi = new BITMAPINFO_DIB
            {
                bmiHeader = new BITMAPINFOHEADER_DIB
                {
                    biSize = (uint)Marshal.SizeOf(typeof(BITMAPINFOHEADER_DIB)),
                    biWidth = w,
                    biHeight = -h,
                    biPlanes = 1,
                    biBitCount = 32,
                    biCompression = 0
                }
            };
            hBmp = CreateDIBSection(dc, ref bmi, 0, out pBits, IntPtr.Zero, 0);
            return hBmp != IntPtr.Zero && pBits != IntPtr.Zero;
        }

        private static System.Windows.Media.Imaging.BitmapSource CaptureHwndToThumbnail(IntPtr hwnd, int maxWidth)
        {
            var scr = NativeDisplayHelper.GetPrimaryScreenBounds();
            int sw = Math.Max(320, scr.Width);
            int sh = Math.Max(180, scr.Height);

            IntPtr screenDc = GetDC(IntPtr.Zero);
            IntPtr srcDc = IntPtr.Zero;
            IntPtr srcBmp = IntPtr.Zero;
            IntPtr srcOld = IntPtr.Zero;
            IntPtr dstDc = IntPtr.Zero;
            IntPtr dstBmp = IntPtr.Zero;
            IntPtr dstOld = IntPtr.Zero;
            try
            {
                srcDc = CreateCompatibleDC(screenDc);
                if (srcDc == IntPtr.Zero) return null;

                IntPtr srcBits;
                if (!TryCreateTopDownDib(srcDc, sw, sh, out srcBmp, out srcBits)) return null;
                srcOld = SelectObject(srcDc, srcBmp);

                if (!PrintWindow(hwnd, srcDc, PW_RENDERFULLCONTENT)) return null;

                long sumLuma = 0;
                unsafe
                {
                    byte* p = (byte*)srcBits;
                    int stride = sw * 4;
                    for (int y = 1; y <= 4; y++)
                    {
                        int py = sh * y / 5;
                        for (int x = 1; x <= 4; x++)
                        {
                            int px = sw * x / 5;
                            int off = py * stride + px * 4;
                            sumLuma += p[off] + p[off + 1] + p[off + 2];
                        }
                    }
                }
                if (sumLuma < 80) return null;

                int tw = Math.Min(maxWidth, sw);
                int th = Math.Max(100, (int)Math.Round((double)sh * tw / sw));
                IntPtr copyBits = srcBits;
                if (tw < sw)
                {
                    dstDc = CreateCompatibleDC(screenDc);
                    IntPtr dstBits;
                    if (dstDc != IntPtr.Zero && TryCreateTopDownDib(dstDc, tw, th, out dstBmp, out dstBits))
                    {
                        dstOld = SelectObject(dstDc, dstBmp);
                        SetStretchBltMode(dstDc, HALFTONE_BLT);
                        SetBrushOrgEx(dstDc, 0, 0, IntPtr.Zero);
                        if (StretchBlt(dstDc, 0, 0, tw, th, srcDc, 0, 0, sw, sh, SRCCOPY_BLT))
                        {
                            copyBits = dstBits;
                        }
                        else
                        {
                            tw = sw;
                            th = sh;
                        }
                    }
                    else
                    {
                        tw = sw;
                        th = sh;
                    }
                }

                int rowBytes = tw * 4;
                int totalBytes = rowBytes * th;
                byte[] pixels = new byte[totalBytes];
                Marshal.Copy(copyBits, pixels, 0, totalBytes);
                for (int i = 3; i < pixels.Length; i += 4) pixels[i] = 255;

                var bs = System.Windows.Media.Imaging.BitmapSource.Create(
                    tw, th, 96, 96,
                    System.Windows.Media.PixelFormats.Bgra32,
                    null, pixels, rowBytes);
                bs.Freeze();
                return bs;
            }
            finally
            {
                if (dstDc != IntPtr.Zero && dstOld != IntPtr.Zero) SelectObject(dstDc, dstOld);
                if (dstBmp != IntPtr.Zero) DeleteObject(dstBmp);
                if (dstDc != IntPtr.Zero) DeleteDC(dstDc);
                if (srcDc != IntPtr.Zero && srcOld != IntPtr.Zero) SelectObject(srcDc, srcOld);
                if (srcBmp != IntPtr.Zero) DeleteObject(srcBmp);
                if (srcDc != IntPtr.Zero) DeleteDC(srcDc);
                if (screenDc != IntPtr.Zero) ReleaseDC(IntPtr.Zero, screenDc);
            }
        }

        private static string FindActiveWallpaperEnginePreviewPath()
        {
            string weDir = null;
            try
            {
                foreach (string name in new[] { "wallpaper64", "wallpaper32" })
                {
                    var procs = Process.GetProcessesByName(name);
                    try
                    {
                        if (procs.Length > 0)
                        {
                            try { weDir = Path.GetDirectoryName(procs[0].MainModule.FileName); } catch (Exception diagEx) { DiagLog.Swallow("Win32Desktop.FindActiveWallpaperEnginePreviewPath", diagEx); }
                        }
                    }
                    finally
                    {
                        for (int i = 0; i < procs.Length; i++) procs[i].Dispose();
                    }
                    if (!string.IsNullOrEmpty(weDir)) break;
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("Win32Desktop.FindActiveWallpaperEnginePreviewPath", diagEx); }
            if (string.IsNullOrEmpty(weDir)) return null;

            string cfgPath = Path.Combine(weDir, "config.json");
            if (!File.Exists(cfgPath)) return null;
            string raw = File.ReadAllText(cfgPath, Encoding.UTF8);

            // Match the active Monitor0 selected wallpaper file inside config.json
            var m = System.Text.RegularExpressions.Regex.Match(raw, @"""selectedwallpapers""[\s\S]{0,400}?""Monitor0""[\s\S]{0,160}?""file""\s*:\s*""([^""]+)""", System.Text.RegularExpressions.RegexOptions.IgnoreCase);
            if (!m.Success) return null;

            string filePath = m.Groups[1].Value.Replace("/", "\\").Replace("\\\\", "\\");
            string itemDir = Path.GetDirectoryName(filePath);
            if (string.IsNullOrEmpty(itemDir) || !Directory.Exists(itemDir)) return null;

            foreach (string cand in new[] { "preview.jpg", "preview.png", "preview.jpeg", "preview.gif" })
            {
                string p = Path.Combine(itemDir, cand);
                if (File.Exists(p)) return p;
            }
            return null;
        }

        private static System.Windows.Media.Imaging.BitmapSource LoadWallpaperImageFile(string path, int maxWidth)
        {
            using (var fs = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite))
            {
                var bi = new System.Windows.Media.Imaging.BitmapImage();
                bi.BeginInit();
                bi.DecodePixelWidth = maxWidth;
                bi.CacheOption = System.Windows.Media.Imaging.BitmapCacheOption.OnLoad;
                bi.CreateOptions = System.Windows.Media.Imaging.BitmapCreateOptions.IgnoreColorProfile;
                bi.StreamSource = fs;
                bi.EndInit();
                bi.Freeze();
                return bi;
            }
        }

        /// <summary>
        /// Applies native hardware-accelerated Windows DWM Frosted Glass Blur / Crystal Transparency
        /// to a frameless WPF window (0% CPU/GPU overhead, Wallpaper Engine animates live right behind it!).
        /// </summary>
        public static void ApplyWindowGlassEffect(Window win, string mode)
        {
            try
            {
                IntPtr hwnd = new WindowInteropHelper(win).Handle;
                if (hwnd == IntPtr.Zero) return;

                HwndSource src = HwndSource.FromHwnd(hwnd);
                if (src != null && src.CompositionTarget != null)
                {
                    src.CompositionTarget.BackgroundColor = System.Windows.Media.Colors.Transparent;
                }

                var accent = new AccentPolicy();
                if (mode == "crystal")
                {
                    // Pure crystal-clear transparent glass (no blur: see live wallpaper sharply right through!)
                    accent.AccentState = 2; // ACCENT_ENABLE_TRANSPARENTGRADIENT
                    accent.AccentFlags = 2;
                    accent.GradientColor = 0x1A18120B;
                }
                else if (mode == "deep")
                {
                    // Deeper frosted glass for very bright wallpapers
                    accent.AccentState = 3; // ACCENT_ENABLE_BLURBEHIND
                    accent.AccentFlags = 2;
                    accent.GradientColor = 0x6218120B;
                }
                else
                {
                    // "frost" (Default): Ethereal waterdrop frosted glass blur (silky 60fps drag on Win10!)
                    accent.AccentState = 3; // ACCENT_ENABLE_BLURBEHIND
                    accent.AccentFlags = 2;
                    accent.GradientColor = 0x2618120B;
                }

                int size = Marshal.SizeOf(accent);
                IntPtr ptr = Marshal.AllocHGlobal(size);
                try
                {
                    Marshal.StructureToPtr(accent, ptr, false);
                    var data = new WindowCompositionAttributeData
                    {
                        Attribute = 19, // WCA_ACCENT_POLICY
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
            catch (Exception diagEx) { DiagLog.Swallow("Win32Desktop.ApplyWindowGlassEffect", diagEx); }
        }

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern IntPtr OpenProcess(uint dwDesiredAccess, bool bInheritHandle, uint dwProcessId);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool CloseHandle(IntPtr hObject);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern IntPtr VirtualAllocEx(IntPtr hProcess, IntPtr lpAddress, UIntPtr dwSize, uint flAllocationType, uint flProtect);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool VirtualFreeEx(IntPtr hProcess, IntPtr lpAddress, UIntPtr dwSize, uint dwFreeType);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool WriteProcessMemory(IntPtr hProcess, IntPtr lpBaseAddress, byte[] lpBuffer, UIntPtr nSize, out UIntPtr lpNumberOfBytesWritten);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool ReadProcessMemory(IntPtr hProcess, IntPtr lpBaseAddress, byte[] lpBuffer, UIntPtr nSize, out UIntPtr lpNumberOfBytesRead);

    }
}
