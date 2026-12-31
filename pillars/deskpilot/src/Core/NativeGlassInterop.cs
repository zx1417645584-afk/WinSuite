using System;
using System.IO;
using System.Runtime.InteropServices;
using System.Windows;
using System.Windows.Media.Imaging;

namespace DeskPilot
{
    /// <summary>
    /// .NET 8 source-generated [LibraryImport] bridge to DeskPilot.NativeGlass.dll (C++20 static-CRT).
    /// Provides multi-threaded native C++ optical Liquid Glass refraction/blur/resize kernels +
    /// Direct3D 11 / DirectComposition GPU surface host & Windows 11 DWM SystemBackdrop,
    /// with seamless fallback to managed C# paths when the native DLL is absent.
    /// </summary>
    public static unsafe partial class NativeGlassInterop
    {
        private const string DllName = "DeskPilot.NativeGlass.dll";
        private const uint ExpectedAbiMajor = 0x00010000u;

        public const uint CapSimdKernel = 0x01u;
        public const uint CapD3D11 = 0x02u;
        public const uint CapDirectComposition = 0x04u;
        public const uint CapWin11DwmBackdrop = 0x08u;
        public const uint CapWgcBorderless = 0x10u;

        [StructLayout(LayoutKind.Sequential, Pack = 4)]
        public struct DpWallpaperCaptureRequest
        {
            public IntPtr TargetHwnd;
            public int MaxWidth;
            public int MaxHeight;
            public int BlurRadius;
            public ulong LastSignature;
            public int PreferWgc;
            public int UseNativeSharedFrame;
        }

        [StructLayout(LayoutKind.Sequential, Pack = 4)]
        public struct DpWallpaperCaptureResult
        {
            public int Status;     // 0=fail/black, 1=updated, 2=unchanged (dirty skip)
            public int SourcePath; // 1=NativeEngineShared, 2=D3D11+WGC, 3=PrintWindow+DIB, 4=StaticWIC
            public int OriginX;
            public int OriginY;
            public int CoverageW;
            public int CoverageH;
            public int CrispW;
            public int CrispH;
            public int BlurW;
            public int BlurH;
            public ulong Signature;
        }

        [StructLayout(LayoutKind.Sequential, Pack = 4)]
        public struct DpGlassRenderParams
        {
            public int SrcW;
            public int SrcH;
            public int Pad;
            public int CardW;
            public int CardH;
            public int SL;
            public int ST;
            public int OutW;
            public int OutH;
            public float CornerRadius;
            public int IsPopupSurface;
            public int SkinCode;
        }

        [StructLayout(LayoutKind.Sequential, Pack = 4)]
        public struct DpZoneRenderSpec
        {
            public int FrameLeftPx;
            public int FrameTopPx;
            public int FrameWidthPx;
            public int FrameHeightPx;
            public int HeaderHeightPx;
            public int HeaderAtBottom;
            public int ItemCount;
            public int SkinCode;
            public uint AccentArgb;
            public float DpiScaleX;
            public float DpiScaleY;
            public int HasWallpaperTex;
        }

        [LibraryImport(DllName)]
        private static partial uint dp_glass_get_version();

        [LibraryImport(DllName)]
        private static partial uint dp_glass_get_capabilities();

        [LibraryImport(DllName)]
        private static partial uint dp_glass_probe_wgc_borderless();

        [LibraryImport(DllName)]
        private static partial int dp_glass_resize_bgra(byte* src, int srcW, int srcH, byte* dst, int dstW, int dstH);

        [LibraryImport(DllName)]
        private static partial int dp_glass_blur_bgra_3pass(byte* src, byte* dst, int width, int height, int radius);

        [LibraryImport(DllName)]
        private static partial int dp_glass_render_refraction(ref DpGlassRenderParams p, byte* bodySrc, byte* edgeSrc, byte* outPbgra);

        [LibraryImport(DllName)]
        private static partial int dp_glass_apply_dwm_backdrop(IntPtr hwnd, int backdropType, int cornerPref, int darkMode, uint legacyAbgrTint);

        [LibraryImport(DllName)]
        private static partial IntPtr dp_glass_dcomp_create_host(IntPtr hwnd);

        [LibraryImport(DllName)]
        private static partial int dp_glass_dcomp_present_pbgra(IntPtr hostHandle, byte* pbgra, int width, int height, float cornerRadiusPx);

        [LibraryImport(DllName)]
        private static partial void dp_glass_dcomp_destroy_host(IntPtr hostHandle);

        [LibraryImport(DllName)]
        private static partial int dp_glass_submit_native_frame(
            byte* bgra, int width, int height,
            int originX, int originY, int coverageW, int coverageH, int bottomUp);

