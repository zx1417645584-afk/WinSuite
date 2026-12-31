using System;
using System.Runtime.InteropServices;
using System.Text;

namespace DeskPilot
{
    public partial class TaskbarBeautifier
    {
        private const int SRCCOPY = 0x00CC0020;
        private const uint DIB_RGB_COLORS = 0;
        private const int DWMWA_CLOAKED_ADAPTIVE = 14;

        [StructLayout(LayoutKind.Sequential)]
        private struct BITMAPINFOHEADER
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
        private struct BITMAPINFO
        {
            public BITMAPINFOHEADER bmiHeader;
            public uint bmiColors;
        }

        [DllImport("user32.dll")]
        private static extern IntPtr GetDC(IntPtr hWnd);

        [DllImport("user32.dll")]
        private static extern int ReleaseDC(IntPtr hWnd, IntPtr hDC);

        [DllImport("gdi32.dll")]
        private static extern IntPtr CreateCompatibleDC(IntPtr hdc);

        [DllImport("gdi32.dll")]
        private static extern bool DeleteDC(IntPtr hdc);

        [DllImport("gdi32.dll")]
        private static extern IntPtr SelectObject(IntPtr hdc, IntPtr h);

        [DllImport("gdi32.dll")]
        private static extern bool DeleteObject(IntPtr ho);

        [DllImport("gdi32.dll")]
        private static extern IntPtr CreateDIBSection(IntPtr hdc, ref BITMAPINFO pbmi, uint usage, out IntPtr ppvBits, IntPtr hSection, uint offset);

        [DllImport("gdi32.dll")]
        private static extern bool BitBlt(IntPtr hdcDest, int xDest, int yDest, int w, int h, IntPtr hdcSrc, int xSrc, int ySrc, int rop);

        [DllImport("dwmapi.dll", EntryPoint = "DwmGetWindowAttribute")]
        private static extern int DwmGetWindowAttributeAdaptive(IntPtr hwnd, int dwAttribute, out int pvAttribute, int cbAttribute);

        private const string PersonalizeThemeSubKey = @"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
        // Bright-surface thresholds: cyan/blue desktop wallpapers (~130-145) stay 100% pure transparent;
        // pure-white webpages / light File Explorer (~220-255) smoothly engage a translucent dark smoked-glass scrim!
        private const double AdaptiveBrightOnThreshold = 182.0;
        private const double AdaptiveBrightOffThreshold = 152.0;
        private const double AdaptiveInitialMidpoint = 168.0;
        private const int AdaptiveScrimTargetAlphaPercent = 34;

        // Reusable 1px scanline DIB (~7.5 KB on 1080p) -> 1 single DWM readback only on settled scene change, 0 GC allocations!
        private IntPtr _sampleMemDc = IntPtr.Zero;
        private IntPtr _sampleDib = IntPtr.Zero;
        private IntPtr _sampleOldObj = IntPtr.Zero;
        private IntPtr _sampleBits = IntPtr.Zero;
        private int _sampleDibW;
        private int _sampleDibH;

        private volatile bool _adaptiveForceSample;
        private volatile bool _adaptiveSceneDirty;
        private bool _adaptiveBrightActive;
        private bool _adaptiveInitialized;
        private double _currentScrimAlpha; // 0.0 .. AdaptiveScrimTargetAlphaPercent
        private double _targetScrimAlpha;
        private IntPtr _lastAdaptiveFg = IntPtr.Zero;
        private RECT _lastAdaptiveFgRect;
        private DateTime _pendingSampleDueUtc = DateTime.MaxValue;

        // Cached desktop-wallpaper edge luminance -> 0 BitBlt stalls when returning to desktop or moving small windows!
        private bool _hasCachedDesktopEdgeLum;
        private double _cachedDesktopEdgeLum;
        private int _cachedDesktopScrW;
        private int _cachedDesktopScrH;
        private DateTime _cachedDesktopLumUtc = DateTime.MinValue;

        internal static string ResolveContrastMode(TaskbarBeautyConfig cfg)
        {
            if (cfg == null || !cfg.Enabled) return "system";
            if (string.Equals(cfg.Style ?? "transparent", "default", StringComparison.OrdinalIgnoreCase))
                return "system";
            if (!string.IsNullOrEmpty(cfg.TaskbarContrastMode))
            {
                string m = cfg.TaskbarContrastMode.Trim().ToLowerInvariant();
                if (m == "auto" || m == "white" || m == "system") return m;
            }
            return cfg.HighlightTaskbarIcons ? "auto" : "system";
        }

