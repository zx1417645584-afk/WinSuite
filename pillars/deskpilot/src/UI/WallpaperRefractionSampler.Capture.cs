using System;
using System.Diagnostics;
using System.Drawing;
using System.Drawing.Imaging;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Input;
using System.Windows.Interop;
using System.Windows.Media;
using System.Windows.Media.Animation;
using System.Windows.Media.Effects;
using System.Windows.Media.Imaging;
using Microsoft.Win32;
using WpfBrush = System.Windows.Media.Brush;
using WpfBrushes = System.Windows.Media.Brushes;
using WpfColor = System.Windows.Media.Color;
using WpfPoint = System.Windows.Point;
using WpfRect = System.Windows.Rect;


namespace DeskPilot
{
    public static partial class WallpaperRefractionSampler
    {
        internal static bool IsBlackBuffer(byte[] buf, int w, int h)
        {
            if (buf == null || w < 16 || h < 16 || buf.Length < w * h * 4) return true;
            long sumLuma = 0;
            for (int sy = 1; sy <= 4; sy++)
            {
                int py = h * sy / 5;
                for (int sx = 1; sx <= 4; sx++)
                {
                    int px = w * sx / 5;
                    int idx = (py * w + px) * 4;
                    sumLuma += buf[idx] + buf[idx + 1] + buf[idx + 2];
                }
            }
            return sumLuma < 60;
        }

        internal static bool TryExtractDesktopWallpaperPatch(int reqX, int reqY, int reqW, int reqH, out byte[] patch)
        {
            patch = null;
            if (reqW <= 0 || reqH <= 0 || !NativeGlassInterop.IsAvailable) return false;

            byte[] buf = new byte[reqW * reqH * 4];
            if (NativeGlassInterop.TryExtractPatchFromPipeline(reqX, reqY, reqW, reqH, buf))
            {
                patch = buf;
                return true;
            }

            // Cold start or pipeline released during standby: populate C++ native pipeline once (zero managed LOH!)
            NativeGlassInterop.DpWallpaperCaptureResult res;
            IntPtr wpHwnd = FindVisibleWallpaperRenderChild();
            if (wpHwnd != IntPtr.Zero)
            {
                NativeWallpaperEngine.RequestSharedFrame();
                NativeGlassInterop.TryCaptureWallpaperFrame(wpHwnd, 1280, 720, 5, 0UL, true, true, out res);
            }
            else
            {
                string wpPath = ResolveWallpaperPath();
                if (!string.IsNullOrEmpty(wpPath))
                {
                    var m = Win32Desktop.GetFastScreenMetrics();
                    int sw = Math.Max(320, m.ScreenW > 0 ? m.ScreenW : 1920);
                    int sh = Math.Max(200, m.ScreenH > 0 ? m.ScreenH : 1080);
                    NativeGlassInterop.TryLoadStaticWallpaperFrame(wpPath, sw, sh, 1280, 720, 5, true, out res);
                }
            }

            if (NativeGlassInterop.TryExtractPatchFromPipeline(reqX, reqY, reqW, reqH, buf))
            {
                patch = buf;
                return true;
            }
            return false;
        }

        internal static bool HasVisibleWallpaperRenderChild()
        {
            try { return FindVisibleWallpaperRenderChild() != IntPtr.Zero; }
            catch { return false; }
        }

        private static IntPtr FindRenderChildInContainer(IntPtr container)
        {
            if (container == IntPtr.Zero) return IntPtr.Zero;
            IntPtr child = FindWindowEx(container, IntPtr.Zero, null, null);
            while (child != IntPtr.Zero)
            {
                if (IsWindowVisible(child))
                {
                    var sb = new StringBuilder(128);
                    int len = GetClassName(child, sb, sb.Capacity);
                    string cls = len > 0 ? sb.ToString() : "";
                    if (!cls.Equals("SHELLDLL_DefView", StringComparison.OrdinalIgnoreCase) &&
                        !cls.Equals("SysListView32", StringComparison.OrdinalIgnoreCase) &&
                        !cls.Equals("WorkerW", StringComparison.OrdinalIgnoreCase))
                    {
                        RECT r;
                        if (GetWindowRect(child, out r) && (r.Right - r.Left) >= 300 && (r.Bottom - r.Top) >= 200)
                            return child;
                    }
                }
                child = FindWindowEx(container, child, null, null);
            }
            return IntPtr.Zero;
        }