        [LibraryImport(DllName)]
        private static partial int dp_glass_capture_wallpaper_frame(
            ref DpWallpaperCaptureRequest req,
            out DpWallpaperCaptureResult outRes);

        [LibraryImport(DllName, StringMarshalling = StringMarshalling.Utf16)]
        private static partial int dp_glass_load_static_wallpaper_frame(
            string filePath,
            int targetScreenW, int targetScreenH,
            int maxWidth, int maxHeight,
            int blurRadius, int allowDark,
            out DpWallpaperCaptureResult outRes);

        [LibraryImport(DllName)]
        private static partial int dp_glass_copy_captured_frame(
            byte* outCrispBgra, int crispStride, int crispBytes,
            byte* outBlurBgra, int blurStride, int blurBytes);

        [LibraryImport(DllName)]
        private static partial int dp_glass_extract_patch_from_pipeline(
            int reqLeftPx, int reqTopPx, int reqWidthPx, int reqHeightPx,
            byte* outBgra, int outBytes);

        [LibraryImport(DllName)]
        private static partial void dp_glass_release_capture_pipeline();

        [LibraryImport(DllName)]
        private static partial int dp_glass_has_pipeline_frame();

        [LibraryImport(DllName)]
        private static partial void dp_glass_trim_graphics();

        [LibraryImport(DllName)]
        private static partial IntPtr dp_glass_zone_create_host();

        [LibraryImport(DllName)]
        private static partial IntPtr dp_glass_zone_get_hwnd(IntPtr hostHandle);

        [LibraryImport(DllName, StringMarshalling = StringMarshalling.Utf16)]
        private static partial int dp_glass_zone_update(
            IntPtr hostHandle,
            ref DpZoneRenderSpec spec,
            string titleUtf16);

        [LibraryImport(DllName)]
        private static partial int dp_glass_zone_update_position(
            IntPtr hostHandle,
            int frameLeftPx,
            int frameTopPx,
            int refreshGlass);

        [LibraryImport(DllName)]
        private static partial int dp_glass_zone_has_glass_body(IntPtr hostHandle);

        [LibraryImport(DllName)]
        private static partial int dp_glass_zone_set_visible(
            IntPtr hostHandle,
            int visible);

        [LibraryImport(DllName)]
        private static partial void dp_glass_zone_destroy_host(IntPtr hostHandle);

        private static readonly Lazy<bool> _available = new Lazy<bool>(ProbeNativeGlass);

        public static bool IsAvailable => _available.Value;
        public static uint AbiVersion => IsAvailable ? dp_glass_get_version() : 0u;
        public static uint Capabilities => IsAvailable ? dp_glass_get_capabilities() : 0u;
        public static bool IsWgcBorderlessSupported => IsAvailable && dp_glass_probe_wgc_borderless() != 0;
        public static bool IsZoneDCompSupported => IsAvailable && (Capabilities & CapDirectComposition) != 0;

        private static bool ProbeNativeGlass()
        {
            try
            {
                string dllPath = Path.Combine(AppContext.BaseDirectory, DllName);
                if (!File.Exists(dllPath) && !File.Exists(DllName)) return false;
                uint ver = dp_glass_get_version();
                return (ver & 0xFFFF0000u) == ExpectedAbiMajor;
            }
            catch
            {
                return false;
            }
        }

        public static int EncodeSkinCode(string normalizedSkin)
        {
            if (string.Equals(normalizedSkin, "obsidian", StringComparison.OrdinalIgnoreCase)) return 1;
            if (string.Equals(normalizedSkin, "aurora", StringComparison.OrdinalIgnoreCase)) return 2;
            if (string.Equals(normalizedSkin, "crystal", StringComparison.OrdinalIgnoreCase)) return 3;
            return 0;
        }

        public static int EncodeZoneSkinCode(string style)
        {
            if (string.Equals(style, "obsidian", StringComparison.OrdinalIgnoreCase)) return 1;
            if (string.Equals(style, "aurora", StringComparison.OrdinalIgnoreCase)) return 2;
            if (string.Equals(style, "crystal", StringComparison.OrdinalIgnoreCase)) return 3;
            if (string.Equals(style, "hairline", StringComparison.OrdinalIgnoreCase)) return 4;
            if (string.Equals(style, "frosted", StringComparison.OrdinalIgnoreCase)) return 5;
            if (string.Equals(style, "hud", StringComparison.OrdinalIgnoreCase)) return 6;
            if (string.Equals(style, "minimal", StringComparison.OrdinalIgnoreCase)) return 7;
            return 0;
        }

        public static IntPtr CreateZoneDCompHost()
        {
            if (!IsZoneDCompSupported) return IntPtr.Zero;
            return dp_glass_zone_create_host();
        }