        /// <summary>
        /// Schmitt-trigger hysteresis deciding whether the background right behind the taskbar is bright enough
        /// (e.g. pure-white webpage / light Explorer) to engage the flicker-free translucent dark-glass scrim.
        /// Deadband (152..182) keeps cyan/blue wallpapers 100% transparent and eliminates oscillation!
        /// </summary>
        internal static bool ResolveAdaptiveBrightBackdrop(double backgroundLuminance, bool currentlyBright, bool initialized)
        {
            if (backgroundLuminance >= AdaptiveBrightOnThreshold) return true;
            if (backgroundLuminance <= AdaptiveBrightOffThreshold) return false;
            if (initialized) return currentlyBright;
            return backgroundLuminance >= AdaptiveInitialMidpoint;
        }

        /// <summary>
        /// Computes the DWM accent alpha percent to apply to Shell_TrayWnd (NEVER broadcasts ImmersiveColorSet!).
        /// Keeps the exact same AccentState so transitioning between 0% transparent and ~48% smoked glass is 100% flicker-free.
        /// </summary>
        internal static int ComputeAdaptiveAccentAlpha(string activeStyle, int configuredAlphaPercent, double scrimAlphaPercent)
        {
            int scrim = (int)Math.Round(Math.Max(0.0, Math.Min(85.0, scrimAlphaPercent)));
            string st = string.IsNullOrEmpty(activeStyle) ? "transparent" : activeStyle;
            if (st == "transparent")
            {
                return scrim;
            }
            int baseAlpha = Math.Max(0, Math.Min(100, configuredAlphaPercent));
            return Math.Max(baseAlpha, scrim);
        }

        /// <summary>
        /// Uses hardware DWM frosted blur ("blur") when adaptive scrim engages over a bright white window
        /// while in "transparent" mode, preventing ugly flat muddy-grey bleed-through of underlying window lines!
        /// </summary>
        internal static string ResolveAdaptiveAccentStyle(string activeStyle, double scrimAlphaPercent)
        {
            string st = string.IsNullOrEmpty(activeStyle) ? "transparent" : activeStyle;
            if (st == "transparent" && scrimAlphaPercent >= 4.0)
            {
                return "blur";
            }
            return st;
        }

        internal void NotifySceneChanged()
        {
            if (!_running || _sleeping) return;
            var cfg = (_engine != null && _engine.Config != null) ? _engine.Config.TaskbarBeauty : null;
            if (ResolveContrastMode(cfg) == "auto")
            {
                _adaptiveSceneDirty = true;
            }
            // Only wake sleeping worker early when at least one taskbar is exposed (lock-free volatile flag; 0% wakeups while auto-hidden!)
            // Do NOT unconditionally force _accentReassertRequested + 110ms double-confirm on every window focus tick (causes Win10 taskbar flicker!).
            if (_anyBarExposed || _primaryTaskbarVisible)
            {
                changed.Set();
            }
        }

        private void ResetAdaptiveStateOnWorkerThread()
        {
            _adaptiveForceSample = true;
            _adaptiveSceneDirty = false;
            _adaptiveBrightActive = false;
            _adaptiveInitialized = false;
            _currentScrimAlpha = 0.0;
            _targetScrimAlpha = 0.0;
            _lastAdaptiveFg = IntPtr.Zero;
            _lastAdaptiveFgRect = new RECT();
            _pendingSampleDueUtc = DateTime.MaxValue;
            _hasCachedDesktopEdgeLum = false;
        }

        private void DisposeAdaptiveSampler()
        {
            if (_sampleMemDc != IntPtr.Zero)
            {
                if (_sampleOldObj != IntPtr.Zero)
                {
                    try { SelectObject(_sampleMemDc, _sampleOldObj); } catch (Exception diagEx) { DiagLog.Swallow("TaskbarBeautifier.AdaptiveContrast.DisposeAdaptiveSampler", diagEx); }
                    _sampleOldObj = IntPtr.Zero;
                }
                try { DeleteDC(_sampleMemDc); } catch (Exception diagEx) { DiagLog.Swallow("TaskbarBeautifier.AdaptiveContrast.DisposeAdaptiveSampler", diagEx); }
                _sampleMemDc = IntPtr.Zero;
            }
            if (_sampleDib != IntPtr.Zero)
            {
                try { DeleteObject(_sampleDib); } catch (Exception diagEx) { DiagLog.Swallow("TaskbarBeautifier.AdaptiveContrast.DisposeAdaptiveSampler", diagEx); }
                _sampleDib = IntPtr.Zero;
            }
            _sampleBits = IntPtr.Zero;
            _sampleDibW = 0;
            _sampleDibH = 0;
        }