        internal static IntPtr FindVisibleWallpaperRenderChild()
        {
            IntPtr worker = IntPtr.Zero;
            for (int i = 0; i < 64; i++)
            {
                worker = FindWindowEx(IntPtr.Zero, worker, "WorkerW", null);
                if (worker == IntPtr.Zero) break;
                IntPtr dv = FindWindowEx(worker, IntPtr.Zero, "SHELLDLL_DefView", null);
                if (dv != IntPtr.Zero) continue;

                IntPtr found = FindRenderChildInContainer(worker);
                if (found != IntPtr.Zero) return found;
            }

            // Win11 24H2 fallback: live wallpaper render child may be hosted inside Progman or a child WorkerW of Progman
            IntPtr progman = FindWindowEx(IntPtr.Zero, IntPtr.Zero, "Progman", null);
            if (progman != IntPtr.Zero)
            {
                IntPtr direct = FindRenderChildInContainer(progman);
                if (direct != IntPtr.Zero) return direct;

                IntPtr childWorker = IntPtr.Zero;
                for (int i = 0; i < 16; i++)
                {
                    childWorker = FindWindowEx(progman, childWorker, "WorkerW", null);
                    if (childWorker == IntPtr.Zero) break;
                    IntPtr found = FindRenderChildInContainer(childWorker);
                    if (found != IntPtr.Zero) return found;
                }
            }
            return IntPtr.Zero;
        }

        internal static string ResolveWallpaperPath()
        {
            try
            {
                string transcoded = Path.Combine(
                    Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData),
                    @"Microsoft\Windows\Themes\TranscodedWallpaper");
                if (File.Exists(transcoded)) return transcoded;
            }
            catch (Exception diagEx) { DiagLog.Swallow("LiquidGlassChrome.ResolveWallpaperPath", diagEx); }
            try
            {
                using (var key = Registry.CurrentUser.OpenSubKey(@"Control Panel\Desktop", false))
                {
                    if (key != null)
                    {
                        string p = Convert.ToString(key.GetValue("WallPaper") ?? "").Trim();
                        if (!string.IsNullOrEmpty(p) && File.Exists(p)) return p;
                    }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("LiquidGlassChrome.ResolveWallpaperPath", diagEx); }
            return null;
        }

        private static byte[] ResizeBgraBilinear(byte[] src, int srcW, int srcH, int dstW, int dstH)
        {
            byte[] dst = new byte[dstW * dstH * 4];
            ResizeBgraBilinearInto(src, srcW, srcH, dstW, dstH, dst);
            return dst;
        }

        private static void ResizeBgraBilinearInto(byte[] src, int srcW, int srcH, int dstW, int dstH, byte[] dst)
        {
            if (NativeGlassInterop.TryResizeBgra(src, srcW, srcH, dst, dstW, dstH))
                return;

            double sxRatio = (double)(srcW - 1) / Math.Max(1, dstW - 1);
            double syRatio = (double)(srcH - 1) / Math.Max(1, dstH - 1);
            for (int y = 0; y < dstH; y++)
            {
                double fy = y * syRatio;
                int y0 = (int)fy;
                int y1 = y0 + 1 < srcH ? y0 + 1 : y0;
                double ty = fy - y0;
                double invTy = 1.0 - ty;
                int row0 = y0 * srcW;
                int row1 = y1 * srcW;
                for (int x = 0; x < dstW; x++)
                {
                    double fx = x * sxRatio;
                    int x0 = (int)fx;
                    int x1 = x0 + 1 < srcW ? x0 + 1 : x0;
                    double tx = fx - x0;
                    double invTx = 1.0 - tx;

                    int i00 = (row0 + x0) * 4;
                    int i10 = (row0 + x1) * 4;
                    int i01 = (row1 + x0) * 4;
                    int i11 = (row1 + x1) * 4;
                    int o = (y * dstW + x) * 4;

                    for (int c = 0; c < 3; c++)
                    {
                        double top = src[i00 + c] * invTx + src[i10 + c] * tx;
                        double bot = src[i01 + c] * invTx + src[i11 + c] * tx;
                        dst[o + c] = ClampByte(top * invTy + bot * ty);
                    }
                    dst[o + 3] = 255;
                }
            }
        }