        public static IntPtr GetZoneDCompHwnd(IntPtr hostHandle)
        {
            if (!IsAvailable || hostHandle == IntPtr.Zero) return IntPtr.Zero;
            return dp_glass_zone_get_hwnd(hostHandle);
        }

        public static bool UpdateZoneDCompHost(IntPtr hostHandle, ref DpZoneRenderSpec spec, string title)
        {
            if (!IsAvailable || hostHandle == IntPtr.Zero) return false;
            return dp_glass_zone_update(hostHandle, ref spec, title ?? "") != 0;
        }

        public static bool UpdateZoneDCompPosition(IntPtr hostHandle, int frameLeftPx, int frameTopPx, bool refreshGlass)
        {
            if (!IsAvailable || hostHandle == IntPtr.Zero) return false;
            return dp_glass_zone_update_position(hostHandle, frameLeftPx, frameTopPx, refreshGlass ? 1 : 0) != 0;
        }

        public static bool HasZoneDCompGlassBody(IntPtr hostHandle)
        {
            if (!IsAvailable || hostHandle == IntPtr.Zero) return false;
            return dp_glass_zone_has_glass_body(hostHandle) != 0;
        }

        public static bool SetZoneDCompVisible(IntPtr hostHandle, bool visible)
        {
            if (!IsAvailable || hostHandle == IntPtr.Zero) return false;
            return dp_glass_zone_set_visible(hostHandle, visible ? 1 : 0) != 0;
        }

        public static void DestroyZoneDCompHost(IntPtr hostHandle)
        {
            if (!IsAvailable || hostHandle == IntPtr.Zero) return;
            dp_glass_zone_destroy_host(hostHandle);
        }

        public static bool TryResizeBgra(byte[] src, int srcW, int srcH, byte[] dst, int dstW, int dstH)
        {
            if (!IsAvailable || src == null || dst == null) return false;
            if (src.Length < srcW * srcH * 4 || dst.Length < dstW * dstH * 4) return false;
            fixed (byte* pSrc = src)
            fixed (byte* pDst = dst)
            {
                return dp_glass_resize_bgra(pSrc, srcW, srcH, pDst, dstW, dstH) != 0;
            }
        }

        public static bool TryBlurBgra3Pass(byte[] src, byte[] dst, int width, int height, int radius)
        {
            if (!IsAvailable || src == null || dst == null) return false;
            if (src.Length < width * height * 4 || dst.Length < width * height * 4) return false;
            fixed (byte* pSrc = src)
            fixed (byte* pDst = dst)
            {
                return dp_glass_blur_bgra_3pass(pSrc, pDst, width, height, radius) != 0;
            }
        }

        public static bool TryRenderRefraction(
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
            double cornerRadius,
            bool isPopupSurface,
            string normalizedSkin,
            byte[] outPbgra)
        {
            if (!IsAvailable || bodySrc == null || edgeSrc == null || outPbgra == null) return false;
            if (outPbgra.Length < outW * outH * 4) return false;

            var p = new DpGlassRenderParams
            {
                SrcW = srcW,
                SrcH = srcH,
                Pad = pad,
                CardW = cardW,
                CardH = cardH,
                SL = sL,
                ST = sT,
                OutW = outW,
                OutH = outH,
                CornerRadius = (float)cornerRadius,
                IsPopupSurface = isPopupSurface ? 1 : 0,
                SkinCode = EncodeSkinCode(normalizedSkin)
            };

            fixed (byte* pBody = bodySrc)
            fixed (byte* pEdge = edgeSrc)
            fixed (byte* pOut = outPbgra)
            {
                return dp_glass_render_refraction(ref p, pBody, pEdge, pOut) != 0;
            }
        }

        public static int TryApplyDwmBackdrop(IntPtr hwnd, int backdropType, int cornerPref, int darkMode, uint legacyAbgrTint)
        {
            if (!IsAvailable || hwnd == IntPtr.Zero) return 0;
            return dp_glass_apply_dwm_backdrop(hwnd, backdropType, cornerPref, darkMode, legacyAbgrTint);
        }

        public static IntPtr CreateDirectCompositionHost(IntPtr hwnd)
        {
            if (!IsAvailable || hwnd == IntPtr.Zero) return IntPtr.Zero;
            return dp_glass_dcomp_create_host(hwnd);
        }

        public static bool PresentDirectCompositionPbgra(IntPtr hostHandle, byte[] pbgra, int width, int height, float cornerRadiusPx)
        {
            if (!IsAvailable || hostHandle == IntPtr.Zero || pbgra == null || pbgra.Length < width * height * 4)
                return false;
            fixed (byte* pBuf = pbgra)
            {
                return dp_glass_dcomp_present_pbgra(hostHandle, pBuf, width, height, cornerRadiusPx) != 0;
            }
        }