        private bool EnsureSampleBuffer(IntPtr screenDc, int width, int height)
        {
            if (width <= 0 || height <= 0) return false;
            if (_sampleMemDc != IntPtr.Zero && _sampleDib != IntPtr.Zero && _sampleBits != IntPtr.Zero
                && _sampleDibW == width && _sampleDibH == height)
            {
                return true;
            }

            DisposeAdaptiveSampler();
            _sampleMemDc = CreateCompatibleDC(screenDc);
            if (_sampleMemDc == IntPtr.Zero) return false;

            var bi = new BITMAPINFO();
            bi.bmiHeader.biSize = (uint)Marshal.SizeOf(typeof(BITMAPINFOHEADER));
            bi.bmiHeader.biWidth = width;
            bi.bmiHeader.biHeight = -height; // top-down DIB
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            bi.bmiHeader.biCompression = 0; // BI_RGB

            IntPtr bits;
            _sampleDib = CreateDIBSection(_sampleMemDc, ref bi, DIB_RGB_COLORS, out bits, IntPtr.Zero, 0);
            if (_sampleDib == IntPtr.Zero || bits == IntPtr.Zero)
            {
                DisposeAdaptiveSampler();
                return false;
            }

            _sampleOldObj = SelectObject(_sampleMemDc, _sampleDib);
            _sampleBits = bits;
            _sampleDibW = width;
            _sampleDibH = height;
            return true;
        }

        private static bool RectEquals(RECT a, RECT b)
        {
            return a.Left == b.Left && a.Top == b.Top && a.Right == b.Right && a.Bottom == b.Bottom;
        }

        private static void ComputeSampleStripRect(RECT tr, PixelRect scr, bool preRevealAutoHide,
            out int srcX, out int srcY, out int w, out int h, out bool horizontal)
        {
            if (tr.Bottom >= scr.Bottom - 2 && tr.Top > scr.Top + scr.Height / 2)
            {
                horizontal = true;
                srcX = scr.Left;
                int edgeY = preRevealAutoHide ? (scr.Bottom - 44) : (tr.Top - 3);
                srcY = Math.Max(scr.Top, Math.Min(scr.Bottom - 1, edgeY));
                w = scr.Width;
                h = 1;
            }
            else if (tr.Top <= scr.Top + 2 && tr.Bottom < scr.Top + scr.Height / 2)
            {
                horizontal = true;
                srcX = scr.Left;
                int edgeY = preRevealAutoHide ? (scr.Top + 44) : (tr.Bottom + 3);
                srcY = Math.Max(scr.Top, Math.Min(scr.Bottom - 1, edgeY));
                w = scr.Width;
                h = 1;
            }
            else if (tr.Left <= scr.Left + 2 && tr.Right < scr.Left + scr.Width / 2)
            {
                horizontal = false;
                int edgeX = preRevealAutoHide ? (scr.Left + 66) : (tr.Right + 3);
                srcX = Math.Max(scr.Left, Math.Min(scr.Right - 1, edgeX));
                srcY = scr.Top;
                w = 1;
                h = scr.Height;
            }
            else if (tr.Right >= scr.Right - 2 && tr.Left > scr.Left + scr.Width / 2)
            {
                horizontal = false;
                int edgeX = preRevealAutoHide ? (scr.Right - 66) : (tr.Left - 3);
                srcX = Math.Max(scr.Left, Math.Min(scr.Right - 1, edgeX));
                srcY = scr.Top;
                w = 1;
                h = scr.Height;
            }
            else
            {
                horizontal = true;
                srcX = scr.Left;
                srcY = Math.Max(scr.Top, scr.Bottom - 44);
                w = scr.Width;
                h = 1;
            }
        }

