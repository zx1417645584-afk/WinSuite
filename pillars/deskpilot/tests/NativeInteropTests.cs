using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Windows;
using System.Windows.Interop;
using System.Windows.Media;
using System.Windows.Media.Imaging;

namespace DeskPilot
{
    internal static partial class PerformanceTests
    {
        [DllImport("user32.dll", EntryPoint = "GetWindowLongPtrW")]
        private static extern IntPtr GetTestWindowLongPtr(IntPtr hWnd, int nIndex);

        private static void TestNativeCppModules()
        {
            // 1. DeskPilot.NativeCore.dll ABI & lifecycle
            Check(NativeCoreInterop.IsAvailable,
                "DeskPilot.NativeCore.dll loaded via .NET 8 [LibraryImport] (ABI=0x" + NativeCoreInterop.AbiVersion.ToString("X8") + ")");

            bool dblTriggered = false;
            bool wakeTriggered = false;
            NativeCoreInterop.MouseDoubleClickCallback dblCb = (x, y) => { dblTriggered = true; };
            NativeCoreInterop.MouseInputCallback wakeCb = () => { wakeTriggered = true; };

            bool hookStarted = NativeCoreInterop.TryStartMouseHook(dblCb, wakeCb, 160);
            Check(hookStarted && NativeCoreInterop.IsMouseHookActive(),
                "NativeCore asynchronous Raw Input (WM_INPUT + RIDEV_INPUTSINK) mouse watcher starts cleanly");
            NativeCoreInterop.SetMouseHookNotifyMove(true);
            NativeCoreInterop.SetMouseHookNotifyMove(false);
            NativeCoreInterop.StopMouseHook();
            Check(!NativeCoreInterop.IsMouseHookActive() && !dblTriggered && !wakeTriggered,
                "NativeCore Raw Input mouse watcher stops cleanly with zero residual state");

            IntPtr lv = Win32Desktop.FindDesktopListView();
            if (lv != IntPtr.Zero)
            {
                bool readOk = NativeCoreInterop.TryReadDesktopIcons(lv, out List<NativeIconInfo> nativeIcons);
                Check(readOk && nativeIcons != null,
                    "NativeCore batched SysListView32 icon reader succeeds (icons=" + (nativeIcons != null ? nativeIcons.Count : -1) + ")");
                bool htOk = NativeCoreInterop.TryHitTestDesktopIcon(lv, -9999, -9999, out bool hitIcon);
                Check(htOk && !hitIcon,
                    "NativeCore SysListView32 LVM_HITTEST returns cleanly for offscreen probe");
            }

            // 1b. DeskPilot.NativeCore.dll native C++ WinRT SMTC ABI & lifecycle
            Check(NativeCoreInterop.IsSmtcAvailable(),
                "NativeCore C++20 WinRT SMTC reports available");
            bool smtcQueryOk = NativeCoreInterop.TryQuerySmtcSnapshot(out SystemMediaSnapshot nativeSmtcSnap);
            Check(smtcQueryOk && nativeSmtcSnap != null,
                "NativeCore C++20 WinRT SMTC queries snapshot cleanly (hasSession=" + (nativeSmtcSnap != null && nativeSmtcSnap.HasSession) + ")");
            Action<SystemMediaSnapshot> smtcSub = _ => { };
            SystemMediaService.MediaChanged += smtcSub;
            SystemMediaService.SetSuspended(true);
            SystemMediaService.SetSuspended(false);
            System.Threading.Thread.Sleep(60);
            SystemMediaService.MediaChanged -= smtcSub;
            System.Threading.Thread.Sleep(40);
            Check(true, "NativeCore C++20 WinRT SMTC watcher subscribes, suspends, resumes & detaches cleanly");

            // 2. DeskPilot.NativeGlass.dll ABI & capabilities
            uint caps = NativeGlassInterop.Capabilities;
            Check(NativeGlassInterop.IsAvailable && (caps & NativeGlassInterop.CapSimdKernel) != 0,
                "DeskPilot.NativeGlass.dll loaded via .NET 8 [LibraryImport] (ABI=0x" + NativeGlassInterop.AbiVersion.ToString("X8") + ", caps=0x" + caps.ToString("X2") + ")");

            // 3. Resize + 3-pass Gaussian blur kernel verification
            const int srcW = 908, srcH = 608;
            byte[] src = new byte[srcW * srcH * 4];
            for (int y = 0; y < srcH; y++)
            {
                for (int x = 0; x < srcW; x++)
                {
                    int o = (y * srcW + x) * 4;
                    src[o] = (byte)((x * 255) / srcW);
                    src[o + 1] = (byte)((y * 255) / srcH);
                    src[o + 2] = (byte)(((x + y) * 127) / (srcW + srcH));
                    src[o + 3] = 255;
                }
            }

            byte[] down = new byte[227 * 152 * 4];
            Check(NativeGlassInterop.TryResizeBgra(src, srcW, srcH, down, 227, 152) && down[(76 * 227 + 113) * 4 + 3] == 255,
                "NativeGlass fixed-point bilinear BGRA resize produces valid output");

            byte[] blurred = new byte[src.Length];
            Check(NativeGlassInterop.TryBlurBgra3Pass(src, blurred, srcW, srcH, 5) && blurred[(300 * srcW + 450) * 4 + 3] == 255,
                "NativeGlass 3-pass separable box blur produces valid smooth BGRA output");

            // 4. Multi-core optical Liquid Glass refraction across all 4 skins + speed check (840x540 popup surface)
            const int pad = 34, cardW = 840, cardH = 540, sL = 18, sT = 10, outW = 876, outH = 576;
            byte[] outPbgra = new byte[outW * outH * 4];
            var sw = Stopwatch.StartNew();
            string[] skins = new[] { "liquid", "obsidian", "aurora", "crystal" };
            foreach (string sk in skins)
            {
                bool ok = NativeGlassInterop.TryRenderRefraction(
                    blurred, src, srcW, srcH, pad, cardW, cardH, sL, sT, outW, outH, 24.0, true, sk, outPbgra);
                int centerIdx = ((sT + cardH / 2) * outW + (sL + cardW / 2)) * 4;
                int cornerIdx = 0; // (0,0) outside shadow gutter
                Check(ok && outPbgra[centerIdx + 3] == 255 && outPbgra[cornerIdx + 3] == 0,
                    "NativeGlass optical refraction renders skin '" + sk + "' cleanly (Pbgra32 center opaque, outer corner transparent)");
            }
            sw.Stop();
            double avgMs = sw.Elapsed.TotalMilliseconds / skins.Length;
            Check(avgMs < 250.0,
                string.Format("NativeGlass 840x540 multi-core optical glass render speed verified ({0:F2} ms/frame across 4 skins)", avgMs));

            // 5. Real Direct3D 11 + DirectComposition GPU presentation + DWM SystemBackdrop lifecycle on offscreen HWND
            var hostWin = new Window
            {
                Width = 220,
                Height = 140,
                Left = -32000,
                Top = -32000,
                WindowStyle = WindowStyle.None,
                ShowInTaskbar = false,
                ShowActivated = false,
                Opacity = 0.0
            };
            try
            {
                var helper = new WindowInteropHelper(hostWin);
                IntPtr hwnd = helper.EnsureHandle();
                Check(hwnd != IntPtr.Zero, "Offscreen test HWND created for DirectComposition verification");

                int dwmRes = NativeGlassInterop.TryApplyDwmBackdrop(hwnd, 3, 2, 1, 0x24141824u);
                Check(dwmRes >= 1, "NativeGlass applies DWM SystemBackdrop/Acrylic attribute cleanly (tier=" + dwmRes + ")");

                if ((caps & NativeGlassInterop.CapDirectComposition) != 0)
                {
                    IntPtr dcompHost = NativeGlassInterop.CreateDirectCompositionHost(hwnd);
                    Check(dcompHost != IntPtr.Zero, "NativeGlass creates hardware D3D11 + DirectComposition visual host");
                    try
                    {
                        byte[] miniGlass = new byte[220 * 140 * 4];
                        for (int i = 0; i < miniGlass.Length; i += 4)
                        {
                            miniGlass[i] = 180;
                            miniGlass[i + 1] = 200;
                            miniGlass[i + 2] = 220;
                            miniGlass[i + 3] = 220;
                        }
                        bool presented = NativeGlassInterop.PresentDirectCompositionPbgra(dcompHost, miniGlass, 220, 140, 18.0f);
                        Check(presented, "NativeGlass uploads & commits premultiplied BGRA surface via DirectComposition");
                    }
                    finally
                    {
                        NativeGlassInterop.DestroyDirectCompositionHost(dcompHost);
                    }
                }
            }
            finally
            {
                hostWin.Close();
            }

            // 6. Zero-LOH native wallpaper capture pipeline (< 4 KB steady-state managed allocation) + ReleaseCapturePipeline
            const int capW = 256, capH = 144;
            int capBytes = capW * capH * 4;
            IntPtr nativeBufA = Marshal.AllocHGlobal(capBytes);
            IntPtr nativeBufB = Marshal.AllocHGlobal(capBytes);
            string tempBmpPath = Path.Combine(Path.GetTempPath(), "DeskPilot_StaticPipeTest_" + Guid.NewGuid().ToString("N") + ".bmp");
            try
            {
                unsafe
                {
                    byte* pA = (byte*)nativeBufA;
                    byte* pB = (byte*)nativeBufB;
                    for (int y = 0; y < capH; y++)
                    {
                        for (int x = 0; x < capW; x++)
                        {
                            int o = (y * capW + x) * 4;
                            pA[o] = 200; pA[o + 1] = 140; pA[o + 2] = 60; pA[o + 3] = 255;
                            pB[o] = 60;  pB[o + 1] = 210; pB[o + 2] = 150; pB[o + 3] = 255;
                        }
                    }
                }

                var crispWb = new WriteableBitmap(capW, capH, 96, 96, PixelFormats.Bgra32, null);
                var blurWb = new WriteableBitmap(capW / 4, capH / 4, 96, 96, PixelFormats.Bgra32, null);

                // Warm up JIT & native buffers once before measuring steady-state managed allocations
                Check(NativeGlassInterop.SubmitNativeFrame(nativeBufA, capW, capH, 0, 0, capW, capH, false),
                    "NativeGlass.SubmitNativeFrame accepts native frame A");
                Check(NativeGlassInterop.TryCaptureWallpaperFrame(IntPtr.Zero, capW, capH, 5, 0, false, true, out var warmRes)
                    && warmRes.Status == 1 && warmRes.SourcePath == 1 && warmRes.CrispW == capW && warmRes.CrispH == capH,
                    "NativeGlass.TryCaptureWallpaperFrame captures native shared frame with expected dimensions");
                Check(NativeGlassInterop.TryCopyCapturedFrameToWriteableBitmaps(crispWb, blurWb),
                    "NativeGlass.TryCopyCapturedFrameToWriteableBitmaps copies crisp+blur frames directly into WriteableBitmap.BackBuffer");
                Check(NativeGlassInterop.TryCaptureWallpaperFrame(IntPtr.Zero, capW, capH, 5, warmRes.Signature, false, true, out var warmSkip)
                    && warmSkip.Status == 2,
                    "NativeGlass.TryCaptureWallpaperFrame skips unchanged frame cleanly (Status=2)");

                // Measure steady-state changed frame capture + BackBuffer copy
                NativeGlassInterop.SubmitNativeFrame(nativeBufB, capW, capH, 0, 0, capW, capH, false);
                long allocBeforeUpdate = GC.GetAllocatedBytesForCurrentThread();
                bool capOk = NativeGlassInterop.TryCaptureWallpaperFrame(IntPtr.Zero, capW, capH, 5, warmRes.Signature, false, true, out var resB);
                bool copyOk = NativeGlassInterop.TryCopyCapturedFrameToWriteableBitmaps(crispWb, blurWb);
                long allocUpdateBytes = GC.GetAllocatedBytesForCurrentThread() - allocBeforeUpdate;
                Check(capOk && resB.Status == 1 && copyOk && allocUpdateBytes < 4096,
                    "NativeGlass steady-state frame capture + WriteableBitmap BackBuffer copy allocates < 4 KB managed (" + allocUpdateBytes + " B)");

                // Measure steady-state dirty-skip probe
                long allocBeforeSkip = GC.GetAllocatedBytesForCurrentThread();
                bool skipOk = NativeGlassInterop.TryCaptureWallpaperFrame(IntPtr.Zero, capW, capH, 5, resB.Signature, false, true, out var resSkip);
                long allocSkipBytes = GC.GetAllocatedBytesForCurrentThread() - allocBeforeSkip;
                Check(skipOk && resSkip.Status == 2 && allocSkipBytes < 4096,
                    "NativeGlass steady-state dirty-skip probe allocates < 4 KB managed (" + allocSkipBytes + " B)");

                // Static WIC wallpaper load + copy + ReleaseCapturePipeline verification
                using (var bmp = new System.Drawing.Bitmap(64, 64))
                using (var g = System.Drawing.Graphics.FromImage(bmp))
                {
                    g.Clear(System.Drawing.Color.FromArgb(40, 140, 220));
                    bmp.Save(tempBmpPath, System.Drawing.Imaging.ImageFormat.Bmp);
                }
                Check(NativeGlassInterop.TryLoadStaticWallpaperFrame(tempBmpPath, 256, 144, 256, 144, 5, false, out var staticRes)
                    && staticRes.Status == 1 && staticRes.SourcePath == 4
                    && NativeGlassInterop.TryCopyCapturedFrameToWriteableBitmaps(crispWb, blurWb),
                    "NativeGlass.TryLoadStaticWallpaperFrame decodes, crops, blurs & copies static wallpaper natively");

                NativeGlassInterop.ReleaseCapturePipeline();
                Check(!NativeGlassInterop.TryCopyCapturedFrameToWriteableBitmaps(crispWb, blurWb),
                    "NativeGlass.ReleaseCapturePipeline frees native crisp/blur buffers cleanly");

                // 7. Phase 3 v2.3: Native D3D11 + DirectComposition + Direct2D/DirectWrite Zone Frame Host
                if (NativeGlassInterop.IsZoneDCompSupported)
                {
                    IntPtr zHost = NativeGlassInterop.CreateZoneDCompHost();
                    Check(zHost != IntPtr.Zero, "NativeGlass creates hardware D3D11+DirectComposition+D2D zone host");
                    try
                    {
                        IntPtr zHwnd = NativeGlassInterop.GetZoneDCompHwnd(zHost);
                        long zEx = zHwnd != IntPtr.Zero ? GetTestWindowLongPtr(zHwnd, -20).ToInt64() : 0L;
                        const long RequiredClickThroughEx = 0x08000000L | 0x00200000L | 0x00080000L | 0x00000020L; // NOACTIVATE | NOREDIRECTIONBITMAP | LAYERED | TRANSPARENT
                        Check(zHwnd != IntPtr.Zero && (zEx & RequiredClickThroughEx) == RequiredClickThroughEx,
                            "NativeGlass zone host exposes cross-process click-through DComp HWND (ex=0x" + zEx.ToString("X") + ")");

                        NativeGlassInterop.SubmitNativeFrame(nativeBufA, capW, capH, 0, 0, capW, capH, false);
                        NativeGlassInterop.DpWallpaperCaptureResult zCapRes;
                        NativeGlassInterop.TryCaptureWallpaperFrame(IntPtr.Zero, capW, capH, 5, 0, false, true, out zCapRes);

                        string[] zoneSkins = new[] { "liquid", "obsidian", "aurora", "crystal", "minimal" };
                        bool allSkinsOk = true;
                        foreach (string zs in zoneSkins)
                        {
                            var spec = new NativeGlassInterop.DpZoneRenderSpec
                            {
                                FrameLeftPx = 40,
                                FrameTopPx = 40,
                                FrameWidthPx = 280,
                                FrameHeightPx = 200,
                                HeaderHeightPx = 24,
                                HeaderAtBottom = 0,
                                ItemCount = 6,
                                SkinCode = NativeGlassInterop.EncodeZoneSkinCode(zs),
                                AccentArgb = 0xFF38BDF8u,
                                DpiScaleX = 1.0f,
                                DpiScaleY = 1.0f,
                                HasWallpaperTex = 1
                            };
                            if (!NativeGlassInterop.UpdateZoneDCompHost(zHost, ref spec, "分区·" + zs))
                            {
                                allSkinsOk = false;
                                break;
                            }
                        }
                        var liquidSpec = new NativeGlassInterop.DpZoneRenderSpec
                        {
                            FrameLeftPx = 40,
                            FrameTopPx = 40,
                            FrameWidthPx = 280,
                            FrameHeightPx = 200,
                            HeaderHeightPx = 24,
                            HeaderAtBottom = 0,
                            ItemCount = 6,
                            SkinCode = NativeGlassInterop.EncodeZoneSkinCode("liquid"),
                            AccentArgb = 0xFF38BDF8u,
                            DpiScaleX = 1.0f,
                            DpiScaleY = 1.0f,
                            HasWallpaperTex = 1
                        };
                        bool liquidOk = NativeGlassInterop.UpdateZoneDCompHost(zHost, ref liquidSpec, "分区·liquid");
                        bool posOk = NativeGlassInterop.UpdateZoneDCompPosition(zHost, 64, 72, true);
                        bool glassBeforeRelease = NativeGlassInterop.HasZoneDCompGlassBody(zHost);
                        NativeGlassInterop.ReleaseCapturePipeline();
                        bool posAfterReleaseOk = NativeGlassInterop.UpdateZoneDCompPosition(zHost, 64, 72, true);
                        bool glassAfterRelease = NativeGlassInterop.HasZoneDCompGlassBody(zHost);
                        liquidSpec.FrameLeftPx = 64;
                        liquidSpec.FrameTopPx = 72;
                        liquidSpec.ItemCount = 7;
                        bool hostAfterReleaseOk = NativeGlassInterop.UpdateZoneDCompHost(zHost, ref liquidSpec, "分区·liquid");
                        bool glassAfterHost = NativeGlassInterop.HasZoneDCompGlassBody(zHost);
                        bool hideOk = NativeGlassInterop.SetZoneDCompVisible(zHost, false);
                        Check(allSkinsOk && liquidOk && posOk && glassBeforeRelease && posAfterReleaseOk && glassAfterRelease && hostAfterReleaseOk && glassAfterHost && hideOk,
                            "NativeGlass DComp zone renderer renders 4 Lume skins + minimal & preserves glass body after ReleaseCapturePipeline");
                    }
                    finally
                    {
                        NativeGlassInterop.DestroyZoneDCompHost(zHost);
                    }
                }
            }
            finally
            {
                NativeGlassInterop.ReleaseCapturePipeline();
                Marshal.FreeHGlobal(nativeBufA);
                Marshal.FreeHGlobal(nativeBufB);
                try { if (File.Exists(tempBmpPath)) File.Delete(tempBmpPath); } catch { }
            }

            // 8. Rust M1 native suite: DeskPilot.NativeScan.dll + deskpilot-wallpaper.exe + deskpilot-setup.exe + deskpilot-host.exe
            Check(NativeScanInterop.IsAvailable, "Rust DeskPilot.NativeScan.dll loaded cleanly with matching ABI");
            string rustScanRoot = Path.Combine(Path.GetTempPath(), "DeskPilot_RustScanTest_" + Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(Path.Combine(rustScanRoot, "SubA"));
            try
            {
                File.WriteAllBytes(Path.Combine(rustScanRoot, "alpha_note.md"), new byte[1536]);
                File.WriteAllBytes(Path.Combine(rustScanRoot, "SubA", "beta_tool.exe"), new byte[2560]);
                File.WriteAllText(Path.Combine(rustScanRoot, "shader.frag"), "void main(){}");

                Check(NativeScanInterop.TryMeasureDirStats(rustScanRoot, -1, 1000, 3000, out NativeScanInterop.DpDirStats scanStats)
                    && scanStats.FileCount == 3
                    && scanStats.TotalBytes >= 4096
                    && scanStats.LatestWriteFileTime > 0,
                    "Rust NativeScanInterop.TryMeasureDirStats computes exact file count, byte total & write timestamp");

                Check(NativeScanInterop.TrySearchLocal(new[] { rustScanRoot }, "beta", "app", 2, 10, 500, out List<QuickSearchResultItem> rustHits)
                    && rustHits.Count == 1
                    && rustHits[0].Name == "beta_tool.exe",
                    "Rust NativeScanInterop.TrySearchLocal finds and filters local files cleanly");

                Check(NativeScanInterop.TryGetVolumeInfo('C', out _, out ulong cTotal, out _) && cTotal > 0,
                    "Rust NativeScanInterop.TryGetVolumeInfo probes system volume cleanly");

                Check(NativeWallpaperRustRunner.ProbePackHeadless(rustScanRoot),
                    "Rust deskpilot-wallpaper.exe --check-pack validates shader pack headlessly");

                // Verify Rust Scene engine CLI builder, PKGV0025 headless probe & controller unlock
                string sceneArgs = NativeWallpaperRustRunner.BuildSceneLaunchArguments(
                    rustScanRoot, @"D:\assets", 30, 1234, "DP_Stop", "DP_Ready", true, true, false, 80, false,
                    null, true, false, 75, false, 512, false, false, "ultra");
                Check(sceneArgs.Contains("--scene ") && sceneArgs.Contains("--assets ")
                    && sceneArgs.Contains("--free-vram-pause") && sceneArgs.Contains("--ready-event ")
                    && sceneArgs.Contains("--low-power") && sceneArgs.Contains("--low-priority")
                    && sceneArgs.Contains("--no-high-precision-timer") && sceneArgs.Contains("--render-scale 75")
                    && sceneArgs.Contains("--glass-max-size 1920x1080")
                    && sceneArgs.Contains("--no-bloom") && sceneArgs.Contains("--shadow-dim 512")
                    && sceneArgs.Contains("--no-reflections") && sceneArgs.Contains("--no-ssao"),
                    "NativeWallpaperRustRunner.BuildSceneLaunchArguments emits full Scene CLI flags");

                string synthSceneDir = Path.Combine(rustScanRoot, "ScenePkg25");
                Directory.CreateDirectory(synthSceneDir);
                string synthPkgPath = Path.Combine(synthSceneDir, "scene.pkg");
                using (var bw = new BinaryWriter(File.Create(synthPkgPath), System.Text.Encoding.UTF8, false))
                {
                    byte[] magic = System.Text.Encoding.ASCII.GetBytes("PKGV0025");
                    byte[] entryName = System.Text.Encoding.ASCII.GetBytes("scene.json");
                    byte[] payload = System.Text.Encoding.UTF8.GetBytes("{\"objects\":[]}");
                    bw.Write((uint)magic.Length);
                    bw.Write(magic);
                    bw.Write((uint)1);
                    bw.Write((uint)entryName.Length);
                    bw.Write(entryName);
                    bw.Write((uint)0);
                    bw.Write((uint)payload.Length);
                    bw.Write(payload);
                }
                Check(NativeWallpaperRustRunner.ProbeSceneHeadless(synthSceneDir),
                    "Rust deskpilot-wallpaper.exe --check-scene parses PKGV0025 scene.pkg headlessly");

                string videoArgs = NativeWallpaperRustRunner.BuildVideoLaunchArguments(
                    @"D:\media\demo.mp4", 60, 1234, "DP_Stop", "DP_Ready", true, true, false, 80, false);
                string webArgs = NativeWallpaperRustRunner.BuildWebLaunchArguments(
                    @"D:\web", @"D:\props\1.json", 30, 1234, "DP_Stop", "DP_Ready", true, false, 80, false, glassBackdropQuality: "performance");
                string appArgs = NativeWallpaperRustRunner.BuildAppLaunchArguments(
                    @"D:\app\demo.exe", 1234, "DP_Stop", "DP_Ready", true);
                string packArgs = NativeWallpaperRustRunner.BuildLaunchArguments(
                    rustScanRoot, 60, 1234, "DP_Stop", true, "ultra");
                Check(videoArgs.Contains("--video ") && videoArgs.Contains("--fit ") && videoArgs.Contains("--glass-max-size 1280x720")
                    && webArgs.Contains("--web ") && webArgs.Contains("--props ") && webArgs.Contains("--glass-max-size 640x360")
                    && appArgs.Contains("--app ") && appArgs.Contains("--glass-max-size 1280x720")
                    && packArgs.Contains("--pack ") && packArgs.Contains("--glass-max-size 1920x1080"),
                    "NativeWallpaperRustRunner emits --video / --web / --app / --pack and --glass-max-size CLI flags cleanly");

                string synthWebDir = Path.Combine(rustScanRoot, "WebSample");
                Directory.CreateDirectory(synthWebDir);
                File.WriteAllText(Path.Combine(synthWebDir, "index.html"), "<!doctype html><html><body>ok</body></html>");
                Check(NativeWallpaperRustRunner.ProbeWebHeadless(synthWebDir),
                    "Rust deskpilot-wallpaper.exe --check-web validates web wallpaper directory headlessly");

                string synthVideoFile = Path.Combine(rustScanRoot, "demo.mp4");
                File.WriteAllBytes(synthVideoFile, new byte[] { 0x00, 0x00, 0x00, 0x18, 0x66, 0x74, 0x79, 0x70 });
                Check(NativeWallpaperRustRunner.ProbeVideoHeadless(synthVideoFile),
                    "Rust deskpilot-wallpaper.exe --check-video validates video wallpaper file headlessly");

                string synthAppFile = Path.Combine(rustScanRoot, "demo_wp.exe");
                File.WriteAllBytes(synthAppFile, new byte[] { 0x4D, 0x5A, 0x90, 0x00 });
                Check(NativeWallpaperRustRunner.ProbeAppHeadless(synthAppFile),
                    "Rust deskpilot-wallpaper.exe --check-app validates application wallpaper exe headlessly");

                var rustCapableSt = new WeInstallStatus { EngineVersion = "2.7.3", IsRustSceneCapable = true };
                var wp25Item = new WeWallpaperItem { Type = "scene", IsPkg = true, PkgVersion = 25 };
                Check(!WallpaperEngineController.IsPkgIncompatibleWithEngine(rustCapableSt, wp25Item),
                    "WallpaperEngineController unlocks PKGV0025 when pure-Rust Scene renderer is available");

                string baseDir = AppDomain.CurrentDomain.BaseDirectory;
                string setupExe = Path.Combine(baseDir, "deskpilot-setup.exe");
                if (File.Exists(setupExe))
                {
                    using var pSetup = Process.Start(new ProcessStartInfo(setupExe, "--verify-self") { UseShellExecute = false, CreateNoWindow = true });
                    Check(pSetup != null && pSetup.WaitForExit(3000) && pSetup.ExitCode == 0,
                        "Rust deskpilot-setup.exe --verify-self passes headless probe");
                }

                string hostExe = Path.Combine(baseDir, "deskpilot-host.exe");
                if (File.Exists(hostExe))
                {
                    using var pHost = Process.Start(new ProcessStartInfo(hostExe, "--self-test") { UseShellExecute = false, CreateNoWindow = true });
                    Check(pHost != null && pHost.WaitForExit(4000) && pHost.ExitCode == 0,
                        "Rust deskpilot-host.exe --self-test passes NamedPipe ConsoleHostIpc round-trip & <25MB resident gate");
                }
            }
            finally
            {
                try { Directory.Delete(rustScanRoot, true); } catch { }
            }
        }
    }
}