        public static void DestroyDirectCompositionHost(IntPtr hostHandle)
        {
            if (!IsAvailable || hostHandle == IntPtr.Zero) return;
            dp_glass_dcomp_destroy_host(hostHandle);
        }

        public static bool SubmitNativeFrame(
            IntPtr bgraPtr,
            int width,
            int height,
            int originX,
            int originY,
            int coverageW,
            int coverageH,
            bool bottomUp)
        {
            if (!IsAvailable || bgraPtr == IntPtr.Zero || width < 64 || height < 64) return false;
            return dp_glass_submit_native_frame(
                (byte*)bgraPtr, width, height, originX, originY, coverageW, coverageH, bottomUp ? 1 : 0) != 0;
        }

        public static bool TryCaptureWallpaperFrame(
            IntPtr targetHwnd,
            int maxWidth,
            int maxHeight,
            int blurRadius,
            ulong lastSignature,
            bool preferWgc,
            bool useNativeSharedFrame,
            out DpWallpaperCaptureResult result)
        {
            result = default;
            if (!IsAvailable) return false;
            var req = new DpWallpaperCaptureRequest
            {
                TargetHwnd = targetHwnd,
                MaxWidth = maxWidth,
                MaxHeight = maxHeight,
                BlurRadius = blurRadius,
                LastSignature = lastSignature,
                PreferWgc = preferWgc ? 1 : 0,
                UseNativeSharedFrame = useNativeSharedFrame ? 1 : 0
            };
            return dp_glass_capture_wallpaper_frame(ref req, out result) != 0 && result.Status != 0;
        }

        public static bool TryLoadStaticWallpaperFrame(
            string filePath,
            int targetScreenW,
            int targetScreenH,
            int maxWidth,
            int maxHeight,
            int blurRadius,
            bool allowDark,
            out DpWallpaperCaptureResult result)
        {
            result = default;
            if (!IsAvailable || string.IsNullOrEmpty(filePath)) return false;
            return dp_glass_load_static_wallpaper_frame(
                filePath, targetScreenW, targetScreenH, maxWidth, maxHeight, blurRadius, allowDark ? 1 : 0, out result) != 0
                && result.Status != 0;
        }

        public static bool TryCopyCapturedFrameToWriteableBitmaps(WriteableBitmap crispWb, WriteableBitmap blurWb)
        {
            if (!IsAvailable || crispWb == null) return false;
            bool copied = false;
            crispWb.Lock();
            try
            {
                int crispStride = crispWb.BackBufferStride;
                int crispBytes = crispStride * crispWb.PixelHeight;
                byte* pCrisp = (byte*)crispWb.BackBuffer;

                if (blurWb != null)
                {
                    blurWb.Lock();
                    try
                    {
                        int blurStride = blurWb.BackBufferStride;
                        int blurBytes = blurStride * blurWb.PixelHeight;
                        byte* pBlur = (byte*)blurWb.BackBuffer;
                        copied = dp_glass_copy_captured_frame(pCrisp, crispStride, crispBytes, pBlur, blurStride, blurBytes) != 0;
                        if (copied)
                            blurWb.AddDirtyRect(new Int32Rect(0, 0, blurWb.PixelWidth, blurWb.PixelHeight));
                    }
                    finally
                    {
                        blurWb.Unlock();
                    }
                }
                else
                {
                    copied = dp_glass_copy_captured_frame(pCrisp, crispStride, crispBytes, null, 0, 0) != 0;
                }

                if (copied)
                    crispWb.AddDirtyRect(new Int32Rect(0, 0, crispWb.PixelWidth, crispWb.PixelHeight));
            }
            finally
            {
                crispWb.Unlock();
            }
            return copied;
        }

        public static bool TryExtractPatchFromPipeline(int reqLeftPx, int reqTopPx, int reqWidthPx, int reqHeightPx, byte[] outBgra)
        {
            if (!IsAvailable || outBgra == null || reqWidthPx <= 0 || reqHeightPx <= 0) return false;
            if (outBgra.Length < reqWidthPx * reqHeightPx * 4) return false;
            fixed (byte* pOut = outBgra)
            {
                return dp_glass_extract_patch_from_pipeline(reqLeftPx, reqTopPx, reqWidthPx, reqHeightPx, pOut, outBgra.Length) != 0;
            }
        }

        public static void ReleaseCapturePipeline()
        {
            if (!IsAvailable) return;
            dp_glass_release_capture_pipeline();
        }

        public static bool HasPipelineWallpaperFrame => IsAvailable && dp_glass_has_pipeline_frame() != 0;

        public static void TrimGraphicsMemory()
        {
            if (!IsAvailable) return;
            dp_glass_trim_graphics();
        }
    }
}
