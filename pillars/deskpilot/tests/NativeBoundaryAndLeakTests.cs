#nullable enable
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Threading;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Interop;
using System.Windows.Media;
using System.Windows.Media.Imaging;

namespace DeskPilot
{
    internal static partial class PerformanceTests
    {
        [LibraryImport("user32.dll")]
        private static partial uint GetGuiResources(IntPtr hProcess, uint uiFlags);

        /// <summary>
        /// Defensive boundary &amp; robustness tests for DeskPilot.NativeCore.dll and DeskPilot.NativeGlass.dll:
        /// ensures invalid pointers, zero/negative dimensions, undersized buffers, extreme radii,
        /// and unknown skins never crash or corrupt memory.
        /// </summary>
        private static void TestNativeBoundaryDefensive()
        {
            // 1. NativeCore invalid handle / null callback resilience
            Check(!NativeCoreInterop.TryReadDesktopIcons(IntPtr.Zero, out _),
                "NativeCore.TryReadDesktopIcons rejects IntPtr.Zero safely");
            Check(!NativeCoreInterop.TryHitTestDesktopIcon(IntPtr.Zero, 10, 10, out bool hitZero) && !hitZero,
                "NativeCore.TryHitTestDesktopIcon rejects IntPtr.Zero safely");
            // Stopping when not started must be a safe no-op
            NativeCoreInterop.StopMouseHook();
            NativeCoreInterop.StopMouseHook();
            Check(!NativeCoreInterop.IsMouseHookActive(),
                "NativeCore.StopMouseHook is safely idempotent when inactive");

            // 2. NativeGlass invalid arguments & undersized buffer rejection
            byte[] tiny = new byte[4];
            byte[] valid4x4 = new byte[4 * 4 * 4];
            for (int i = 0; i < valid4x4.Length; i += 4)
            {
                valid4x4[i] = 100; valid4x4[i + 1] = 150; valid4x4[i + 2] = 200; valid4x4[i + 3] = 255;
            }

            Check(!NativeGlassInterop.TryResizeBgra(null!, 10, 10, tiny, 4, 4),
                "NativeGlass.TryResizeBgra rejects null src");
            Check(!NativeGlassInterop.TryResizeBgra(valid4x4, 0, 4, tiny, 1, 1),
                "NativeGlass.TryResizeBgra rejects zero width");
            Check(!NativeGlassInterop.TryResizeBgra(valid4x4, -4, 4, tiny, 1, 1),
                "NativeGlass.TryResizeBgra rejects negative dimensions");
            Check(!NativeGlassInterop.TryResizeBgra(valid4x4, 4, 4, tiny, 4, 4),
                "NativeGlass.TryResizeBgra rejects undersized dst buffer");

            Check(!NativeGlassInterop.TryBlurBgra3Pass(null!, valid4x4, 4, 4, 2),
                "NativeGlass.TryBlurBgra3Pass rejects null src");
            Check(!NativeGlassInterop.TryBlurBgra3Pass(valid4x4, tiny, 4, 4, 2),
                "NativeGlass.TryBlurBgra3Pass rejects undersized dst");
            Check(!NativeGlassInterop.TryBlurBgra3Pass(valid4x4, valid4x4, 0, 0, 2),
                "NativeGlass.TryBlurBgra3Pass rejects zero dimensions");

            // 3. Extreme small surfaces (1x1, 4x4) and oversized blur radius on SIMD kernel
            byte[] px1 = new byte[] { 40, 80, 120, 255 };
            byte[] px1Out = new byte[4];
            Check(NativeGlassInterop.TryResizeBgra(px1, 1, 1, px1Out, 1, 1) && px1Out[3] == 255,
                "NativeGlass SIMD resize handles 1x1 surface cleanly");

            byte[] blurSmall = new byte[16 * 16 * 4];
            byte[] blurSmallOut = new byte[16 * 16 * 4];
            for (int i = 0; i < blurSmall.Length; i += 4)
            {
                blurSmall[i] = 64; blurSmall[i + 1] = 128; blurSmall[i + 2] = 192; blurSmall[i + 3] = 255;
            }
            Check(NativeGlassInterop.TryBlurBgra3Pass(blurSmall, blurSmallOut, 16, 16, 64) && blurSmallOut[3] == 255,
                "NativeGlass SIMD 3-pass blur handles radius > dimension (radius=64 on 16x16) safely");

            // 4. Refraction invalid parameter rejection
            Check(!NativeGlassInterop.TryRenderRefraction(null!, valid4x4, 4, 4, 2, 4, 4, 0, 0, 4, 4, 4, false, "liquid", valid4x4),
                "NativeGlass.TryRenderRefraction rejects null body buffer");
            Check(!NativeGlassInterop.TryRenderRefraction(valid4x4, valid4x4, 4, 4, 2, 0, 4, 0, 0, 4, 4, 4, false, "liquid", valid4x4),
                "NativeGlass.TryRenderRefraction rejects zero card width");

            // 5. Null/zero handles on DComp & Zone hosts and wallpaper pipeline
            NativeGlassInterop.DestroyDirectCompositionHost(IntPtr.Zero);
            NativeGlassInterop.DestroyZoneDCompHost(IntPtr.Zero);
            Check(!NativeGlassInterop.PresentDirectCompositionPbgra(IntPtr.Zero, valid4x4, 4, 4, 4f),
                "NativeGlass.PresentDirectCompositionPbgra rejects IntPtr.Zero host safely");
            Check(!NativeGlassInterop.SubmitNativeFrame(IntPtr.Zero, 16, 16, 0, 0, 16, 16, false),
                "NativeGlass.SubmitNativeFrame rejects IntPtr.Zero buffer safely");
            var dummySpec = new NativeGlassInterop.DpZoneRenderSpec { FrameWidthPx = 100, FrameHeightPx = 100 };
            Check(!NativeGlassInterop.UpdateZoneDCompHost(IntPtr.Zero, ref dummySpec, "null"),
                "NativeGlass.UpdateZoneDCompHost rejects IntPtr.Zero host safely");
            Check(!NativeGlassInterop.UpdateZoneDCompPosition(IntPtr.Zero, 0, 0, true),
                "NativeGlass.UpdateZoneDCompPosition rejects IntPtr.Zero host safely");
            Check(!NativeGlassInterop.SetZoneDCompVisible(IntPtr.Zero, false),
                "NativeGlass.SetZoneDCompVisible rejects IntPtr.Zero host safely");

            // 6. All 8 zone skin codes + unknown/null fallback
            string[] allSkins = new[] { "liquid", "obsidian", "aurora", "crystal", "hairline", "frosted", "hud", "minimal" };
            var distinctCodes = new HashSet<int>();
            foreach (string s in allSkins) distinctCodes.Add(NativeGlassInterop.EncodeZoneSkinCode(s));
            Check(distinctCodes.Count == 8
                && NativeGlassInterop.EncodeZoneSkinCode(null) == 0
                && NativeGlassInterop.EncodeZoneSkinCode("nonexistent_skin") == 0,
                "NativeGlass.EncodeZoneSkinCode maps all 8 skins distinctly and defaults safely on null/unknown");
        }