        /// <summary>
        /// Ultra-fast pure User32 check (zero DWM readback!) determining whether ANY visible normal app window
        /// overlaps the 1px taskbar edge strip. When false, we are looking strictly at the desktop wallpaper
        /// and can reuse the cached desktop luminance with 0 BitBlt GPU stalls!
        /// </summary>
        private static bool HasVisibleAppOverlappingStrip(IntPtr trayHwnd, int stripLeft, int stripTop, int stripRight, int stripBottom)
        {
            bool hit = false;
            EnumWindows(delegate(IntPtr hWnd, IntPtr lParam)
            {
                if (hWnd == trayHwnd || !IsWindowVisible(hWnd) || IsIconic(hWnd)) return true;
                int ex = GetWindowLong(hWnd, GWL_EXSTYLE);
                if ((ex & WS_EX_TOOLWINDOW) != 0) return true;

                int cloaked = 0;
                if (DwmGetWindowAttributeAdaptive(hWnd, DWMWA_CLOAKED_ADAPTIVE, out cloaked, sizeof(int)) == 0 && cloaked != 0)
                    return true;

                RECT r;
                if (!GetWindowRect(hWnd, out r)) return true;
                if (r.Right <= stripLeft || r.Left >= stripRight || r.Bottom <= stripTop || r.Top >= stripBottom)
                    return true;

                var sb = new StringBuilder(48);
                GetClassNameW(hWnd, sb, sb.Capacity);
                string cls = sb.ToString();
                if (cls == "Progman" || cls == "WorkerW" || cls == "Shell_TrayWnd" || cls == "Shell_SecondaryTrayWnd"
                    || cls == "Button" || cls == "DummyDWMListenerWindow" || cls == "Windows.UI.Core.CoreWindow")
                {
                    return true;
                }

                hit = true;
                return false;
            }, IntPtr.Zero);
            return hit;
        }

        /// <summary>
        /// Samples a single 1-pixel-thick scanline right outside the taskbar's inner edge and computes a
        /// clock/tray-weighted luminance (0..255). Reuses cached desktop luminance when no app overlaps the edge!
        /// </summary>
        private bool TrySampleTaskbarEdgeLuminance(IntPtr trayHwnd, RECT tr, PixelRect scr,
            bool preRevealAutoHide, DateTime nowUtc, out double luminance)
        {
            luminance = 0.0;
            if (scr.Width < 16 || scr.Height < 16) return false;

            int srcX, srcY, w, h;
            bool horizontal;
            ComputeSampleStripRect(tr, scr, preRevealAutoHide, out srcX, out srcY, out w, out h, out horizontal);

            bool appTouchesEdge = HasVisibleAppOverlappingStrip(trayHwnd, srcX, srcY - 4, srcX + w, srcY + h + 4);
            if (!appTouchesEdge && _hasCachedDesktopEdgeLum
                && _cachedDesktopScrW == scr.Width && _cachedDesktopScrH == scr.Height
                && (nowUtc - _cachedDesktopLumUtc).TotalSeconds < 60.0)
            {
                luminance = _cachedDesktopEdgeLum;
                return true;
            }

            IntPtr screenDc = GetDC(IntPtr.Zero);
            if (screenDc == IntPtr.Zero) return false;
            try
            {
                if (!EnsureSampleBuffer(screenDc, w, h)) return false;
                if (!BitBlt(_sampleMemDc, 0, 0, w, h, screenDc, srcX, srcY, SRCCOPY)) return false;

                int count = horizontal ? w : h;
                if (count <= 0) return false;

                // 8 weighted probe positions: left Start (2%, 6%), center apps (35%, 50%, 65%), right Clock/Tray (86%, 92%, 97%)
                double[] fracs = new double[] { 0.02, 0.06, 0.35, 0.50, 0.65, 0.86, 0.92, 0.97 };
                double[] weights = new double[] { 1.0, 1.0, 0.7, 0.7, 0.7, 1.8, 1.8, 1.8 };

                double weightedSum = 0.0;
                double totalWeight = 0.0;
                for (int i = 0; i < fracs.Length; i++)
                {
                    int idx = (int)Math.Floor(fracs[i] * (count - 1));
                    if (idx < 0) idx = 0;
                    if (idx >= count) idx = count - 1;
                    int px = Marshal.ReadInt32(_sampleBits, idx * 4);
                    int b = px & 0xFF;
                    int g = (px >> 8) & 0xFF;
                    int r = (px >> 16) & 0xFF;
                    double lum = 0.299 * r + 0.587 * g + 0.114 * b;
                    weightedSum += lum * weights[i];
                    totalWeight += weights[i];
                }

                if (totalWeight <= 0.0) return false;
                luminance = weightedSum / totalWeight;
                if (!appTouchesEdge)
                {
                    _hasCachedDesktopEdgeLum = true;
                    _cachedDesktopEdgeLum = luminance;
                    _cachedDesktopScrW = scr.Width;
                    _cachedDesktopScrH = scr.Height;
                    _cachedDesktopLumUtc = nowUtc;
                }
                return true;
            }
            catch
            {
                return false;
            }
            finally
            {
                ReleaseDC(IntPtr.Zero, screenDc);
            }
        }