        private static byte ClampByte(double v)
        {
            if (v <= 0.0) return 0;
            if (v >= 255.0) return 255;
            return (byte)v;
        }

        private static double SampleBilinearPx(byte[] src, int w, int h, double fx, double fy, int channelOffset)
        {
            if (fx < 0.0) fx = 0.0; else if (fx > w - 1.001) fx = w - 1.001;
            if (fy < 0.0) fy = 0.0; else if (fy > h - 1.001) fy = h - 1.001;
            int x0 = (int)fx;
            int y0 = (int)fy;
            int x1 = x0 + 1 < w ? x0 + 1 : x0;
            int y1 = y0 + 1 < h ? y0 + 1 : y0;
            double tx = fx - x0;
            double ty = fy - y0;
            double c00 = src[(y0 * w + x0) * 4 + channelOffset];
            double c10 = src[(y0 * w + x1) * 4 + channelOffset];
            double c01 = src[(y1 * w + x0) * 4 + channelOffset];
            double c11 = src[(y1 * w + x1) * 4 + channelOffset];
            return (c00 + (c10 - c00) * tx) * (1.0 - ty) + (c01 + (c11 - c01) * tx) * ty;
        }

        internal static void BuildQuarterResGaussianBlur(byte[] src, int srcW, int srcH, int radius, out byte[] blurred, out int outW, out int outH)
        {
            outW = Math.Max(32, srcW / 4);
            outH = Math.Max(20, srcH / 4);
            byte[] down = ResizeBgraBilinear(src, srcW, srcH, outW, outH);
            blurred = GaussianBlur3PassBgra(down, outW, outH, Math.Max(2, radius));
        }

        private static byte[] GaussianBlur3PassBgra(byte[] src, int w, int h, int radius)
        {
            if (NativeGlassInterop.IsAvailable && radius > 0)
            {
                int nativeRadius = radius <= 1 ? 1 : Math.Max(1, (int)Math.Round(radius * 0.58));
                byte[] nativeDst = new byte[src.Length];
                if (NativeGlassInterop.TryBlurBgra3Pass(src, nativeDst, w, h, nativeRadius))
                    return nativeDst;
            }

            if (radius <= 1)
            {
                byte[] sTmp = new byte[src.Length];
                byte[] sDst = new byte[src.Length];
                FastBoxBlurBgraInto(src, w, h, Math.Max(1, radius), sTmp, sDst);
                return sDst;
            }
            int r1 = Math.Max(1, (int)Math.Round(radius * 0.58));
            int r2 = Math.Max(1, (int)Math.Round(radius * 0.58));
            int r3 = Math.Max(1, radius - r1);
            byte[] tmp = new byte[src.Length];
            byte[] bufA = new byte[src.Length];
            byte[] bufB = new byte[src.Length];
            FastBoxBlurBgraInto(src, w, h, r1, tmp, bufA);
            FastBoxBlurBgraInto(bufA, w, h, r2, tmp, bufB);
            FastBoxBlurBgraInto(bufB, w, h, r3, tmp, bufA);
            return bufA;
        }

