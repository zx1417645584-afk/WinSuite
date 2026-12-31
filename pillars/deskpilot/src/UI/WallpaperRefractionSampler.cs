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
    /// <summary>
    /// 1:1 Apple/Lume Zero-WGC Optical Liquid Glass Processor:
    /// - Clean desktop wallpaper capture (live WorkerW PrintWindow for Wallpaper Engine / DeskPilot OpenGL + Windows static wallpaper)
    /// - Exact Convex Squircle SDF + Snell's Law refraction (nR=1.43 / nG=1.52 / nB=1.65)
    /// - Crisp unblurred edge source + ultra-light 3-pass O(1) Gaussian frost core
    /// - Integrated 26px floating ambient drop shadow + single razor-sharp anisotropic liquid-mercury specular rim
    /// - Strict PixelFormats.Pbgra32 premultiplied output (ZERO dark alpha-halo artifacts!)
    /// </summary>
    public static partial class WallpaperRefractionSampler
    {
        [StructLayout(LayoutKind.Sequential)]
        private struct RECT
        {
            public int Left;
            public int Top;
            public int Right;
            public int Bottom;
        }

        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        private static extern IntPtr FindWindowEx(IntPtr hwndParent, IntPtr hwndChildAfter, string lpszClass, string lpszWindow);

        [DllImport("user32.dll")]
        private static extern bool IsWindowVisible(IntPtr hWnd);

        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        private static extern int GetClassName(IntPtr hWnd, StringBuilder lpClassName, int nMaxCount);

        [DllImport("user32.dll")]
        private static extern bool GetWindowRect(IntPtr hWnd, out RECT lpRect);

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
        private static extern bool DeleteObject(IntPtr hObject);

        [DllImport("gdi32.dll")]
        private static extern bool BitBlt(
            IntPtr hdcDest, int xDest, int yDest, int width, int height,
            IntPtr hdcSrc, int xSrc, int ySrc, uint rop);

        [StructLayout(LayoutKind.Sequential)]
        private struct BITMAPINFOHEADER_SAMPLER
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
        private struct BITMAPINFO_SAMPLER
        {
            public BITMAPINFOHEADER_SAMPLER bmiHeader;
            public uint bmiColors0;
        }

        [DllImport("gdi32.dll")]
        private static extern IntPtr CreateDIBSection(IntPtr hdc, ref BITMAPINFO_SAMPLER pbmi, uint usage, out IntPtr ppvBits, IntPtr hSection, uint offset);

        public static void ClearCache()
        {
            NativeGlassInterop.ReleaseCapturePipeline();
        }

        /// <summary>
        /// Renders 1:1 optical liquid glass behind a desktop-layer element using clean live WorkerW wallpaper
        /// or full-res Windows static wallpaper (completely immune to foreground app windows!).
        /// </summary>
        public static BitmapSource RenderLiquidGlassFromDesktopWallpaper(
            int cardPxX,
            int cardPxY,
            int cardPxW,
            int cardPxH,
            double cornerRadiusPx,
            int frostRadius = 2,
            bool isPopupSurface = false,
            int shadowPadL = 0,
            int shadowPadT = 0,
            int shadowPadR = 0,
            int shadowPadB = 0,
            string skin = "liquid")
        {
            if (cardPxW < 16 || cardPxH < 16) return null;
            const int pad = 34;

            int srcW = cardPxW + pad * 2;
            int srcH = cardPxH + pad * 2;
            byte[] patch;
            if (!TryExtractDesktopWallpaperPatch(cardPxX - pad, cardPxY - pad, srcW, srcH, out patch))
                return null;

            return RenderFromPaddedBytes(
                patch, srcW, srcH, pad, cardPxW, cardPxH, cornerRadiusPx, frostRadius, isPopupSurface,
                shadowPadL, shadowPadT, shadowPadR, shadowPadB, skin);
        }

        /// <summary>
        /// Renders 1:1 optical liquid glass behind a topmost popup by capturing live screen pixels BEFORE Show()
        /// via pure Win32 BitBlt + DIBSection (ZERO System.Drawing / gdiplus.dll).
        /// </summary>
        public static BitmapSource RenderLiquidGlassFromScreen(
            int cardPxX,
            int cardPxY,
            int cardPxW,
            int cardPxH,
            double cornerRadiusPx,
            int frostRadius = 6,
            bool isPopupSurface = true,
            int shadowPadL = 0,
            int shadowPadT = 0,
            int shadowPadR = 0,
            int shadowPadB = 0,
            string skin = "liquid")
        {
            if (cardPxW < 16 || cardPxH < 16) return null;
            const int pad = 34;
            int capX = cardPxX - pad;
            int capY = cardPxY - pad;
            int capW = cardPxW + pad * 2;
            int capH = cardPxH + pad * 2;

            IntPtr screenDc = GetDC(IntPtr.Zero);
            IntPtr memDc = IntPtr.Zero;
            IntPtr hBmp = IntPtr.Zero;
            IntPtr oldBmp = IntPtr.Zero;
            try
            {
                memDc = CreateCompatibleDC(screenDc);
                if (memDc == IntPtr.Zero) return null;

                var bmi = new BITMAPINFO_SAMPLER
                {
                    bmiHeader = new BITMAPINFOHEADER_SAMPLER
                    {
                        biSize = (uint)Marshal.SizeOf(typeof(BITMAPINFOHEADER_SAMPLER)),
                        biWidth = capW,
                        biHeight = -capH,
                        biPlanes = 1,
                        biBitCount = 32,
                        biCompression = 0
                    }
                };
                IntPtr pBits;
                hBmp = CreateDIBSection(memDc, ref bmi, 0, out pBits, IntPtr.Zero, 0);
                if (hBmp == IntPtr.Zero || pBits == IntPtr.Zero) return null;

                oldBmp = SelectObject(memDc, hBmp);
                if (!BitBlt(memDc, 0, 0, capW, capH, screenDc, capX, capY, 0x00CC0020u))
                    return null;

                int totalBytes = capW * capH * 4;
                byte[] srcRaw = new byte[totalBytes];
                Marshal.Copy(pBits, srcRaw, 0, totalBytes);
                for (int i = 3; i < srcRaw.Length; i += 4) srcRaw[i] = 255;

                return RenderFromPaddedBytes(
                    srcRaw, capW, capH, pad, cardPxW, cardPxH, cornerRadiusPx, frostRadius, isPopupSurface,
                    shadowPadL, shadowPadT, shadowPadR, shadowPadB, skin);
            }
            finally
            {
                if (memDc != IntPtr.Zero && oldBmp != IntPtr.Zero) SelectObject(memDc, oldBmp);
                if (hBmp != IntPtr.Zero) DeleteObject(hBmp);
                if (memDc != IntPtr.Zero) DeleteDC(memDc);
                if (screenDc != IntPtr.Zero) ReleaseDC(IntPtr.Zero, screenDc);
            }
        }

        /// <summary>
        /// Renders a 1:1 circular optical liquid glass lens from live screen (for RadialMenuWindow before Show()).
        /// </summary>
        public static BitmapSource RenderCircularLiquidGlassFromScreen(int leftPx, int topPx, int diameterPx, int shadowPadPx, string skin = "liquid")
        {
            if (diameterPx < 48) return null;
            return RenderLiquidGlassFromScreen(
                leftPx, topPx, diameterPx, diameterPx,
                diameterPx * 0.5, 5, true,
                shadowPadPx, shadowPadPx, shadowPadPx, shadowPadPx, skin);
        }

        public static BitmapSource ApplyLiquidGlassRefraction(Bitmap sourceBmp, int targetW, int targetH, double cornerRadiusPx, int frostRadius = 2)
        {
            return ApplyLiquidGlassRefractionPadded(sourceBmp, targetW, targetH, 0, cornerRadiusPx, frostRadius, false, 0, 0, 0, 0, "liquid");
        }

        public static BitmapSource ApplyLiquidGlassRefractionPadded(
            Bitmap paddedBmp,
            int innerW,
            int innerH,
            int padPx,
            double cornerRadiusPx,
            int frostRadius = 2,
            bool isPopupSurface = false,
            int shadowPadL = 0,
            int shadowPadT = 0,
            int shadowPadR = 0,
            int shadowPadB = 0,
            string skin = "liquid")
        {
            if (paddedBmp == null || paddedBmp.Width < 16 || paddedBmp.Height < 16 || innerW < 16 || innerH < 16) return null;

            int srcW = paddedBmp.Width;
            int srcH = paddedBmp.Height;
            byte[] srcRaw = new byte[srcW * srcH * 4];
            BitmapData bd = paddedBmp.LockBits(new Rectangle(0, 0, srcW, srcH), ImageLockMode.ReadOnly, System.Drawing.Imaging.PixelFormat.Format32bppArgb);
            try
            {
                int stride = bd.Stride;
                int rowBytes = srcW * 4;
                if (stride == rowBytes)
                {
                    Marshal.Copy(bd.Scan0, srcRaw, 0, srcRaw.Length);
                }
                else
                {
                    for (int y = 0; y < srcH; y++)
                        Marshal.Copy(new IntPtr(bd.Scan0.ToInt64() + y * stride), srcRaw, y * rowBytes, rowBytes);
                }
            }
            finally
            {
                paddedBmp.UnlockBits(bd);
            }

            return RenderFromPaddedBytes(
                srcRaw, srcW, srcH, padPx, innerW, innerH, cornerRadiusPx, frostRadius, isPopupSurface,
                shadowPadL, shadowPadT, shadowPadR, shadowPadB, skin);
        }

        private static BitmapSource RenderFromPaddedBytes(
            byte[] srcRaw,
            int srcW,
            int srcH,
            int padPx,
            int innerW,
            int innerH,
            double cornerRadiusPx,
            int frostRadius,
            bool isPopupSurface,
            int shadowPadL,
            int shadowPadT,
            int shadowPadR,
            int shadowPadB,
            string skin)
        {
            // Keep 1:1 native pixels up to 840px so specular rim & Snell bevel stay 100% razor-sharp!
            double scale = 1.0;
            int maxDim = Math.Max(innerW, innerH);
            if (maxDim > 840) scale = 840.0 / maxDim;

            int outCardW = Math.Max(28, (int)Math.Round(innerW * scale));
            int outCardH = Math.Max(20, (int)Math.Round(innerH * scale));
            int outPad = Math.Max(0, (int)Math.Round(padPx * scale));
            int scaledSrcW = outCardW + outPad * 2;
            int scaledSrcH = outCardH + outPad * 2;

            byte[] edgeSrc = (scaledSrcW != srcW || scaledSrcH != srcH)
                ? ResizeBgraBilinear(srcRaw, srcW, srcH, scaledSrcW, scaledSrcH)
                : srcRaw;

            int scaledFrost = frostRadius <= 0 ? 0 : Math.Max(1, (int)Math.Round(frostRadius * scale));
            byte[] bodySrc = scaledFrost <= 0 ? edgeSrc : GaussianBlur3PassBgra(edgeSrc, scaledSrcW, scaledSrcH, scaledFrost);

            int sL = Math.Max(0, (int)Math.Round(shadowPadL * scale));
            int sT = Math.Max(0, (int)Math.Round(shadowPadT * scale));
            int sR = Math.Max(0, (int)Math.Round(shadowPadR * scale));
            int sB = Math.Max(0, (int)Math.Round(shadowPadB * scale));

            double radScaled = Math.Max(6.0, Math.Min(Math.Min(outCardW, outCardH) * 0.495, cornerRadiusPx * scale));
            int finalW = outCardW + sL + sR;
            int finalH = outCardH + sT + sB;

            byte[] refracted = RenderRoundedSdfGlassWithShadow(
                bodySrc, edgeSrc, scaledSrcW, scaledSrcH, outPad,
                outCardW, outCardH, sL, sT, finalW, finalH, radScaled, isPopupSurface, skin);

            // CRITICAL: Premultiplied Pbgra32 eliminates double-premultiplication dark halo around rounded rims!
            var bmp = BitmapSource.Create(finalW, finalH, 96, 96, PixelFormats.Pbgra32, null, refracted, finalW * 4);
            bmp.Freeze();
            return bmp;
        }

        private static byte[] RenderRoundedSdfGlassWithShadow(
            byte[] bodySrc,
            byte[] edgeSrc,
            int srcW,
            int srcH,
            int pad,
            int cardW,
            int cardH,
            int sL,
            int sT,
            int outW,
            int outH,
            double r,
            bool isPopupSurface,
            string skin)
        {
            string normSkin = LiquidGlassChrome.NormalizeSkin(skin);
            byte[] dst = new byte[outW * outH * 4];
            if (NativeGlassInterop.TryRenderRefraction(
                    bodySrc, edgeSrc, srcW, srcH, pad, cardW, cardH, sL, sT, outW, outH, r, isPopupSurface, normSkin, dst))
            {
                return dst;
            }

            bool isObsidian = normSkin == "obsidian";
            bool isAurora = normSkin == "aurora";
            bool isCrystal = normSkin == "crystal";

            bool renderShadow = (sL > 0 || sT > 0 || outW > cardW || outH > cardH);

            double halfW = cardW * 0.5;
            double halfH = cardH * 0.5;
            double bx = Math.Max(0.5, halfW - r);
            double by = Math.Max(0.5, halfH - r);
            // Wide, organic C2-continuous optical shoulder (eliminates the artificial 24px ribbon seam!)
            double bezelWidth = Math.Max(26.0, Math.Min(isPopupSurface ? 54.0 : 36.0, Math.Min(halfW, halfH) * 0.44));
            double maxDisp = isCrystal ? 24.0 : (isPopupSurface ? 22.0 : 19.0);
            double srcCx = pad + halfW;
            double srcCy = pad + halfH;
            double maxShadowAlpha = isObsidian ? 0.42 : (isPopupSurface ? 0.34 : 0.28);

            for (int oyPx = 0; oyPx < outH; oyPx++)
            {
                double cardY = oyPx - sT;
                double py = (cardY + 0.5) - halfH;
                double ay = Math.Abs(py);
                double qy = ay - by;

                // Shadow offset (+8px down) matching LiquidGlassPreview.cs 1:1
                double spy = (cardY + 0.5) - (halfH + 8.0);
                double sqy = Math.Abs(spy) - by;

                for (int oxPx = 0; oxPx < outW; oxPx++)
                {
                    double cardX = oxPx - sL;
                    double px = (cardX + 0.5) - halfW;
                    double ax = Math.Abs(px);
                    double qx = ax - bx;

                    double ox = qx > 0.0 ? qx : 0.0;
                    double oy = qy > 0.0 ? qy : 0.0;
                    double outDist = Math.Sqrt(ox * ox + oy * oy);
                    double inDist = Math.Min(Math.Max(qx, qy), 0.0);
                    double sdf = outDist + inDist - r;

                    int o = (oyPx * outW + oxPx) * 4;

                    // 1. Soft floating ambient drop shadow outside the crystal (premultiplied black in Pbgra32)
                    if (sdf > 0.75)
                    {
                        if (renderShadow)
                        {
                            double sqx = ax - bx;
                            double sox = sqx > 0.0 ? sqx : 0.0;
                            double soy = sqy > 0.0 ? sqy : 0.0;
                            double sSdf = Math.Sqrt(sox * sox + soy * soy) + Math.Min(Math.Max(sqx, sqy), 0.0) - r;
                            if (sSdf < 26.0)
                            {
                                double st = Math.Max(0.0, sSdf) / 26.0;
                                double shAlpha = (1.0 - st) * (1.0 - st) * maxShadowAlpha;
                                // Fade smoothly to 0 near outer gutter edge so shadow NEVER clips hard
                                double edgeGuard = 1.0;
                                if (oxPx < 4) edgeGuard = Math.Min(edgeGuard, oxPx / 4.0);
                                if (oyPx < 4) edgeGuard = Math.Min(edgeGuard, oyPx / 4.0);
                                if (oxPx > outW - 5) edgeGuard = Math.Min(edgeGuard, (outW - 1 - oxPx) / 4.0);
                                if (oyPx > outH - 5) edgeGuard = Math.Min(edgeGuard, (outH - 1 - oyPx) / 4.0);
                                shAlpha *= Math.Max(0.0, edgeGuard);
                                dst[o] = 0;
                                dst[o + 1] = 0;
                                dst[o + 2] = 0;
                                dst[o + 3] = ClampByte(shAlpha * 255.0);
                            }
                        }
                        continue;
                    }

                    double cov = Math.Max(0.0, Math.Min(1.0, 0.75 - sdf));
                    double distFromEdge = Math.Max(0.0, -sdf);

                    double nx, ny;
                    ComputeSdfNormal(px, py, qx, qy, ox, oy, outDist, out nx, out ny);

                    // Unified base lens coordinate EVERYWHERE (eliminates the old 5.7px coordinate jump at bezelWidth!)
                    double baseX = srcCx + px * 0.988;
                    double baseY = srcCy + py * 0.988;

                    double rVal, gVal, bVal;

                    if (distFromEdge < bezelWidth)
                    {
                        double d = Math.Max(0.0, Math.Min(1.0, distFromEdge / bezelWidth));
                        double om = 1.0 - d;
                        double om2 = om * om;
                        double om3 = om2 * om;

                        // C2-smooth convex lens displacement: strong optical lip at edge, tapering with ZERO derivative to 0 at bezelWidth!
                        double bend = om3 * (1.0 + 0.65 * d);
                        double dispG = maxDisp * bend;
                        double dispR = dispG * 0.84;
                        double dispB = dispG * 1.18;

                        double exR = baseX - nx * dispR, eyR = baseY - ny * dispR;
                        double exG = baseX - nx * dispG, eyG = baseY - ny * dispG;
                        double exB = baseX - nx * dispB, eyB = baseY - ny * dispB;

                        double cR = SampleBilinearPx(bodySrc, srcW, srcH, exR, eyR, 2);
                        double cG = SampleBilinearPx(bodySrc, srcW, srcH, exG, eyG, 1);
                        double cB = SampleBilinearPx(bodySrc, srcW, srcH, exB, eyB, 0);

                        double eR = SampleBilinearPx(edgeSrc, srcW, srcH, exR, eyR, 2);
                        double eG = SampleBilinearPx(edgeSrc, srcW, srcH, exG, eyG, 1);
                        double eB = SampleBilinearPx(edgeSrc, srcW, srcH, exB, eyB, 0);

                        // C2 continuous crisp-to-creamy frost blend across the entire optical shoulder (ZERO step seam!)
                        double crispWeight = isCrystal ? (0.45 + 0.50 * om2) : (0.86 * om2);
                        rVal = cR + (eR - cR) * crispWeight;
                        gVal = cG + (eG - cG) * crispWeight;
                        bVal = cB + (eB - cB) * crispWeight;

                        // Delicate internal total-reflection meniscus (subtle 3D thickness, zero dark outline)
                        double mBand = (distFromEdge - 2.4) / 2.2;
                        double darkMeniscus = Math.Exp(-mBand * mBand) * 9.0;
                        rVal -= darkMeniscus;
                        gVal -= darkMeniscus;
                        bVal -= darkMeniscus;

                        // Wide creamy Fresnel caustic light tapering smoothly across the full 54px glass shoulder
                        double keyDot = Math.Max(0.0, -(nx * 0.7071 + ny * 0.7071));
                        double bounceDot = Math.Max(0.0, (nx * 0.7071 + ny * 0.7071));
                        double innerGlow = om2 * (keyDot * 0.48 + bounceDot * 0.34 + 0.24) * 28.0;
                        rVal += innerGlow;
                        gVal += innerGlow * 1.02;
                        bVal += innerGlow * 1.05;
                    }
                    else
                    {
                        rVal = SampleBilinearPx(bodySrc, srcW, srcH, baseX, baseY, 2);
                        gVal = SampleBilinearPx(bodySrc, srcW, srcH, baseX, baseY, 1);
                        bVal = SampleBilinearPx(bodySrc, srcW, srcH, baseX, baseY, 0);
                    }

                    // Optical crystal vibrancy & unified luminous glass slab grading (liquid / obsidian / aurora / crystal)
                    double luma = 0.299 * rVal + 0.587 * gVal + 0.114 * bVal;
                    double sat = isObsidian ? 1.10 : (isAurora ? 1.32 : 1.24);
                    rVal = luma + (rVal - luma) * sat;
                    gVal = luma + (gVal - luma) * sat;
                    bVal = luma + (bVal - luma) * sat;

                    double topFade = Math.Max(0.0, 1.0 - (cardY / Math.Max(1.0, cardH * 0.58)));
                    double sheen = topFade * topFade * 17.0;
                    if (isObsidian)
                    {
                        rVal = rVal * 0.46 + 11.0 + sheen * 0.45;
                        gVal = gVal * 0.48 + 13.0 + sheen * 0.45;
                        bVal = bVal * 0.52 + 17.0 + sheen * 0.55;
                    }
                    else if (isAurora)
                    {
                        double diagT = Math.Max(0.0, Math.Min(1.0, (cardX / Math.Max(1.0, cardW) + cardY / Math.Max(1.0, cardH)) * 0.5));
                        double aurR = 12.0 + diagT * 22.0;
                        double aurG = 20.0 + (1.0 - diagT) * 14.0;
                        double aurB = 32.0 + 12.0;
                        double mul = isPopupSurface ? 0.88 : 0.96;
                        rVal = rVal * mul + aurR + sheen * 0.75;
                        gVal = gVal * mul + aurG + sheen * 0.75;
                        bVal = bVal * (mul + 0.04) + aurB + sheen * 0.90;
                    }
                    else if (isPopupSurface)
                    {
                        rVal = rVal * 0.90 + 16.0 + sheen * 0.75;
                        gVal = gVal * 0.91 + 18.0 + sheen * 0.75;
                        bVal = bVal * 0.94 + 22.0 + sheen * 0.85;
                    }
                    else
                    {
                        rVal = rVal * 1.00 + 12.0 + sheen;
                        gVal = gVal * 1.00 + 13.0 + sheen;
                        bVal = bVal * 1.02 + 16.0 + sheen;
                    }

                    // Single razor-sharp anisotropic liquid-mercury specular rim (ZERO double wireframe!)
                    if (distFromEdge < 2.4)
                    {
                        double rimFalloff = Math.Exp(-Math.Pow(distFromEdge / 1.15, 2.0));
                        double keyArc = Math.Max(0.0, -(nx * 0.72 + ny * 0.69));
                        double oppArc = Math.Max(0.0, (nx * 0.72 + ny * 0.69));
                        double topGlint = Math.Max(0.0, -ny);
                        double rimGain = isObsidian ? 0.72 : 1.0;
                        double rimIntensity = rimFalloff * rimGain * (Math.Pow(keyArc, 2.2) * 215.0 + Math.Pow(oppArc, 2.4) * 145.0 + topGlint * 32.0 + 36.0);
                        if (isAurora)
                        {
                            rVal += rimIntensity * (0.85 + 0.35 * oppArc);
                            gVal += rimIntensity * (0.98 + 0.12 * keyArc);
                            bVal += rimIntensity * 1.18;
                        }
                        else
                        {
                            rVal += rimIntensity;
                            gVal += rimIntensity * 1.01;
                            bVal += rimIntensity * 1.04;
                        }
                    }

                    if (cov >= 0.999)
                    {
                        dst[o] = ClampByte(bVal);
                        dst[o + 1] = ClampByte(gVal);
                        dst[o + 2] = ClampByte(rVal);
                        dst[o + 3] = 255;
                    }
                    else
                    {
                        // Blend antialiased outer edge cleanly over underlying shadow alpha in premultiplied Pbgra32
                        double shUnder = 0.0;
                        if (renderShadow)
                        {
                            double sqx = ax - bx;
                            double sox = sqx > 0.0 ? sqx : 0.0;
                            double soy = sqy > 0.0 ? sqy : 0.0;
                            double sSdf = Math.Sqrt(sox * sox + soy * soy) + Math.Min(Math.Max(sqx, sqy), 0.0) - r;
                            if (sSdf < 26.0)
                            {
                                double st = Math.Max(0.0, sSdf) / 26.0;
                                shUnder = (1.0 - st) * (1.0 - st) * maxShadowAlpha;
                            }
                        }
                        double outA = cov + shUnder * (1.0 - cov);
                        dst[o] = ClampByte(bVal * cov);
                        dst[o + 1] = ClampByte(gVal * cov);
                        dst[o + 2] = ClampByte(rVal * cov);
                        dst[o + 3] = ClampByte(outA * 255.0);
                    }
                }
            }
            return dst;
        }

        private static void ComputeSdfNormal(double px, double py, double qx, double qy, double ox, double oy, double outDist, out double nx, out double ny)
        {
            if (qx > 0.0 || qy > 0.0)
            {
                double len = outDist > 1e-4 ? outDist : 1.0;
                nx = (px >= 0 ? ox : -ox) / len;
                ny = (py >= 0 ? oy : -oy) / len;
            }
            else if (qx > qy)
            {
                nx = px >= 0 ? 1.0 : -1.0;
                ny = 0.0;
            }
            else
            {
                nx = 0.0;
                ny = py >= 0 ? 1.0 : -1.0;
            }
        }

    }
}