        /// <summary>
        /// Event-driven, zero-periodic-BitBlt adaptive scrim controller:
        /// - 0 BitBlt calls while idle, scrolling, gaming, or auto-hidden
        /// - 320ms settle debounce on window focus/move so Alt+Tab & window drags NEVER stutter
        /// - Cached desktop luminance -> 0 BitBlt calls on desktop!
        /// Returns true while smoothly fading (~5 steps at 32ms).
        /// </summary>
        private bool UpdateAdaptiveContrastIfNeeded(
            IntPtr primaryTrayHwnd,
            TaskbarBeautyConfig cfg,
            string activeStyle,
            bool topoChanged,
            bool emergedNow,
            bool preRevealAutoHide,
            DateTime nowUtc)
        {
            if (primaryTrayHwnd == IntPtr.Zero || cfg == null)
            {
                _targetScrimAlpha = 0.0;
                _currentScrimAlpha = 0.0;
                _pendingSampleDueUtc = DateTime.MaxValue;
                return false;
            }

            if (ResolveContrastMode(cfg) != "auto")
            {
                _targetScrimAlpha = 0.0;
                _currentScrimAlpha = 0.0;
                _adaptiveBrightActive = false;
                _adaptiveInitialized = false;
                _pendingSampleDueUtc = DateTime.MaxValue;
                return false;
            }

            RECT tr;
            if (!GetWindowRect(primaryTrayHwnd, out tr)) return false;
            var scr = NativeDisplayHelper.GetPrimaryScreenBounds();
            bool fullyVisible = IsTaskbarFullyVisible(tr, scr);

            // While auto-hidden and not emerging/pre-revealing -> 0.00% CPU (no DWM readback at all!)
            if (!fullyVisible && !emergedNow && !preRevealAutoHide)
            {
                _pendingSampleDueUtc = DateTime.MaxValue;
                return false;
            }

            IntPtr fg = GetForegroundWindow();
            RECT fgRect = new RECT();
            if (fg != IntPtr.Zero) GetWindowRect(fg, out fgRect);

            bool fgChanged = (fg != _lastAdaptiveFg)
                || (fg != IntPtr.Zero && !RectEquals(fgRect, _lastAdaptiveFgRect));
            bool sceneDirty = _adaptiveSceneDirty;
            _adaptiveSceneDirty = false;

            if (fgChanged || topoChanged || sceneDirty)
            {
                _lastAdaptiveFg = fg;
                _lastAdaptiveFgRect = fgRect;
                // Debounce 320ms so window-switch / drag animations NEVER hit a DWM BitBlt stall!
                _pendingSampleDueUtc = nowUtc.AddMilliseconds(320);
            }

            if (preRevealAutoHide && !emergedNow)
            {
                // NEVER stall the taskbar slide-out frame with a synchronous GDI BitBlt!
                // Apply cached scrim immediately and sample lazily once the bar finishes sliding out.
                _pendingSampleDueUtc = nowUtc.AddMilliseconds(220);
                return false;
            }

            bool urgent = _adaptiveForceSample || !_adaptiveInitialized || emergedNow;
            bool settledDue = (_pendingSampleDueUtc != DateTime.MaxValue && nowUtc >= _pendingSampleDueUtc);

            if (urgent || settledDue)
            {
                _adaptiveForceSample = false;
                _pendingSampleDueUtc = DateTime.MaxValue;
                _lastAdaptiveFg = fg;
                _lastAdaptiveFgRect = fgRect;

                double bgLum;
                if (TrySampleTaskbarEdgeLuminance(primaryTrayHwnd, tr, scr, preRevealAutoHide, nowUtc, out bgLum))
                {
                    _adaptiveBrightActive = ResolveAdaptiveBrightBackdrop(bgLum, _adaptiveBrightActive, _adaptiveInitialized);
                    _adaptiveInitialized = true;
                    _targetScrimAlpha = _adaptiveBrightActive ? AdaptiveScrimTargetAlphaPercent : 0.0;

                    if (emergedNow)
                    {
                        _currentScrimAlpha = _targetScrimAlpha;
                        return false;
                    }
                }
            }

            return StepAdaptiveScrimFade();
        }

        private bool StepAdaptiveScrimFade()
        {
            // Apply scrim atomically in 1 single SetWindowCompositionAttribute transition instead of
            // hammering WCA_ACCENT_POLICY every 32ms (Windows 10 ACCENT_ENABLE_BLURBEHIND strobes on rapid alpha steps!).
            _currentScrimAlpha = _targetScrimAlpha;
            return false;
        }
    }
}