        private static void FastBoxBlurBgraInto(byte[] src, int w, int h, int radius, byte[] tmp, byte[] dst)
        {
            int span = radius * 2 + 1;

            for (int y = 0; y < h; y++)
            {
                int row = y * w;
                int firstIdx = row * 4;
                int b = src[firstIdx] * (radius + 1);
                int g = src[firstIdx + 1] * (radius + 1);
                int r = src[firstIdx + 2] * (radius + 1);
                for (int k = 1; k <= radius; k++)
                {
                    int sx = k < w ? k : (w - 1);
                    int idx = (row + sx) * 4;
                    b += src[idx];
                    g += src[idx + 1];
                    r += src[idx + 2];
                }
                for (int x = 0; x < w; x++)
                {
                    int o = (row + x) * 4;
                    tmp[o] = (byte)(b / span);
                    tmp[o + 1] = (byte)(g / span);
                    tmp[o + 2] = (byte)(r / span);
                    tmp[o + 3] = 255;

                    int addX = x + radius + 1;
                    if (addX >= w) addX = w - 1;
                    int remX = x - radius;
                    if (remX < 0) remX = 0;
                    int addIdx = (row + addX) * 4;
                    int remIdx = (row + remX) * 4;
                    b += src[addIdx] - src[remIdx];
                    g += src[addIdx + 1] - src[remIdx + 1];
                    r += src[addIdx + 2] - src[remIdx + 2];
                }
            }

            for (int x = 0; x < w; x++)
            {
                int firstIdx = x * 4;
                int b = tmp[firstIdx] * (radius + 1);
                int g = tmp[firstIdx + 1] * (radius + 1);
                int r = tmp[firstIdx + 2] * (radius + 1);
                for (int k = 1; k <= radius; k++)
                {
                    int sy = k < h ? k : (h - 1);
                    int idx = (sy * w + x) * 4;
                    b += tmp[idx];
                    g += tmp[idx + 1];
                    r += tmp[idx + 2];
                }
                for (int y = 0; y < h; y++)
                {
                    int o = (y * w + x) * 4;
                    dst[o] = (byte)(b / span);
                    dst[o + 1] = (byte)(g / span);
                    dst[o + 2] = (byte)(r / span);
                    dst[o + 3] = 255;

                    int addY = y + radius + 1;
                    if (addY >= h) addY = h - 1;
                    int remY = y - radius;
                    if (remY < 0) remY = 0;
                    int addIdx = (addY * w + x) * 4;
                    int remIdx = (remY * w + x) * 4;
                    b += tmp[addIdx] - tmp[remIdx];
                    g += tmp[addIdx + 1] - tmp[remIdx + 1];
                    r += tmp[addIdx + 2] - tmp[remIdx + 2];
                }
            }
        }

        internal static void ComputeLensSampleUv(double u, double v, double strength, out double su, out double sv, out double chromaShift)
        {
            double dx = u * 2.0 - 1.0;
            double dy = v * 2.0 - 1.0;
            double edgeDist = Math.Max(Math.Abs(dx), Math.Abs(dy));
            double rimFactor = edgeDist > 0.62 ? ((edgeDist - 0.62) / 0.38) : 0.0;
            double bend = rimFactor * rimFactor * strength;
            su = u - dx * bend * 0.24;
            sv = v - dy * bend * 0.24;
            chromaShift = rimFactor * rimFactor * strength * 0.032;
        }

        /// <summary>
        /// Backwards-compatible entry point now backed by the full 1:1 Snell's Law optical engine.
        /// </summary>
        public static BitmapSource RenderRefractedPatch(WpfRect windowDip, WpfRect screenDip, double lensStrength)
        {
            if (screenDip.Width <= 10 || screenDip.Height <= 10 || windowDip.Width < 16 || windowDip.Height < 16)
                return null;
            double dpiX = 1.0, dpiY = 1.0;
            try
            {
                var m = Win32Desktop.GetFastScreenMetrics();
                if (m.DpiScaleX > 0.5) dpiX = m.DpiScaleX;
                if (m.DpiScaleY > 0.5) dpiY = m.DpiScaleY;
            }
            catch (Exception diagEx) { DiagLog.Swallow("LiquidGlassChrome.RenderRefractedPatch", diagEx); }
            int px = (int)Math.Round(windowDip.Left * dpiX);
            int py = (int)Math.Round(windowDip.Top * dpiY);
            int pw = Math.Max(24, (int)Math.Round(windowDip.Width * dpiX));
            int ph = Math.Max(24, (int)Math.Round(windowDip.Height * dpiY));
            double rad = Math.Min(22.0 * dpiX, Math.Min(pw, ph) * 0.45);
            return RenderLiquidGlassFromDesktopWallpaper(px, py, pw, ph, rad, 2, false, 0, 0, 0, 0);
        }
    }
}