        /// <summary>
        /// Verifies AsyncFireAndForget routes faulted async paths into DiagLog without crashing
        /// the process and keeps expected OperationCanceledException silent.
        /// </summary>
        private static void TestAsyncSafetyAndIsolation()
        {
            string tempDir = Path.Combine(Path.GetTempPath(), "DeskPilot_AsyncSafeTest_" + Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(tempDir);
            try
            {
                DiagLog.ConfigureForTest(tempDir, 0);

                // 1. Pre-faulted task with secret-bearing message must be logged & redacted
                Task faultedSync = Task.FromException(new InvalidOperationException("sync fail apiKey=sk-1234567890abcdef"));
                faultedSync.SafeFireAndForget("TestAsyncSafety.PreFaulted");
                Check(DiagLog.TotalRecorded == 1,
                    "AsyncFireAndForget logs already-faulted task into DiagLog without throwing");

                // 2. Asynchronously faulted task must be observed cleanly
                AsyncFireAndForget.RunSafe(async () =>
                {
                    await Task.Delay(15).ConfigureAwait(false);
                    throw new InvalidOperationException("async boom Bearer secret_token_987654321");
                }, "TestAsyncSafety.AsyncFault");

                for (int i = 0; i < 40 && DiagLog.TotalRecorded < 2; i++) Thread.Sleep(15);
                Check(DiagLog.TotalRecorded == 2,
                    "AsyncFireAndForget observes asynchronous exceptions cleanly (recorded=" + DiagLog.TotalRecorded + ")");

                // 3. OperationCanceledException must remain silent
                long beforeCancel = DiagLog.TotalRecorded;
                AsyncFireAndForget.RunSafe(async () =>
                {
                    await Task.Delay(10).ConfigureAwait(false);
                    throw new OperationCanceledException();
                }, "TestAsyncSafety.ExpectedCancel");
                Thread.Sleep(50);
                Check(DiagLog.TotalRecorded == beforeCancel,
                    "AsyncFireAndForget treats OperationCanceledException as expected cancellation");

                string logContent = File.Exists(DiagLog.CurrentLogPath) ? File.ReadAllText(DiagLog.CurrentLogPath) : "";
                Check(!logContent.Contains("sk-1234567890abcdef") && !logContent.Contains("secret_token_987654321"),
                    "AsyncFireAndForget routes all exceptions through DiagLog secret redaction");
            }
            finally
            {
                DiagLog.ResetDefault();
                try { Directory.Delete(tempDir, true); } catch (Exception diagEx) { DiagLog.Swallow("TestAsyncSafetyAndIsolation.Cleanup", diagEx); }
            }
        }

        /// <summary>
        /// High-frequency lifecycle &amp; hibernation regression gate verifying zero GDI/USER/Handle/Commit leaks
        /// across repeated NativeCore mouse-watcher cycles, NativeGlass DComp/Zone host cycles, and BitmapCache trim.
        /// </summary>
        private static void TestMemoryAndHandleRegressionGate()
        {
            using var proc = Process.GetCurrentProcess();

            // 1. NativeCore mouse watcher 10-round rapid start/stop idempotency & handle stability
            NativeCoreInterop.MouseDoubleClickCallback dblCb = (_, _) => { };
            NativeCoreInterop.MouseInputCallback wakeCb = () => { };
            // Warm up once and let one-time OS/IME window-thread handles settle before sampling baseline
            if (NativeCoreInterop.TryStartMouseHook(dblCb, wakeCb, 120))
                NativeCoreInterop.StopMouseHook();
            Thread.Sleep(80);

            proc.Refresh();
            int handlesBeforeHook = proc.HandleCount;
            int threadsBeforeHook = proc.Threads.Count;
            bool allHookCyclesOk = true;
            for (int i = 0; i < 10; i++)
            {
                if (!NativeCoreInterop.TryStartMouseHook(dblCb, wakeCb, 120))
                {
                    allHookCyclesOk = false;
                    break;
                }
                NativeCoreInterop.SetMouseHookNotifyMove((i & 1) == 0);
                NativeCoreInterop.StopMouseHook();
            }
            Thread.Sleep(60);
            proc.Refresh();
            int hookHandleDelta = proc.HandleCount - handlesBeforeHook;
            int hookThreadDelta = proc.Threads.Count - threadsBeforeHook;
            Check(allHookCyclesOk && !NativeCoreInterop.IsMouseHookActive() && hookHandleDelta <= 16 && hookThreadDelta <= 4,
                string.Format("NativeCore 10x mouse watcher start/stop leak gate passed (handles {0:+0;-0;0}, threads {1:+0;-0;0})",
                    hookHandleDelta, hookThreadDelta));

            // 2. NativeGlass Zone DComp Host 10-round create / render all 8 skins / destroy leak gate
            if (NativeGlassInterop.IsZoneDCompSupported)
            {
                string[] skins = new[] { "liquid", "obsidian", "aurora", "crystal", "hairline", "frosted", "hud", "minimal" };
                const int capW = 128, capH = 72;
                IntPtr frameBuf = Marshal.AllocHGlobal(capW * capH * 4);
                try
                {
                    unsafe
                    {
                        byte* p = (byte*)frameBuf;
                        for (int i = 0; i < capW * capH * 4; i += 4)
                        {
                            p[i] = 80; p[i + 1] = 150; p[i + 2] = 220; p[i + 3] = 255;
                        }
                    }
                    NativeGlassInterop.SubmitNativeFrame(frameBuf, capW, capH, 0, 0, capW, capH, false);
                    NativeGlassInterop.TryCaptureWallpaperFrame(IntPtr.Zero, capW, capH, 4, 0, false, true, out _);

                    // Warm up all 8 skin code paths + position/visibility transitions so one-time OS/DWrite/WDDM/ThreadPool init happens before baseline
                    for (int warm = 0; warm < skins.Length; warm++)
                    {
                        IntPtr zh = NativeGlassInterop.CreateZoneDCompHost();
                        if (zh != IntPtr.Zero)
                        {
                            try
                            {
                                var sp = new NativeGlassInterop.DpZoneRenderSpec
                                {
                                    FrameLeftPx = 20 + warm * 4, FrameTopPx = 20 + warm * 3, FrameWidthPx = 240, FrameHeightPx = 180,
                                    HeaderHeightPx = 24, ItemCount = 4,
                                    SkinCode = NativeGlassInterop.EncodeZoneSkinCode(skins[warm]),
                                    AccentArgb = 0xFF38BDF8u,
                                    DpiScaleX = 1f, DpiScaleY = 1f, HasWallpaperTex = 1
                                };
                                NativeGlassInterop.UpdateZoneDCompHost(zh, ref sp, "Warm·" + skins[warm]);
                                NativeGlassInterop.UpdateZoneDCompPosition(zh, 30 + warm, 30 + warm, true);
                                NativeGlassInterop.SetZoneDCompVisible(zh, false);
                            }
                            finally
                            {
                                NativeGlassInterop.DestroyZoneDCompHost(zh);
                            }
                        }
                    }
                    NativeGlassInterop.TrimGraphicsMemory();
                    Thread.Sleep(200);

                    GC.Collect();
                    GC.WaitForPendingFinalizers();
                    GC.Collect();
                    proc.Refresh();
                    uint gdiBefore = GetGuiResources(proc.Handle, 0);
                    uint userBefore = GetGuiResources(proc.Handle, 1);
                    int handlesBeforeZone = proc.HandleCount;
                    long commitBeforeZone = proc.PrivateMemorySize64;

                    bool allZoneCyclesOk = true;
                    for (int round = 0; round < 10; round++)
                    {
                        IntPtr zh = NativeGlassInterop.CreateZoneDCompHost();
                        if (zh == IntPtr.Zero) { allZoneCyclesOk = false; break; }
                        try
                        {
                            string sk = skins[round % skins.Length];
                            var sp = new NativeGlassInterop.DpZoneRenderSpec
                            {
                                FrameLeftPx = 20 + round * 4, FrameTopPx = 20 + round * 3,
                                FrameWidthPx = 240, FrameHeightPx = 180,
                                HeaderHeightPx = 24, ItemCount = round + 1,
                                SkinCode = NativeGlassInterop.EncodeZoneSkinCode(sk),
                                AccentArgb = 0xFF38BDF8u, DpiScaleX = 1f, DpiScaleY = 1f, HasWallpaperTex = 1
                            };
                            if (!NativeGlassInterop.UpdateZoneDCompHost(zh, ref sp, "LeakCheck·" + sk))
                                allZoneCyclesOk = false;
                            NativeGlassInterop.UpdateZoneDCompPosition(zh, 30 + round, 30 + round, true);
                            NativeGlassInterop.SetZoneDCompVisible(zh, false);
                        }
                        finally
                        {
                            NativeGlassInterop.DestroyZoneDCompHost(zh);
                        }
                    }

                    NativeGlassInterop.ReleaseCapturePipeline();
                    NativeGlassInterop.TrimGraphicsMemory();
                    long gdiDelta = 0, userDelta = 0;
                    int handleDelta = 0;
                    double commitDeltaMb = 0;
                    for (int settle = 0; settle < 10; settle++)
                    {
                        Thread.Sleep(settle == 0 ? 120 : 80);
                        GC.Collect();
                        GC.WaitForPendingFinalizers();
                        GC.Collect();
                        proc.Refresh();
                        gdiDelta = (long)GetGuiResources(proc.Handle, 0) - gdiBefore;
                        userDelta = (long)GetGuiResources(proc.Handle, 1) - userBefore;
                        handleDelta = proc.HandleCount - handlesBeforeZone;
                        commitDeltaMb = (proc.PrivateMemorySize64 - commitBeforeZone) / (1024.0 * 1024.0);
                        if (gdiDelta <= 4 && userDelta <= 4 && handleDelta <= 32 && commitDeltaMb <= 32.0)
                            break;
                    }

                    Check(allZoneCyclesOk && gdiDelta <= 4 && userDelta <= 4 && handleDelta <= 32 && commitDeltaMb <= 32.0,
                        string.Format("NativeGlass 10x Zone DComp lifecycle leak gate passed (GDI {0:+0;-0;0}, USER {1:+0;-0;0}, Handles {2:+0;-0;0}, Commit {3:+0.00;-0.00;0.00} MB)",
                            gdiDelta, userDelta, handleDelta, commitDeltaMb));
                }
                finally
                {
                    NativeGlassInterop.ReleaseCapturePipeline();
                    Marshal.FreeHGlobal(frameBuf);
                }
            }

            // 3. All 5 BitmapCache tiers high-water fill -> 45s hibernation TrimHidden strict budget gate
            try
            {
                var pixelBytes = new byte[256 * 256 * 4]; // 256 KiB per test bitmap
                for (int i = 0; i < 20; i++)
                {
                    var bmp = BitmapSource.Create(256, 256, 96, 96, PixelFormats.Bgra32, null, pixelBytes, 256 * 4);
                    bmp.Freeze();
                    string key = "leak_gate_" + i;
                    ImageResources.Desktop[key] = bmp;
                    ImageResources.Apps[key] = bmp;
                    ImageResources.Covers[key] = bmp;
                    ImageResources.WorkshopCovers[key] = bmp;
                    ImageResources.DockIcons[key] = bmp;
                }

                ImageResources.TrimHidden();

                Check(ImageResources.Desktop.Bytes <= (3 << 20)
                    && ImageResources.Apps.Bytes == 0
                    && ImageResources.Covers.Bytes <= (2 << 20)
                    && ImageResources.WorkshopCovers.Bytes == 0
                    && ImageResources.DockIcons.Bytes <= (2 << 20),
                    string.Format("ImageResources.TrimHidden enforces all 5 hibernation budgets (Desktop={0}KiB, Apps={1}, Covers={2}KiB, Workshop={3}, Dock={4}KiB)",
                        ImageResources.Desktop.Bytes >> 10, ImageResources.Apps.Bytes, ImageResources.Covers.Bytes >> 10,
                        ImageResources.WorkshopCovers.Bytes, ImageResources.DockIcons.Bytes >> 10));
            }
            finally
            {
                ImageResources.Desktop.Trim(0);
                ImageResources.Apps.Trim(0);
                ImageResources.Covers.Trim(0);
                ImageResources.WorkshopCovers.Trim(0);
                ImageResources.DockIcons.Trim(0);
            }
        }
    }
}
