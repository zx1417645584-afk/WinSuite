using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Linq;
using System.IO;
using System.Runtime.InteropServices;
using System.Threading;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Interop;
using System.Windows.Media;
using System.Windows.Media.Imaging;
using System.Windows.Threading;

namespace DeskPilot
{
    internal static partial class PerformanceTests
    {
        private static void TestLumeUiAndWidgets()
        {
            // 1. Lume UI theme tokens & mode cycling
            Check(!UiTheme.IsDay("lume_dark") && UiTheme.IsDay("lume_light") && UiTheme.IsDay("day") && UiTheme.IsTranslucentDark("lume_glass"),
                "UiTheme resolves Lume Dark / Liquid Dark / Light Blue & legacy day modes accurately");
            Check(UiTheme.NextMode("lume_dark") == "lume_glass" && UiTheme.NextMode("lume_glass") == "lume_light" && UiTheme.NextMode("lume_light") == "lume_dark",
                "UiTheme cycles Lume Dark -> Liquid Dark -> Light Blue cleanly");

            // 2. Native LiquidGlassChrome surface & edge barrel-lens refraction math
            var lgSurf = LiquidGlassChrome.CreateSurface("liquid", 20, 0.94, new TextBlock { Text = "Glass" }, true);
            Check(lgSurf != null && lgSurf.Root != null && lgSurf.OuterShell != null,
                "LiquidGlassChrome constructs native zero-WGC Fresnel surface cleanly");
            double suCenter, svCenter, chCenter, suEdge, svEdge, chEdge;
            WallpaperRefractionSampler.ComputeLensSampleUv(0.5, 0.5, 0.25, out suCenter, out svCenter, out chCenter);
            WallpaperRefractionSampler.ComputeLensSampleUv(0.95, 0.5, 0.25, out suEdge, out svEdge, out chEdge);
            Check(Math.Abs(suCenter - 0.5) < 1e-6 && chCenter == 0.0 && suEdge < 0.95 && chEdge > 0.0,
                "WallpaperRefractionSampler keeps center undistorted and bends edges with subtle chromatic dispersion");

            // 3. DesktopIconHidePolicy pure state machine
            var policy = new DesktopIconHidePolicy();
            policy.Configure(new DesktopQuickHideConfig { Enabled = true, DoubleClickDesktopToToggle = true, AutoHideIdleEnabled = true, AutoHideDelaySeconds = 5, ShowOnDesktopInput = true });
            var obsVis = new DesktopHideObservation { DesktopAvailable = true, IconsCurrentlyVisible = true, FullscreenOrCovered = false, NowMs = 10000, LastInputMs = 10000 };
            Check(policy.OnEmptyDesktopDoubleClick(obsVis) == DesktopHideAction.HideManually,
                "DesktopIconHidePolicy hides icons on empty desktop double-click");
            policy.Confirm(DesktopHideAction.HideManually, 10000);
            Check(policy.IsHiddenManually && policy.OnStop(obsVis) == DesktopHideAction.RestoreOnStop,
                "DesktopIconHidePolicy guarantees RestoreOnStop when icons were hidden");
            policy.Confirm(DesktopHideAction.ShowManually, 11000);

            var obsFsIdle = new DesktopHideObservation { DesktopAvailable = true, IconsCurrentlyVisible = true, FullscreenOrCovered = true, NowMs = 30000, LastInputMs = 10000 };
            Check(policy.OnIdleTick(obsFsIdle) == DesktopHideAction.None,
                "DesktopIconHidePolicy exempts fullscreen/covered desktop from idle auto-hide");
            var obsIdle = new DesktopHideObservation { DesktopAvailable = true, IconsCurrentlyVisible = true, FullscreenOrCovered = false, NowMs = 30000, LastInputMs = 10000 };
            Check(policy.OnIdleTick(obsIdle) == DesktopHideAction.HideAutomatically,
                "DesktopIconHidePolicy triggers idle auto-hide after configured delay");
            policy.Confirm(DesktopHideAction.HideAutomatically, 30000);
            var obsWake = new DesktopHideObservation { DesktopAvailable = true, IconsCurrentlyVisible = false, FullscreenOrCovered = false, NowMs = 31000, LastInputMs = 31000 };
            Check(policy.OnDesktopInput(obsWake) == DesktopHideAction.RestoreAutomatically,
                "DesktopIconHidePolicy restores auto-hidden icons on desktop input");

            // 4. RadialMenuMath polar hit-testing & Alt+Space hotkey parsing
            Check(!RadialMenuMath.IsInRing(150, 150, 150, 150, 70, 145),
                "RadialMenuMath rejects inner center hub");
            Check(RadialMenuMath.HitSector(150, 40, 150, 150, 70, 145, 6) == 0,
                "RadialMenuMath maps 12 o'clock point to sector 0");
            Check(RadialMenuMath.HitSector(150, 260, 150, 150, 70, 145, 6) == 3,
                "RadialMenuMath maps 6 o'clock point to sector 3");
            uint rMods, rVk;
            Check(Program.TryParseTranslateHotkey("Alt+Space", out rMods, out rVk) && rMods == 0x0001 && rVk == 0x20,
                "Hotkey parser resolves Alt+Space cleanly for Radial Menu");

            // 5. Pure C# Radix-2 FFT audio spectrum math
            float[] silence = new float[256];
            float[] silentBars = new float[24];
            AudioSpectrumEngine.ComputeSpectrumBins(silence, silentBars);
            Check(silentBars.All(v => v == 0f),
                "AudioSpectrumEngine FFT outputs exact zero for digital silence");

            float[] sine = new float[256];
            for (int i = 0; i < sine.Length; i++) sine[i] = (float)Math.Sin(2.0 * Math.PI * 16.0 * i / 256.0);
            float[] sineBars = new float[24];
            AudioSpectrumEngine.ComputeSpectrumBins(sine, sineBars);
            Check(sineBars.Max() > 0.35f,
                "AudioSpectrumEngine FFT detects tone energy cleanly (" + sineBars.Max().ToString("0.00") + ")");

            // 6. ZoneFrame liquid style + Lume Beauty/Widgets tab render
            var z = new DesktopZoneConfig { Id = "tools", Name = "效率工具", Accent = "#5B7BEA", StartCol = 1, StartRow = 1, Cols = 4, Rows = 3 };
            var zr = new ZonePixelRect { FrameLeft = 100, FrameTop = 100, FrameWidth = 340, FrameHeight = 260, ContentLeft = 108, ContentTop = 128, StepX = 80, StepY = 90, HeaderHeight = 24 };
            var zm = new DesktopMetrics { DpiScaleX = 1.0, DpiScaleY = 1.0 };
            var zLiquid = new ZoneFrameWindow(z, zr, zm, 4, "liquid", null, null);
            try
            {
                Check(zLiquid.VisualRebuildCount == 1, "ZoneFrameWindow renders native 'liquid' glass style cleanly");
            }
            finally { zLiquid.Close(); }

            DirectoryInfo sandbox = Directory.CreateDirectory(Path.Combine(Path.GetTempPath(), "DeskPilot_LumeTest_" + Guid.NewGuid().ToString("N")));
            try
            {
                var eng = new DesktopEngine(sandbox.FullName);
                var unusedSnap = eng.ScanAsync(true).Result;
                eng.Config.PanelGlassMode = "lume_dark";
                eng.Config.QuickHide.Enabled = true;
                eng.Config.RadialMenu.Enabled = true;
                eng.Config.Widgets.ClockEnabled = true;
                eng.Config.Widgets.SpectrumEnabled = true;
                var mw = new MainWindow(eng, new AutoWatcherDaemon(eng, null, null, null), new TaskbarBeautifier(eng), null, null, null, null, null);
                try
                {
                    mw.ExercisePages();
                    eng.Config.PanelGlassMode = "lume_light";
                    mw.ExercisePages();
                    Check(true, "MainWindow renders all tabs & Lume CardGrid cleanly in both Lume Dark and Light Blue themes");
                }
                finally { mw.Close(); }

                // 7. New Screenshot-1/2/3 components: Launchpad, Collapsible Organizer, Control Center & SDF Refraction
                using (var sampleBmp = new System.Drawing.Bitmap(160, 120))
                {
                    using (var g = System.Drawing.Graphics.FromImage(sampleBmp))
                    {
                        g.Clear(System.Drawing.Color.FromArgb(20, 40, 80));
                        g.FillRectangle(System.Drawing.Brushes.White, 10, 10, 140, 20);
                        g.FillRectangle(System.Drawing.Brushes.Orange, 10, 80, 140, 25);
                    }
                    var refracted = WallpaperRefractionSampler.ApplyLiquidGlassRefraction(sampleBmp, 160, 120, 18, 9);
                    Check(refracted != null && refracted.PixelWidth >= 32,
                        "WallpaperRefractionSampler Snell-law SDF glass refraction produces crisp frozen BitmapSource");
                }
                var netSnap = SystemControlInterop.GetNetworkStatus();
                var btSnap = SystemControlInterop.GetBluetoothStatus();
                Check(netSnap != null && !string.IsNullOrEmpty(netSnap.Name) && btSnap != null && !string.IsNullOrEmpty(btSnap.Detail),
                    "SystemControlInterop live Network & Bluetooth probes succeed cleanly (" + netSnap.Name + ": " + netSnap.Detail + ")");

                // 8. GPU HLSL ps_2_0 ShaderEffect, multi-position RectUv drag flow
                var testSv = new ScrollViewer();
                LiquidGlassChrome.ApplyGlassScrollViewerStyle(testSv);
                Check(testSv.Resources.Contains(typeof(System.Windows.Controls.Primitives.ScrollBar)),
                    "LiquidGlassChrome.ApplyGlassScrollViewerStyle parses & attaches translucent 4px glass ScrollBar style");

                Check(LiquidGlassShaderEffect.IsSupported && string.IsNullOrEmpty(LiquidGlassShaderEffect.CompileError),
                    "LiquidGlassShaderEffect ps_2_0 HLSL compiles via d3dcompiler_47.dll with zero errors");

                // Verify SharedWallpaperTextureHub + SurfaceHost GPU shader updates RectUv cleanly across drag positions
                try
                {
                    int tw = 640, th = 360;
                    byte[] testTex = new byte[tw * th * 4];
                    for (int y = 0; y < th; y++)
                    {
                        for (int x = 0; x < tw; x++)
                        {
                            int idx = (y * tw + x) * 4;
                            bool stripe = ((x / 32) + (y / 32)) % 2 == 0;
                            testTex[idx] = (byte)(stripe ? 235 : 40);
                            testTex[idx + 1] = (byte)(stripe ? 150 : 210);
                            testTex[idx + 2] = (byte)(stripe ? 45 : 240);
                            testTex[idx + 3] = 255;
                        }
                    }
                    SharedWallpaperTextureHub.SetTestWallpaperBuffer(testTex, tw, th);
                    var gpuSurf = LiquidGlassChrome.CreateSurface("liquid", 24, 0.98, new TextBlock { Text = "GPU" }, false, true);
                    gpuSurf.RefreshWallpaperRefraction(40, 40, 220, 140, true, null, 2, false);
                    gpuSurf.Root.Measure(new Size(220, 140));
                    gpuSurf.Root.Arrange(new Rect(0, 0, 220, 140));
                    gpuSurf.Root.UpdateLayout();
                    var rtb1 = new RenderTargetBitmap(220, 140, 96, 96, PixelFormats.Pbgra32);
                    rtb1.Render(gpuSurf.Root);
                    byte[] p1 = new byte[220 * 140 * 4];
                    rtb1.CopyPixels(p1, 220 * 4, 0);

                    // Simulate drag without tearing down shader
                    gpuSurf.SetDraggingPreview(true);
                    gpuSurf.UpdateGpuRect(210, 110, 220, 140, null);
                    gpuSurf.Root.UpdateLayout();
                    var rtb2 = new RenderTargetBitmap(220, 140, 96, 96, PixelFormats.Pbgra32);
                    rtb2.Render(gpuSurf.Root);
                    byte[] p2 = new byte[220 * 140 * 4];
                    rtb2.CopyPixels(p2, 220 * 4, 0);

                    int diffCount = 0;
                    for (int i = 0; i < p1.Length; i += 4)
                    {
                        if (Math.Abs(p1[i] - p2[i]) > 15 || Math.Abs(p1[i + 2] - p2[i + 2]) > 15) diffCount++;
                    }
                    Check(diffCount > 1500, "GPU ShaderEffect updates live refraction dynamically across drag coordinates (diffPixels=" + diffCount + ")");
                }
                finally
                {
                    SharedWallpaperTextureHub.ClearTestOverride();
                }

                // Verify ZoneFrameWindow pure transparent vector rim in WPF fallback mode (zero baked ImageBrush!)
                ZoneFrameWindow.ForceWpfFallbackForTest = true;
                try
                {
                    var zAur = new ZoneFrameWindow(z, zr, zm, 3, "aurora", null, null);
                    try
                    {
                        var bodyGrid = zAur.Content as Grid;
                        Check(!zAur.IsNativeDCompActive && bodyGrid != null && bodyGrid.Children.Count >= 2,
                            "ZoneFrameWindow WPF fallback aurora builds clean pure-vector transparent rim");
                    }
                    finally { zAur.Close(); }
                }
                finally
                {
                    ZoneFrameWindow.ForceWpfFallbackForTest = false;
                }

                if (NativeGlassInterop.IsZoneDCompSupported)
                {
                    var zDComp = new ZoneFrameWindow(z, zr, zm, 4, "liquid", null, null);
                    try
                    {
                        Check(zDComp.IsNativeDCompActive && zDComp.GetFrameHwnd() != IntPtr.Zero && zDComp.Content == null,
                            "ZoneFrameWindow uses native DirectComposition HWND with zero WPF visual tree when DComp is supported");
                    }
                    finally { zDComp.Close(); }
                }
            }
            finally
            {
                if (sandbox.Exists) try { sandbox.Delete(true); } catch { }
            }
        }

        private static void TestPhase7VisualAndPerfOptimizations()
        {
            // 1. Pass 1: SharedWallpaperTextureHub dirty-frame signature skip
            try
            {
                int w = 64, h = 64;
                byte[] frameA = new byte[w * h * 4];
                byte[] frameB = new byte[w * h * 4];
                for (int i = 0; i < frameA.Length; i += 4)
                {
                    frameA[i] = 40; frameA[i + 1] = 120; frameA[i + 2] = 220; frameA[i + 3] = 255;
                    frameB[i] = 220; frameB[i + 1] = 80; frameB[i + 2] = 30; frameB[i + 3] = 255;
                }
                SharedWallpaperTextureHub.SetTestWallpaperBuffer(frameA, w, h);
                bool firstSkip = SharedWallpaperTextureHub.ShouldSkipUnchangedFrame(frameA, w, h, 0, 0, w, h);
                bool secondSkip = SharedWallpaperTextureHub.ShouldSkipUnchangedFrame(frameA, w, h, 0, 0, w, h);
                bool changedSkip = SharedWallpaperTextureHub.ShouldSkipUnchangedFrame(frameB, w, h, 0, 0, w, h);
                Check(!firstSkip && secondSkip && !changedSkip,
                    "SharedWallpaperTextureHub dirty-frame signature skips unchanged frames and accepts changed frames");
            }
            finally
            {
                SharedWallpaperTextureHub.ClearTestOverride();
            }

            // 2. GPU hollow ZoneFrameWindow shader compilation, boot zero-black-box guard & drag sync
            Check(LiquidGlassShaderEffect.IsZoneSupported,
                "LiquidGlassShaderEffect ZoneHlslSource ps_2_0 compiles cleanly via d3dcompiler_47.dll");
            var z = new DesktopZoneConfig { Id = "tools", Name = "效率工具", Accent = "#38BDF8", StartCol = 1, StartRow = 1, Cols = 3, Rows = 2 };
            var zr = new ZonePixelRect { FrameLeft = 120, FrameTop = 120, FrameWidth = 300, FrameHeight = 220, ContentLeft = 128, ContentTop = 148, StepX = 80, StepY = 90, HeaderHeight = 24 };
            var zm = new DesktopMetrics { DpiScaleX = 1.0, DpiScaleY = 1.0 };
            SharedWallpaperTextureHub.ClearTestOverride();
            var zCold = new ZoneFrameWindow(z, zr, zm, 2, "liquid", null, null);
            try
            {
                if (zCold.IsNativeDCompActive)
                {
                    Check(zCold.IsGpuZoneVisible,
                        "ZoneFrameWindow native DComp renders deterministic translucent Liquid Glass immediately without waiting for wallpaper texture");
                }
                else
                {
                    Check(!zCold.IsGpuZoneVisible,
                        "ZoneFrameWindow hides GPU shader rect before SharedWallpaperTextureHub is ready (zero boot black box)");
                }
                byte[] tex = new byte[128 * 128 * 4];
                for (int i = 0; i < tex.Length; i += 4)
                {
                    tex[i] = 200; tex[i + 1] = 160; tex[i + 2] = 90; tex[i + 3] = 255;
                }
                SharedWallpaperTextureHub.SetTestWallpaperBuffer(tex, 128, 128);
                zCold.UpdateGpuRectForScreenPx(120, 120);
                Check(zCold.IsGpuZoneVisible,
                    "ZoneFrameWindow activates hollow GPU liquid glass rect once SharedWallpaperTextureHub has texture");
            }
            finally
            {
                SharedWallpaperTextureHub.ClearTestOverride();
                zCold.Close();
            }

            // 4. IconService native system Shell CLSID entries + concurrent STA extraction
            var sysEntries = IconService.GetNativeSystemShellEntries();
            Check(sysEntries != null && sysEntries.Count == 5 && sysEntries.Any(e => e.Id == "thispc") && sysEntries.Any(e => e.Id == "recycle"),
                "IconService.GetNativeSystemShellEntries provides all 5 Windows native Shell CLSID entries");

            var shellIconTasks = sysEntries.Select(e => IconService.GetNativeShellEntryIconAsync(e)).ToArray();
            Task.WaitAll(shellIconTasks);
            Check(shellIconTasks.All(t => t.Result != null && t.Result.PixelWidth >= 32),
                "IconService.GetNativeShellEntryIconAsync extracts all 5 native Shell CLSID icons concurrently on STA worker");

            DirectoryInfo sandbox = Directory.CreateDirectory(Path.Combine(Path.GetTempPath(), "DeskPilot_Phase7_" + Guid.NewGuid().ToString("N")));
            try
            {
                var eng = new DesktopEngine(sandbox.FullName);

                // 5. TopSystemBar collision avoidance with DynamicIsland
                eng.Config.TopSystemBar.Enabled = true;
                eng.Config.TopSystemBar.HorizontalOffsetPx = 0;
                eng.Config.TopSystemBar.TopMarginPx = 14;
                eng.Config.DynamicIsland.Enabled = false;
                var topBar = new TopSystemBarWindow(eng, null, null);
                try
                {
                    topBar.ApplyPosition();
                    double topAlone = topBar.Top;
                    eng.Config.DynamicIsland.Enabled = true;
                    eng.Config.DynamicIsland.Expanded = false;
                    eng.Config.DynamicIsland.HorizontalOffsetPx = 0;
                    eng.Config.DynamicIsland.TopMarginPx = 10;
                    topBar.ApplyPosition();
                    double topCollapsedIsland = topBar.Top;
                    eng.Config.DynamicIsland.Expanded = true;
                    topBar.ApplyPosition();
                    double topExpandedIsland = topBar.Top;
                    Check(topCollapsedIsland > topAlone + 20.0 && topExpandedIsland > topCollapsedIsland + 100.0,
                        "TopSystemBarWindow.ApplyPosition automatically shifts down to avoid collapsed and expanded DynamicIsland");
                }
                finally { topBar.Close(); }

                // 6. NativeWallpaperEngine discovers expanded 5 built-in packs
                string repoWallpapers = null;
                DirectoryInfo probeDir = new DirectoryInfo(AppDomain.CurrentDomain.BaseDirectory);
                for (int up = 0; up < 7 && probeDir != null; up++, probeDir = probeDir.Parent)
                {
                    string cand = Path.Combine(probeDir.FullName, "wallpapers");
                    if (Directory.Exists(cand)) { repoWallpapers = cand; break; }
                }
                var packs = NativeWallpaperEngine.DiscoverNativePacks(repoWallpapers);
                Check(packs != null && packs.Count >= 5,
                    "NativeWallpaperEngine.DiscoverNativePacks discovers expanded built-in shader packs (count=" + (packs != null ? packs.Count : 0) + ")");

                // 7. Regression: DesktopEngine.ResolveZoneOverlaps guarantees 0 overlapping cells even with mixed CustomPosition zones
                var overlapZones = new List<DesktopZoneConfig>
                {
                    new DesktopZoneConfig { Id = "system", Name = "系统原生", StartCol = 11, StartRow = 0, Cols = 3, Rows = 1, CustomPosition = true },
                    new DesktopZoneConfig { Id = "ecommerce", Name = "电商", StartCol = 0, StartRow = 0, Cols = 3, Rows = 1, CustomPosition = true },
                    new DesktopZoneConfig { Id = "design", Name = "设计", StartCol = 0, StartRow = 3, Cols = 3, Rows = 2, CustomPosition = true },
                    new DesktopZoneConfig { Id = "dev", Name = "研发", StartCol = 0, StartRow = 4, Cols = 5, Rows = 2, CustomPosition = true },
                    new DesktopZoneConfig { Id = "tools", Name = "工具", StartCol = 20, StartRow = 1, Cols = 5, Rows = 3, CustomPosition = true },
                    new DesktopZoneConfig { Id = "social", Name = "社交", StartCol = 20, StartRow = 1, Cols = 4, Rows = 3, CustomPosition = false }
                };
                DesktopEngine.ResolveZoneOverlaps(overlapZones, 25, 10);
                var usedCells = new HashSet<string>();
                bool anyCellCollision = false;
                foreach (var oz in overlapZones)
                {
                    for (int rr = oz.StartRow; rr < oz.StartRow + oz.Rows; rr++)
                    {
                        for (int cc = oz.StartCol; cc < oz.StartCol + oz.Cols; cc++)
                        {
                            if (!usedCells.Add(cc + "," + rr)) anyCellCollision = true;
                        }
                    }
                }
                var resolvedSocial = overlapZones.First(x => x.Id == "social");
                var resolvedDev = overlapZones.First(x => x.Id == "dev");
                Check(!anyCellCollision && resolvedSocial.StartRow >= 4 && resolvedSocial.StartCol >= 12 && resolvedDev.StartRow >= 5,
                    "DesktopEngine.ResolveZoneOverlaps separates colliding left/right zones cleanly with 0 cell overlap");

                // 8. Global Lume Liquid Glass fresh defaults + one-time non-destructive legacy upgrade migration
                var freshCfg = new DeskPilotConfig();
                Check(freshCfg.GlobalGlassVersion == 1
                    && freshCfg.ZoneFrameStyle == "liquid"
                    && freshCfg.Dock.Style == "liquid"
                    && freshCfg.TopSystemBar.Style == "liquid"
                    && freshCfg.Widgets.MaterialStyle == "liquid"
                    && freshCfg.RadialMenu.MaterialStyle == "liquid"
                    && freshCfg.DynamicIsland.Skin == "liquid"
                    && freshCfg.GlassBackdropQuality == "balanced",
                    "Fresh DeskPilotConfig defaults globally to Lume Liquid Glass across all surfaces");

                Check(DeskPilotConfig.NormalizeGlassBackdropQuality(null) == "balanced"
                    && DeskPilotConfig.NormalizeGlassBackdropQuality("") == "balanced"
                    && DeskPilotConfig.NormalizeGlassBackdropQuality("unknown") == "balanced"
                    && DeskPilotConfig.NormalizeGlassBackdropQuality(" PERFORMANCE ") == "performance"
                    && DeskPilotConfig.NormalizeGlassBackdropQuality("640x360") == "performance"
                    && DeskPilotConfig.NormalizeGlassBackdropQuality("balanced") == "balanced"
                    && DeskPilotConfig.NormalizeGlassBackdropQuality("1280x720") == "balanced"
                    && DeskPilotConfig.NormalizeGlassBackdropQuality("ULTRA") == "ultra"
                    && DeskPilotConfig.NormalizeGlassBackdropQuality("1920x1080") == "ultra",
                    "DeskPilotConfig.NormalizeGlassBackdropQuality maps aliases and invalid values safely");

                Check(DeskPilotConfig.GetGlassBackdropMaxSize("performance") == (640, 360)
                    && DeskPilotConfig.FormatGlassBackdropMaxSize("performance") == "640x360"
                    && DeskPilotConfig.GetGlassBackdropMaxSize("balanced") == (1280, 720)
                    && DeskPilotConfig.FormatGlassBackdropMaxSize("balanced") == "1280x720"
                    && DeskPilotConfig.GetGlassBackdropMaxSize("ultra") == (1920, 1080)
                    && DeskPilotConfig.FormatGlassBackdropMaxSize("ultra") == "1920x1080"
                    && DeskPilotConfig.FormatGlassBackdropMaxSize(null) == "1280x720",
                    "DeskPilotConfig glass backdrop max size helpers match 640x360 / 1280x720 / 1920x1080 contract");

                string migDir = Path.Combine(sandbox.FullName, "mig_glass");
                Directory.CreateDirectory(migDir);
                var migEng = new DesktopEngine(migDir);
                var legacyCfg = new DeskPilotConfig
                {
                    GlobalGlassVersion = 0,
                    ZoneFrameStyle = "hud",
                    ShowDesktopZoneFrames = true,
                    Zones = new List<DesktopZoneConfig>
                    {
                        new DesktopZoneConfig { Id = "dev", Name = "研发", StartCol = 0, StartRow = 1, Cols = 4, Rows = 2 }
                    }
                };
                legacyCfg.Dock.Style = "reflection";
                legacyCfg.DynamicIsland.Skin = "obsidian";
                legacyCfg.Widgets.MaterialStyle = "matte";
                JsonStore.Save(migEng.ConfigPath, legacyCfg);

                migEng.ReloadConfigForTest();
                Check(migEng.Config.GlobalGlassVersion == 1
                    && migEng.Config.ZoneFrameStyle == "liquid"
                    && migEng.Config.Dock.Style == "liquid"
                    && migEng.Config.TopSystemBar.Style == "liquid"
                    && migEng.Config.Widgets.MaterialStyle == "liquid"
                    && migEng.Config.DynamicIsland.Skin == "liquid",
                    "Legacy config (GlobalGlassVersion=0) upgrades cleanly once to global Liquid Glass");

                // After migration, manual user choice must be preserved on next load
                migEng.Config.ZoneFrameStyle = "obsidian";
                migEng.Config.DynamicIsland.Skin = "aurora";
                migEng.Config.GlassBackdropQuality = "ultra";
                migEng.SaveConfig();
                var reloadEng = new DesktopEngine(migDir);
                reloadEng.ReloadConfigForTest();
                Check(reloadEng.Config.GlobalGlassVersion == 1
                    && reloadEng.Config.ZoneFrameStyle == "obsidian"
                    && reloadEng.Config.DynamicIsland.Skin == "aurora"
                    && reloadEng.Config.GlassBackdropQuality == "ultra",
                    "Post-migration manual glass style & GlassBackdropQuality ('ultra') choices are strictly preserved across restarts");

                reloadEng.Config.GlassBackdropQuality = "invalid_preset";
                JsonStore.Save(reloadEng.ConfigPath, reloadEng.Config);
                reloadEng.ReloadConfigForTest();
                Check(reloadEng.Config.GlassBackdropQuality == "balanced",
                    "Invalid GlassBackdropQuality in config.json normalizes to 'balanced' on reload");

                // 11. SystemMediaService multi-session prioritization & equality deduplication
                var pausedChrome = new SystemMediaSnapshot { HasSession = true, IsPlaying = false, Title = "Paused Video", Artist = "YouTube", SourceApp = "chrome.exe" };
                var playingKuGou = new SystemMediaSnapshot { HasSession = true, IsPlaying = true, Title = "Come As You Are", Artist = "Nirvana", SourceApp = "KuGou.exe" };
                var picked = SystemMediaService.SelectBestSnapshot(new[] { pausedChrome, playingKuGou });
                Check(picked == playingKuGou && !pausedChrome.SameContentAs(playingKuGou),
                    "SystemMediaService prefers actively playing session over paused browser session");

                // 12. Show Desktop / Alt+Tab -> Desktop overlay Z-order state machine & shell transient class filtering
                Check(Win32Desktop.IsShellTransientOrSystemClass("MultitaskingViewFrame")
                    && Win32Desktop.IsShellTransientOrSystemClass("TaskSwitcherWnd")
                    && Win32Desktop.IsShellTransientOrSystemClass("XamlExplorerHostIslandWindow")
                    && Win32Desktop.IsShellTransientOrSystemClass("TaskListThumbnailWnd")
                    && !Win32Desktop.IsShellTransientOrSystemClass("Chrome_WidgetWin_1")
                    && !Win32Desktop.IsShellTransientOrSystemClass("CabinetWClass"),
                    "Win32Desktop excludes Alt+Tab / shell transient windows while preserving normal app detection");

                Check(Win32Desktop.ComputeNextShowDesktopMode(false, true, false, false, true)
                    && Win32Desktop.ComputeNextShowDesktopMode(false, true, false, true, false)
                    && !Win32Desktop.ComputeNextShowDesktopMode(true, true, true, true, false)
                    && Win32Desktop.ComputeNextShowDesktopMode(true, true, false, false, false)
                    && !Win32Desktop.ShouldPromoteOverlaysForShowDesktop(true, false, false)
                    && Win32Desktop.ShouldPromoteOverlaysForShowDesktop(true, true, false)
                    && Win32Desktop.ShouldPromoteOverlaysForShowDesktop(true, false, true)
                    && !Win32Desktop.ShouldPromoteOverlaysForShowDesktop(false, true, true),
                    "Win32Desktop Show Desktop state machine activates on Alt+Tab->Desktop / Win+D, only promotes TOPMOST when WorkerW is actually raised, and exits when any normal app rises above host");

                // 13. Regression: SetOverlayBoundsDipAtomic syncs WPF ActualWidth/ActualHeight & Content.RenderSize on already-Show()n offscreen AllowsTransparency + NoResize window
                var boundsContent = new Border
                {
                    Background = Brushes.Transparent,
                    HorizontalAlignment = HorizontalAlignment.Stretch,
                    VerticalAlignment = VerticalAlignment.Stretch
                };
                var boundsWin = new Window
                {
                    WindowStyle = WindowStyle.None,
                    AllowsTransparency = true,
                    Background = Brushes.Transparent,
                    ResizeMode = ResizeMode.NoResize,
                    ShowInTaskbar = false,
                    ShowActivated = false,
                    Left = -32000,
                    Top = -32000,
                    Width = 220,
                    Height = 60,
                    Content = boundsContent
                };
                try
                {
                    boundsWin.Show();
                    boundsWin.Dispatcher.Invoke(DispatcherPriority.Render, new Action(delegate { }));
                    boundsWin.UpdateLayout();

                    Win32Desktop.SetOverlayBoundsDipAtomic(boundsWin, -32000, -32000, 760, 240);
                    boundsWin.Dispatcher.Invoke(DispatcherPriority.Render, new Action(delegate { }));
                    boundsWin.UpdateLayout();
                    bool expandedOk = Math.Abs(boundsWin.ActualWidth - 760) < 1.5
                        && Math.Abs(boundsWin.ActualHeight - 240) < 1.5
                        && Math.Abs(boundsContent.RenderSize.Width - 760) < 1.5
                        && Math.Abs(boundsContent.RenderSize.Height - 240) < 1.5;

                    Win32Desktop.SetOverlayBoundsDipAtomic(boundsWin, -32000, -32000, 260, 72);
                    boundsWin.Dispatcher.Invoke(DispatcherPriority.Render, new Action(delegate { }));
                    boundsWin.UpdateLayout();
                    bool shrunkOk = Math.Abs(boundsWin.ActualWidth - 260) < 1.5
                        && Math.Abs(boundsWin.ActualHeight - 72) < 1.5
                        && Math.Abs(boundsContent.RenderSize.Width - 260) < 1.5
                        && Math.Abs(boundsContent.RenderSize.Height - 72) < 1.5;

                    Check(expandedOk && shrunkOk,
                        "Win32Desktop.SetOverlayBoundsDipAtomic expands & shrinks Shown offscreen AllowsTransparency+NoResize Window without Content clipping ("
                        + boundsWin.ActualWidth.ToString("0.#") + "x" + boundsWin.ActualHeight.ToString("0.#") + ")");
                }
                finally { boundsWin.Close(); }

                // 14. Regression: PreparePopupEntrance arms Opacity=0 & Scale<1 BEFORE Show() so WS_EX_LAYERED popups never flash full-opacity on Frame 1
                var popTarget = new Grid { Opacity = 0.99 };
                var popWin = new Window
                {
                    WindowStyle = WindowStyle.None,
                    AllowsTransparency = true,
                    Background = Brushes.Transparent,
                    ShowInTaskbar = false,
                    ShowActivated = false,
                    Left = -32000,
                    Top = -32000,
                    Width = 200,
                    Height = 120,
                    Content = popTarget
                };
                try
                {
                    LiquidGlassChrome.PreparePopupEntrance(popWin, popTarget, new Point(0.5, 0.5));
                    var preScale = popTarget.RenderTransform as ScaleTransform
                        ?? (popTarget.RenderTransform as TransformGroup)?.Children.OfType<ScaleTransform>().FirstOrDefault();
                    Check(popTarget.Opacity == 0.0 && preScale != null && preScale.ScaleX < 1.0 && preScale.ScaleY < 1.0,
                        "LiquidGlassChrome.PreparePopupEntrance arms zero-opacity scaled state BEFORE Show() to eliminate popup open flicker");
                }
                finally { popWin.Close(); }

                ImageResources.TrimHidden();
                Check(ZoneFrameWindow.ActiveDragHandleWindowCount == 0,
                    "ZoneFrameWindow starts with 0 drag handle windows when no zones are open");
                var sixFrames = new List<ZoneFrameWindow>();
                try
                {
                    for (int i = 0; i < 6; i++)
                    {
                        var fz = new DesktopZoneConfig
                        {
                            Id = "z" + i,
                            Name = "分区" + i,
                            Accent = "#38BDF8",
                            StartCol = (i % 3) * 4,
                            StartRow = (i / 3) * 3,
                            Cols = 4,
                            Rows = 3
                        };
                        var fzr = new ZonePixelRect
                        {
                            FrameLeft = 40 + (i % 3) * 320,
                            FrameTop = 40 + (i / 3) * 240,
                            FrameWidth = 300,
                            FrameHeight = 220,
                            ContentLeft = 48 + (i % 3) * 320,
                            ContentTop = 68 + (i / 3) * 240,
                            StepX = 76,
                            StepY = 98,
                            HeaderHeight = 24
                        };
                        sixFrames.Add(new ZoneFrameWindow(fz, fzr, zm, 2, "liquid", null, null));
                    }
                    Check(ZoneFrameWindow.ActiveDragHandleWindowCount == 1,
                        "6 ZoneFrameWindows share exactly 1 global reusable ZoneDragHandleWindow");

                    bool attachFirst = ZoneFrameWindow.TryAttachSharedDragHandleForTest(sixFrames[0]);
                    bool attachFourth = ZoneFrameWindow.TryAttachSharedDragHandleForTest(sixFrames[3]);
                    Check(attachFirst && attachFourth && ZoneFrameWindow.ActiveDragHandleWindowCount == 1,
                        "ZoneDragHandleWindow switches cleanly between ZoneFrameWindows without spawning extra windows");
                }
                finally
                {
                    foreach (var f in sixFrames)
                    {
                        try { f.Close(); } catch { }
                    }
                }
                Check(ZoneFrameWindow.ActiveDragHandleWindowCount == 0,
                    "Closing all 6 ZoneFrameWindows destroys the global reusable ZoneDragHandleWindow cleanly (count == 0)");

                // WinRust dual-mode compatibility math & launch resolution tests (zero OS side effects)
                var scr1080 = new PixelRect(0, 0, 1920, 1080);
                var fullWa = new PixelRect(0, 0, 1920, 1080);

                var extTopBar = WinRustCompat.ClassifyExternalBar(new PixelRect(0, 0, 1920, 42), scr1080);
                Check(extTopBar.IsActive && extTopBar.Edge == ExternalBarEdge.Top && extTopBar.ThicknessPx == 42,
                    "WinRustCompat classifies top-docked WinRust topbar accurately");
                var waAfterTop = WinRustCompat.ApplyExternalBarAvoidance(fullWa, scr1080, extTopBar);
                Check(waAfterTop.Top == 42 && waAfterTop.Height == 1038 && WinRustCompat.ComputeBottomDockAvoidancePx(scr1080, extTopBar, 6) == 0,
                    "WinRustCompat insets WorkArea below top-docked topbar while keeping bottom Dock inset at 0px");

                var botBar = WinRustCompat.ClassifyExternalBar(new PixelRect(0, 1032, 1920, 48), scr1080);
                Check(botBar.IsActive && botBar.Edge == ExternalBarEdge.Bottom && botBar.ThicknessPx == 48,
                    "WinRustCompat classifies bottom-docked WinRust topbar accurately");
                var waAfterBot = WinRustCompat.ApplyExternalBarAvoidance(fullWa, scr1080, botBar);
                Check(waAfterBot.Bottom == 1032 && WinRustCompat.ComputeBottomDockAvoidancePx(scr1080, botBar, 6) == 54,
                    "WinRustCompat lifts bottom Dock cleanly above bottom-docked topbar");

                var badHuge = WinRustCompat.ClassifyExternalBar(new PixelRect(0, 0, 1920, 900), scr1080);
                Check(!badHuge.IsActive && WinRustCompat.ApplyExternalBarAvoidance(fullWa, scr1080, badHuge).Height == 1080,
                    "WinRustCompat rejects non-taskbar oversized windows cleanly");

                string fn, args;
                WinRustCompat.ResolveFolderOpenCommand(@"D:\Projects\Demo", @"C:\Program Files\rust-explorer\rust-explorer.exe", out fn, out args);
                Check(fn.EndsWith("rust-explorer.exe", StringComparison.OrdinalIgnoreCase) && args == "\"D:\\Projects\\Demo\"",
                    "WinRustCompat opens real directories in WinRust Explorer when present");
                DateTime t0 = new DateTime(2026, 12, 25, 3, 40, 0, DateTimeKind.Utc);
                Check(!WinRustCompat.ShouldReapZombieProcess(true, t0, t0.AddSeconds(30), 15.0)
                    && !WinRustCompat.ShouldReapZombieProcess(false, t0, t0.AddSeconds(10), 15.0)
                    && WinRustCompat.ShouldReapZombieProcess(false, t0, t0.AddSeconds(16), 15.0),
                    "WinRustCompat reaps only windowless zombie rust-settings processes past 15s grace period");
                WinRustCompat.ResolveFolderOpenCommand("shell:RecycleBinFolder", @"C:\Program Files\rust-explorer\rust-explorer.exe", out fn, out args);
                Check(fn.EndsWith("rust-explorer.exe", StringComparison.OrdinalIgnoreCase) && args == "--bin",
                    "WinRustCompat routes Recycle Bin to WinRust Explorer --bin when installed");
                WinRustCompat.ResolveRecycleBinCommand(null, out fn, out args);
                Check(fn == "explorer.exe" && args == "shell:RecycleBinFolder",
                    "WinRustCompat falls back to native explorer.exe for Recycle Bin when WinRust is absent");
                WinRustCompat.ResolveFolderOpenCommand("shell:ControlPanelFolder", @"C:\Program Files\rust-explorer\rust-explorer.exe", out fn, out args);
                Check(fn == "explorer.exe" && args == "shell:ControlPanelFolder",
                    "WinRustCompat preserves native explorer.exe for other virtual shell CLSIDs");
                WinRustCompat.ResolveRevealCommand(@"D:\Projects\Demo\a.txt", @"C:\Program Files\winrust-files\rs-files.exe", out fn, out args);
                Check(fn.EndsWith("rs-files.exe", StringComparison.OrdinalIgnoreCase) && args == "/select,\"D:\\Projects\\Demo\\a.txt\"",
                    "WinRustCompat forwards /select reveal arguments to WinRust Explorer");
                WinRustCompat.ResolveThisPcCommand(@"C:\Program Files\rust-explorer\rust-explorer.exe", out fn, out args);
                Check(fn.EndsWith("rust-explorer.exe", StringComparison.OrdinalIgnoreCase) && args == "shell:MyComputerFolder",
                    "WinRustCompat opens This PC (shell:MyComputerFolder) in WinRust Explorer when installed");
                WinRustCompat.ResolveThisPcCommand(null, out fn, out args);
                Check(fn == "explorer.exe" && args == "shell:MyComputerFolder",
                    "WinRustCompat falls back to native MyComputerFolder when WinRust is absent");
                WinRustCompat.ResolveNativeShellEntryCommand("thispc", "explorer.exe", "shell:MyComputerFolder", @"C:\Program Files\rust-explorer\rust-explorer.exe", out fn, out args);
                Check(fn.EndsWith("rust-explorer.exe", StringComparison.OrdinalIgnoreCase) && args == "shell:MyComputerFolder",
                    "WinRustCompat routes native shell entry 'thispc' to WinRust Explorer");
                WinRustCompat.ResolveNativeShellEntryCommand("recycle", "explorer.exe", "shell:RecycleBinFolder", @"C:\Program Files\rust-explorer\rust-explorer.exe", out fn, out args);
                Check(fn.EndsWith("rust-explorer.exe", StringComparison.OrdinalIgnoreCase) && args == "--bin",
                    "WinRustCompat routes native shell entry 'recycle' to WinRust Explorer --bin");
                WinRustCompat.ResolveNativeShellEntryCommand("user", "explorer.exe", "\"C:\\Users\\Administrator\"", @"C:\Program Files\rust-explorer\rust-explorer.exe", out fn, out args);
                Check(fn.EndsWith("rust-explorer.exe", StringComparison.OrdinalIgnoreCase) && args == "\"C:\\Users\\Administrator\"",
                    "WinRustCompat routes native shell entry 'user' to WinRust Explorer");
                WinRustCompat.ResolveNativeShellEntryCommand("control", "control.exe", "", @"C:\Program Files\rust-explorer\rust-explorer.exe", out fn, out args);
                Check(fn == "control.exe" && args == "",
                    "WinRustCompat keeps Control Panel on control.exe");
                WinRustCompat.ResolveNativeShellEntryCommand("network", "explorer.exe", "shell:NetworkPlacesFolder", @"C:\Program Files\rust-explorer\rust-explorer.exe", out fn, out args);
                Check(fn == "explorer.exe" && args == "shell:NetworkPlacesFolder",
                    "WinRustCompat keeps NetworkPlacesFolder on native explorer.exe");
                WinRustCompat.ResolveSettingsCommand(@"C:\Program Files\rust-settings\rust-settings.exe", out fn, out args);
                Check(fn.EndsWith("rust-settings.exe", StringComparison.OrdinalIgnoreCase) && args == "",
                    "WinRustCompat prefers WinRust Settings when installed and falls back cleanly otherwise");
                WinRustCompat.ResolveSettingsCommand(null, out fn, out args);
                Check(fn == "ms-settings:" && args == "",
                    "WinRustCompat falls back to native ms-settings: when WinRust Settings is absent");

                // WinRust topbar live-beauty mapping & ClipboardX dual-mode hotkey/yield tests
                int wrAutoHide, wrAlignLeft, wrOpacity;
                WinRustCompat.ComputeWinRustBarSyncValues(
                    new TaskbarBeautyConfig { Enabled = true, Style = "transparent", BackgroundAlpha = 45, CenterIcons = true, AutoHideTaskbar = true },
                    out wrAutoHide, out wrAlignLeft, out wrOpacity);
                Check(wrAutoHide == 1 && wrAlignLeft == 0 && wrOpacity == 0,
                    "WinRustCompat maps transparent + centered + auto-hide TaskbarBeauty cleanly to WinRust topbar");

                WinRustCompat.ComputeWinRustBarSyncValues(
                    new TaskbarBeautyConfig { Enabled = true, Style = "blur", BackgroundAlpha = 128, CenterIcons = false, AutoHideTaskbar = false },
                    out wrAutoHide, out wrAlignLeft, out wrOpacity);
                Check(wrAutoHide == 0 && wrAlignLeft == 1 && wrOpacity >= 48 && wrOpacity <= 52,
                    "WinRustCompat maps blur + left-aligned + non-autohide TaskbarBeauty accurately to WinRust topbar");

                Check(WinRustCompat.ResolveAutoHideSyncValue(1, "2\n") == 2
                    && WinRustCompat.ResolveAutoHideSyncValue(1, "0") == 1
                    && WinRustCompat.ResolveAutoHideSyncValue(1, null) == 1
                    && WinRustCompat.ResolveAutoHideSyncValue(0, "2") == 0,
                    "WinRustCompat preserves WinRust Smart auto-hide (2) when DeskPilot enables auto-hide and resets cleanly on disable");

                Check(WinRustCompat.ShouldYieldClipboardHotkey("Alt+V", true)
                    && !WinRustCompat.ShouldYieldClipboardHotkey("Alt+V", false)
                    && !WinRustCompat.ShouldYieldClipboardHotkey("Ctrl+Shift+V", true),
                    "WinRustCompat yields Alt+V only when ClipboardX is active while preserving Ctrl+Shift+V handoff");

                Check(WinRustCompat.ShouldSuspendBuiltInClipboardCapture(true, true)
                    && WinRustCompat.ShouldSuspendBuiltInClipboardCapture(false, false)
                    && !WinRustCompat.ShouldSuspendBuiltInClipboardCapture(true, false),
                    "WinRustCompat suspends built-in clipboard listener & cache whenever disabled or ClipboardX owns clipboard sovereignty");

                Check(!DesktopQuickHideService.ShouldTriggerDesktopDoubleClick(false, true, 120, 500, 0, 0)
                    && !DesktopQuickHideService.ShouldTriggerDesktopDoubleClick(true, false, 120, 500, 0, 0)
                    && DesktopQuickHideService.ShouldTriggerDesktopDoubleClick(true, true, 120, 500, 2, 3),
                    "DesktopQuickHideService requires BOTH clicks to synchronously hit desktop surface (blocks tray/popup close false unhides)");

                // RunningAppLinker: single-instance/tray-reuse vs multi-window classification & WeChat 4.0 hidden main window detection
                Check(RunningAppLinker.ClassifyAppPolicy("Weixin") == AppInstancePolicy.SingleInstanceTrayReuse
                    && RunningAppLinker.ClassifyAppPolicy("WeChat.exe") == AppInstancePolicy.SingleInstanceTrayReuse
                    && RunningAppLinker.ClassifyAppPolicy("QQ") == AppInstancePolicy.SingleInstanceTrayReuse
                    && RunningAppLinker.ClassifyAppPolicy("Steam") == AppInstancePolicy.SingleInstanceTrayReuse
                    && RunningAppLinker.ClassifyAppPolicy("chrome") == AppInstancePolicy.MultiWindowReuse
                    && RunningAppLinker.ClassifyAppPolicy("Photoshop") == AppInstancePolicy.MultiWindowReuse,
                    "RunningAppLinker distinguishes single-instance/tray apps from multi-window apps accurately");

                Check(RunningAppLinker.IsLikelyHiddenMainWindow("Qt51514QWindowIcon", "微信", 1030, 732, unchecked((int)0x86C70000), 0x100)
                    && !RunningAppLinker.IsLikelyHiddenMainWindow("Qt51514QWindowIcon", "Weixin", 176, 199, unchecked((int)0x86CF0000), 0x100)
                    && !RunningAppLinker.IsLikelyHiddenMainWindow("Qt51514WxTrayIconMessageWindowClass", "WxTrayIconMessageWindow", 1440, 789, 0x04C00000, 0x100)
                    && !RunningAppLinker.IsLikelyHiddenMainWindow("IME", "Default IME", 400, 400, 0x00C00000, 0),
                    "RunningAppLinker matches WeChat 4.0 tray-hidden main window while filtering sub-popups & tray message windows");

                var aliasMap = new Dictionary<string, IntPtr>(StringComparer.OrdinalIgnoreCase) { { "Weixin", new IntPtr(0x505AA) } };
                Check(RunningAppLinker.ContainsRunningExe(aliasMap, "WeChat") && RunningAppLinker.ContainsRunningExe(aliasMap, "Weixin"),
                    "RunningAppLinker.ContainsRunningExe resolves WeChat/Weixin aliases cleanly");

                // DetachedProcessLauncher: shell parent retargeting + Explorer COM IShellDispatch2 resolution
                string cmdExe = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.System), "cmd.exe");
                Check(DetachedProcessLauncher.BuildCommandLine(@"C:\Program Files\App\a.exe", "--bin") == "\"C:\\Program Files\\App\\a.exe\" --bin"
                    && DetachedProcessLauncher.BuildCommandLine(@"C:\App\a.exe", null) == "\"C:\\App\\a.exe\"",
                    "DetachedProcessLauncher.BuildCommandLine quotes executable paths cleanly");
                Check(DetachedProcessLauncher.IsDirectExecutablePath(cmdExe)
                    && !DetachedProcessLauncher.IsDirectExecutablePath("shell:RecycleBinFolder")
                    && !DetachedProcessLauncher.IsDirectExecutablePath(@"C:\NonExistent\app.lnk"),
                    "DetachedProcessLauncher.IsDirectExecutablePath distinguishes existing .exe binaries from URIs/shortcuts");

                uint shellPid = DetachedProcessLauncher.TryFindShellParentPid();
                Check(shellPid != 0 && shellPid != (uint)Environment.ProcessId,
                    "DetachedProcessLauncher.TryFindShellParentPid resolves live shell PID distinct from DeskPilot (" + shellPid + ")");

                uint spawnedPid = DetachedProcessLauncher.TryLaunchExecutableDetached(cmdExe, "/c ping -n 2 127.0.0.1 >nul", null, 0);
                uint observedParentPid = 0;
                if (spawnedPid != 0)
                {
                    try
                    {
                        observedParentPid = TryQueryParentPid(spawnedPid);
                    }
                    finally
                    {
                        try
                        {
                            using (var p = Process.GetProcessById((int)spawnedPid))
                            {
                                if (!p.HasExited) p.Kill();
                            }
                        }
                        catch { }
                    }
                }
                Check(spawnedPid != 0 && observedParentPid == shellPid && observedParentPid != (uint)Environment.ProcessId,
                    "DetachedProcessLauncher re-parents spawned .exe to shell PID (" + observedParentPid + " == " + shellPid + ", not self " + Environment.ProcessId + ")");

                object shellDisp;
                bool shellComOk = DetachedProcessLauncher.TryResolveExplorerShellDispatch(out shellDisp);
                try
                {
                    // On interactive Explorer desktop, COM resolution succeeds cleanly without throwing; under headless/no-Explorer, returns false safely.
                    bool explorerRunning = Process.GetProcessesByName("explorer").Length > 0;
                    Check(!explorerRunning || shellComOk,
                        "DetachedProcessLauncher resolves out-of-process Explorer IShellDispatch2 cleanly for .lnk/URI delegation");
                }
                finally
                {
                    if (shellDisp != null && Marshal.IsComObject(shellDisp))
                    {
                        try { Marshal.ReleaseComObject(shellDisp); } catch { }
                    }
                }

                // 16. Flagship WPF routing, Dock Launchpad/ControlCenter toggles, drag-reorder, shadow clipping guard, WE routing & instant Zone Map
                Check(ConsoleHostIpc.RequiresFlagshipWpfHostFromJson("{\"DynamicIsland\":{\"Enabled\":true}}")
                    && ConsoleHostIpc.RequiresFlagshipWpfHostFromJson("{\"DesktopOrganizer\":{\"Enabled\":true}}")
                    && ConsoleHostIpc.RequiresFlagshipWpfHostFromJson("{\"Dock\":{\"Enabled\":true}}")
                    && ConsoleHostIpc.RequiresFlagshipWpfHostFromJson("{\"ShowDesktopZoneFrames\":true,\"ZoneFrameStyle\":\"liquid\"}")
                    && !ConsoleHostIpc.RequiresFlagshipWpfHostFromJson("{\"ShowDesktopZoneFrames\":false,\"Dock\":{\"Enabled\":false}}"),
                    "ConsoleHostIpc.RequiresFlagshipWpfHostFromJson accurately routes flagship WPF surfaces and excludes bare config");

                var dockCfgTest = new DockBarConfig
                {
                    ShowLaunchpadButton = false,
                    ShowControlCenterButton = false,
                    Items = new List<DockItemConfig>
                    {
                        new DockItemConfig { Kind = "sys", Target = "thispc", Label = "此电脑" },
                        new DockItemConfig { Kind = "sys", Target = "power", Label = "电源菜单" }
                    }
                };
                bool nowOn;
                MainWindow.ToggleDockSystemCommand(dockCfgTest, "launchpad", "桌面启动台", out nowOn);
                Check(nowOn && dockCfgTest.ShowLaunchpadButton && dockCfgTest.Items[0].Target == "launchpad",
                    "ToggleDockSystemCommand enables Launchpad at Dock index 0 and syncs ShowLaunchpadButton");
                MainWindow.ToggleDockSystemCommand(dockCfgTest, "control_center", "控制中心", out nowOn);
                Check(nowOn && dockCfgTest.ShowControlCenterButton && dockCfgTest.Items[dockCfgTest.Items.Count - 1].Target == "control_center",
                    "ToggleDockSystemCommand enables ControlCenter at Dock tail and syncs ShowControlCenterButton");
                Check(MainWindow.ReorderDockItems(dockCfgTest.Items, 0, dockCfgTest.Items.Count)
                    && dockCfgTest.Items[dockCfgTest.Items.Count - 1].Target == "launchpad",
                    "ReorderDockItems supports drag-and-drop moves forward cleanly");
                Check(MainWindow.ReorderDockItems(dockCfgTest.Items, dockCfgTest.Items.Count - 1, 0)
                    && dockCfgTest.Items[0].Target == "launchpad",
                    "ReorderDockItems supports drag-and-drop moves backward cleanly");
                MainWindow.ToggleDockSystemCommand(dockCfgTest, "launchpad", "桌面启动台", out nowOn);
                Check(!nowOn && !dockCfgTest.ShowLaunchpadButton && !dockCfgTest.Items.Any(x => x.Target == "launchpad"),
                    "ToggleDockSystemCommand disables Launchpad cleanly without duplicates");

                Check(UiTheme.WindowShadowDark.BlurRadius + UiTheme.WindowShadowDark.ShadowDepth <= 16.0
                    && UiTheme.WindowShadowLight.BlurRadius + UiTheme.WindowShadowLight.ShadowDepth <= 16.0,
                    "UiTheme WindowShadow stays strictly inside MainWindow 16px margin (zero outer rectangular smear)");

                string fakeWeDir = Directory.CreateDirectory(Path.Combine(sandbox.FullName, "FakeRenderer")).FullName;
                string fakeWeExe = Path.Combine(fakeWeDir, "wallpaper64.exe");
                File.WriteAllText(fakeWeExe, "stub");
                File.WriteAllText(Path.Combine(fakeWeDir, "version.json"), "{\"version\":\"2.7.3\"}");
                var managedSt = new WeInstallStatus
                {
                    IsInstalled = true,
                    IsRenderer = true,
                    IsRustSceneCapable = true,
                    InstallDir = fakeWeDir,
                    ExePath = fakeWeExe,
                    EngineVersion = "2.7.3"
                };
                var webWp = new WeWallpaperItem { Type = "web", Title = "Web Demo" };
                var videoWp = new WeWallpaperItem { Type = "video", Title = "Video Demo" };
                var pkg22Wp = new WeWallpaperItem { Type = "scene", IsPkg = true, PkgVersion = 22, Title = "Scene 22" };
                var pkg25Wp = new WeWallpaperItem { Type = "scene", IsPkg = true, PkgVersion = 25, Title = "Scene 25" };
                var noAssetsSt = new WeInstallStatus { IsInstalled = true, IsRenderer = true, IsRustSceneCapable = false };
                Check(!WallpaperEngineController.HasManagedWeExecutable(managedSt)
                    && WallpaperEngineController.ShouldUseRustWallpaperEngine(managedSt, webWp, RustWallpaperKind.Web)
                    && WallpaperEngineController.ShouldUseRustWallpaperEngine(managedSt, videoWp, RustWallpaperKind.Video)
                    && WallpaperEngineController.ShouldUseRustWallpaperEngine(managedSt, pkg22Wp, RustWallpaperKind.Scene)
                    && WallpaperEngineController.ShouldUseRustWallpaperEngine(managedSt, pkg25Wp, RustWallpaperKind.Scene)
                    && !WallpaperEngineController.ShouldUseRustWallpaperEngine(noAssetsSt, pkg22Wp, RustWallpaperKind.Scene),
                    "WallpaperEngineController always routes Web/Video/PKGV0022/PKGV0025 to pure-Rust deskpilot-wallpaper.exe and retires wallpaper64.exe");

                // 11. TopSystemBarWindow.ComputePlacement matches all 5 skins & Show() + ApplyPosition() stays anchored (never centered)
                string[] barSkins = new[] { "obsidian", "liquid", "aurora", "crystal", "reflection" };
                bool allSkinsMatch = true;
                foreach (string sk in barSkins)
                {
                    var scfg = new TopSystemBarConfig
                    {
                        Enabled = true,
                        Style = sk,
                        Orientation = "horizontal",
                        IconSize = 26,
                        IconSpacing = 8,
                        TopMarginPx = 16,
                        HorizontalOffsetPx = 768,
                        ShowReflection = (sk == "reflection")
                    };
                    bool pIsPill, pShowRef;
                    double bw, bh, maxOx, ox, maxTm, tm, cx, cy;
                    TopSystemBarWindow.ComputePlacement(scfg, null, 0, 0, 1920, 1080, 5,
                        out pIsPill, out pShowRef, out bw, out bh, out maxOx, out ox, out maxTm, out tm, out cx, out cy);
                    bool expectPill = (sk != "reflection");
                    if (pIsPill != expectPill || pShowRef != (sk == "reflection") || Math.Abs(cx - (960 + 768)) > 0.01)
                        allSkinsMatch = false;
                }
                Check(allSkinsMatch, "TopSystemBarWindow.ComputePlacement handles all 5 skins consistently with blueprint preview");

                eng.Config.TopSystemBar.Enabled = true;
                eng.Config.TopSystemBar.Style = "obsidian";
                eng.Config.TopSystemBar.Orientation = "horizontal";
                eng.Config.TopSystemBar.IconSize = 26;
                eng.Config.TopSystemBar.IconSpacing = 8;
                eng.Config.TopSystemBar.TopMarginPx = 16;
                eng.Config.TopSystemBar.HorizontalOffsetPx = 768;
                eng.Config.TopSystemBar.ShowReflection = false;
                eng.Config.DynamicIsland.Enabled = false;
                var showTopBar = new TopSystemBarWindow(eng, null, null);
                try
                {
                    showTopBar.Show();
                    double expectedLeft = showTopBar.Left;
                    double expectedTop = showTopBar.Top;
                    showTopBar.ApplyPosition();
                    Check(showTopBar.WindowStartupLocation == WindowStartupLocation.Manual
                        && Math.Abs(showTopBar.Left - expectedLeft) <= 1.0
                        && Math.Abs(showTopBar.Top - expectedTop) <= 1.0
                        && Math.Abs(showTopBar.Left - 831.0) > 100.0
                        && Math.Abs(showTopBar.Top - 486.0) > 100.0,
                        "TopSystemBarWindow Show()+ApplyPosition stays at configured offset (never snaps to screen center 831,486)");
                }
                finally { showTopBar.Close(); }

                // 12. Win32Desktop.BuildNativePositionPlan detects zero-move no-op vs drifted icon
                var simCurrent = new List<NativeIconInfo>
                {
                    new NativeIconInfo { Index = 0, Label = "AppA", X = 14, Y = 2 },
                    new NativeIconInfo { Index = 1, Label = "AppB", X = 90, Y = 100 }
                };
                var simTargetsNoOp = new Dictionary<string, List<Tuple<int, int>>>(StringComparer.OrdinalIgnoreCase)
                {
                    { "appa", new List<Tuple<int, int>> { Tuple.Create(14, 2) } },
                    { "appb", new List<Tuple<int, int>> { Tuple.Create(92, 102) } }
                };
                int needMoveNoOp;
                var planNoOp = Win32Desktop.BuildNativePositionPlan(simCurrent, simTargetsNoOp, out needMoveNoOp);
                var simTargetsDrifted = new Dictionary<string, List<Tuple<int, int>>>(StringComparer.OrdinalIgnoreCase)
                {
                    { "appa", new List<Tuple<int, int>> { Tuple.Create(14, 2) } },
                    { "appb", new List<Tuple<int, int>> { Tuple.Create(242, 100) } }
                };
                int needMoveDrifted;
                var planDrifted = Win32Desktop.BuildNativePositionPlan(simCurrent, simTargetsDrifted, out needMoveDrifted);
                Check(planNoOp.Count == 2 && needMoveNoOp == 0 && planDrifted.Count == 2 && needMoveDrifted == 1,
                    "Win32Desktop.BuildNativePositionPlan skips SnapToGrid/InvalidateRect when needMoveCount==0 and detects single drift");

                // 13. DesktopEngine live SysListView32 zone map & Plan A true-zone resolution (100% synthetic/sandbox-isolated)
                var mirrorEng = new DesktopEngine(Path.Combine(sandbox.FullName, "ZoneMirror"));
                mirrorEng.Config.Zones = new List<DesktopZoneConfig>
                {
                    new DesktopZoneConfig { Id = "dev", Name = "开发", StartCol = 0, StartRow = 0, Cols = 4, Rows = 3 },
                    new DesktopZoneConfig { Id = "design", Name = "设计", StartCol = 5, StartRow = 0, Cols = 4, Rows = 3 },
                    new DesktopZoneConfig { Id = "tools", Name = "工具", StartCol = 0, StartRow = 4, Cols = 4, Rows = 3 },
                    new DesktopZoneConfig { Id = "system", Name = "系统原生", StartCol = 10, StartRow = 0, Cols = 4, Rows = 1 }
                };
                var simMetrics = new DesktopMetrics
                {
                    GridOriginX = 14,
                    GridOriginY = 2,
                    CellW = 76,
                    CellH = 98
                };
                var simLiveIcons = new List<NativeIconInfo>
                {
                    new NativeIconInfo { Index = 0, Label = "AppInDev.lnk", X = 14 + 2 * 76 + 3, Y = 2 + 1 * 98 - 2 },
                    new NativeIconInfo { Index = 1, Label = "Logo.png", X = 14 + 6 * 76, Y = 2 + 2 * 98 },
                    new NativeIconInfo { Index = 2, Label = "Dr.Web", X = 14 + 1 * 76, Y = 2 + 0 * 98 },
                    new NativeIconInfo { Index = 3, Label = "Dr", X = 14 + 5 * 76, Y = 2 + 0 * 98 },
                    new NativeIconInfo { Index = 4, Label = "回收站", X = 14 + 1 * 76, Y = 2 + 5 * 98 },
                    new NativeIconInfo { Index = 5, Label = "OutsideIcon", X = 14 + 20 * 76, Y = 2 + 10 * 98 }
                };
                var liveMap = mirrorEng.BuildLiveIconZoneMap(simMetrics, simLiveIcons);
                Check(liveMap.ContainsKey("appindev.lnk") && liveMap["appindev.lnk"].Item1 == "dev"
                    && liveMap["appindev.lnk"].Item2 == 1 && liveMap["appindev.lnk"].Item3 == 2
                    && liveMap.ContainsKey("AppInDev") && liveMap["AppInDev"].Item1 == "dev"
                    && liveMap.ContainsKey("Logo.png") && liveMap["Logo.png"].Item1 == "design"
                    && liveMap["Logo.png"].Item2 == 2 && liveMap["Logo.png"].Item3 == 6
                    && liveMap.ContainsKey("Logo") && liveMap["Logo"].Item1 == "design"
                    && liveMap["Dr.Web"].Item1 == "dev" && liveMap["Dr"].Item1 == "design"
                    && !liveMap.ContainsKey("OutsideIcon"),
                    "DesktopEngine.BuildLiveIconZoneMap maps live (X,Y) coordinates to exact (ZoneId, Row, Col) and preserves exact-label precedence");

                int r1, c1, r2, c2, r3, c3;
                string zLiveWin = mirrorEng.ResolveTrueItemZoneId(
                    new DesktopItem { DisplayName = "AppInDev", Name = "AppInDev.lnk", ZoneId = "tools" },
                    liveMap, out r1, out c1);
                string zFallbackStatic = mirrorEng.ResolveTrueItemZoneId(
                    new DesktopItem { DisplayName = "UnlistedSheet", Name = "UnlistedSheet.xlsx", ZoneId = "design" },
                    liveMap, out r2, out c2);
                string zFallbackDefault = mirrorEng.ResolveTrueItemZoneId(
                    new DesktopItem { DisplayName = "UnknownItem", Name = "UnknownItem.dat", ZoneId = "" },
                    liveMap, out r3, out c3);
                Check(zLiveWin == "dev" && r1 == 1 && c1 == 2
                    && zFallbackStatic == "design" && r2 == int.MaxValue && c2 == int.MaxValue
                    && zFallbackDefault == "tools" && r3 == int.MaxValue && c3 == int.MaxValue,
                    "DesktopEngine.ResolveTrueItemZoneId prioritizes live SysListView32 zone over static item.ZoneId and falls back cleanly");

                mirrorEng.Config.ManualZoneOverrides["shell::virtual\\此电脑"] = "dev";
                var shEntries = IconService.GetNativeSystemShellEntries();
                var shRecycle = shEntries.First(e => e.Id == "recycle");
                var shThisPc = shEntries.First(e => e.Id == "thispc");
                var shNetwork = shEntries.First(e => e.Id == "network");
                int sr1, sc1, sr2, sc2, sr3, sc3;
                string szRecycle = mirrorEng.ResolveNativeShellEntryZoneId(shRecycle, liveMap, out sr1, out sc1);
                string szThisPc = mirrorEng.ResolveNativeShellEntryZoneId(shThisPc, liveMap, out sr2, out sc2);
                string szNetwork = mirrorEng.ResolveNativeShellEntryZoneId(shNetwork, liveMap, out sr3, out sc3);
                Check(szRecycle == "tools" && sr1 == 5 && sc1 == 1
                    && szThisPc == "dev" && sr2 == int.MaxValue && sc2 == int.MaxValue
                    && szNetwork == "system" && sr3 == int.MaxValue && sc3 == int.MaxValue,
                    "DesktopEngine.ResolveNativeShellEntryZoneId resolves live position, ManualZoneOverrides, and system fallback cleanly");

                // 14. Step 1 Bento data model, backward-compatible config persistence, and auto-classification immunity
                TestBentoConfigAndImmunity(sandbox);

                // 15. Spatial fold & Bento visual appearance config defaults, clamping, and legacy zero-fallback
                TestSpatialAndBentoAppearanceConfig(sandbox);
            }
            finally
            {
                if (sandbox.Exists) try { sandbox.Delete(true); } catch { }
            }
        }

        private static void TestBentoConfigAndImmunity(DirectoryInfo sandbox)
        {
            string bentoDir = Directory.CreateDirectory(Path.Combine(sandbox.FullName, "BentoStep1")).FullName;

            // A. Backward-compatible deserialization of legacy config.json without any Bento / CustomSizes / PinnedSingleTiles keys
            string legacyJson = @"{
                ""Zones"": [
                    { ""Id"": ""dev"", ""Name"": ""开发"", ""StartCol"": 0, ""StartRow"": 0, ""Cols"": 4, ""Rows"": 3, ""AutoSize"": true, ""Keywords"": [""git""], ""Extensions"": ["".cs""] },
                    { ""Id"": ""tools"", ""Name"": ""工具"", ""StartCol"": 10, ""StartRow"": 0, ""Cols"": 4, ""Rows"": 3, ""AutoSize"": true, ""Keywords"": [""chrome""], ""Extensions"": ["".txt""] }
                ],
                ""Widgets"": { ""ClockEnabled"": true, ""MaterialStyle"": ""liquid"" },
                ""ZoneFrameStyle"": ""liquid""
            }";
            string legacyPath = Path.Combine(bentoDir, "legacy-config.json");
            File.WriteAllText(legacyPath, legacyJson);
            var legacyCfg = JsonStore.Load<DeskPilotConfig>(legacyPath);
            Check(legacyCfg != null, "Legacy config.json without Bento fields deserializes cleanly");
            legacyCfg.Normalize();
            var legDev = legacyCfg.Zones.First(z => z.Id == "dev");
            Check(legacyCfg.PinnedSingleTiles != null && legacyCfg.PinnedSingleTiles.Count == 0
                && legacyCfg.Widgets != null && legacyCfg.Widgets.CustomSizes != null && legacyCfg.Widgets.CustomSizes.Count == 0
                && legDev.BentoWing == "" && legDev.BentoCol == -1 && legDev.BentoRow == -1
                && legDev.BentoCols == 0 && legDev.BentoRows == 0
                && legDev.BentoViewMode == "auto" && legDev.BentoGroupKind == "auto_rule"
                && !DesktopEngine.IsManualBentoZone(legDev),
                "Legacy config.json normalizes Bento fields, PinnedSingleTiles, and Widgets.CustomSizes to safe defaults");

            // B. Round-trip serialization & normalization of PinnedSingleTiles, DesktopZoneConfig.Bento*, and Widgets.CustomSizes
            var rtCfg = new DeskPilotConfig
            {
                Zones = new List<DesktopZoneConfig>
                {
                    new DesktopZoneConfig
                    {
                        Id = "manual1", Name = "手动便当组", StartCol = 6, StartRow = 2, Cols = 3, Rows = 2,
                        AutoSize = false, CustomPosition = true,
                        BentoWing = " RIGHT ", BentoCol = 9, BentoRow = 4, BentoCols = 8, BentoRows = -2,
                        BentoViewMode = "GRID", BentoGroupKind = "MANUAL_GROUP"
                    },
                    new DesktopZoneConfig
                    {
                        Id = "auto1", Name = "自动区", StartCol = 0, StartRow = 0, Cols = 4, Rows = 3,
                        BentoWing = "center", BentoCol = -5, BentoRow = -3, BentoCols = -1, BentoRows = 99,
                        BentoViewMode = "invalid", BentoGroupKind = "unknown"
                    },
                    new DesktopZoneConfig
                    {
                        Id = "large6x5", Name = "大卡片6x5", StartCol = 0, StartRow = 0, Cols = 6, Rows = 5,
                        BentoWing = "free", BentoCol = 2, BentoRow = 1, BentoCols = 6, BentoRows = 5,
                        BentoViewMode = "grid", BentoGroupKind = "manual_group"
                    },
                    new DesktopZoneConfig
                    {
                        Id = "large10x6", Name = "超大卡片10x6", StartCol = 0, StartRow = 0, Cols = 10, Rows = 6,
                        BentoWing = "free", BentoCol = 4, BentoRow = 2, BentoCols = 10, BentoRows = 6,
                        BentoViewMode = "grid", BentoGroupKind = "manual_group"
                    },
                    new DesktopZoneConfig
                    {
                        Id = "clamp_max", Name = "越界卡片", StartCol = 0, StartRow = 0, Cols = 4, Rows = 3,
                        BentoWing = "free", BentoCol = 0, BentoRow = 0, BentoCols = 30, BentoRows = 20,
                        BentoViewMode = "grid", BentoGroupKind = "manual_group"
                    }
                },
                PinnedSingleTiles = new List<PinnedSingleTileConfig>
                {
                    null,
                    new PinnedSingleTileConfig { Id = " t1 ", Path = "  C:\\Foo\\Bar.lnk  ", Wing = "RIGHT", Col = 99, Row = -5, CustomLabel = " MyApp ", Accent = " #38BDF8 " },
                    new PinnedSingleTileConfig { Id = "t2", Path = "shell::virtual\\此电脑", Wing = "bogus", Col = -2, Row = 50 }
                }
            };
            rtCfg.Widgets.CustomSizes["clock"] = new WidgetSizeConfig { Width = 320, Height = -10 };
            rtCfg.Widgets.CustomSizes["  "] = new WidgetSizeConfig { Width = 100, Height = 100 };
            rtCfg.Widgets.CustomSizes["nullval"] = null;
            rtCfg.Normalize();

            string rtPath = Path.Combine(bentoDir, "bento-roundtrip.json");
            JsonStore.Save(rtPath, rtCfg);
            var reloaded = JsonStore.Load<DeskPilotConfig>(rtPath);
            reloaded.Normalize();

            var rz1 = reloaded.Zones.First(z => z.Id == "manual1");
            var rz2 = reloaded.Zones.First(z => z.Id == "auto1");
            var rz6x5 = reloaded.Zones.First(z => z.Id == "large6x5");
            var rz10x6 = reloaded.Zones.First(z => z.Id == "large10x6");
            var rzMax = reloaded.Zones.First(z => z.Id == "clamp_max");
            Check(rz1.BentoWing == "right" && rz1.BentoCol == 3 && rz1.BentoRow == 4 && rz1.BentoCols == 8 && rz1.BentoRows == 0
                && rz1.BentoViewMode == "grid" && rz1.BentoGroupKind == "manual_group" && DesktopEngine.IsManualBentoZone(rz1)
                && rz2.BentoWing == "" && rz2.BentoCol == -1 && rz2.BentoRow == -1 && rz2.BentoCols == 0 && rz2.BentoRows == 16
                && rz2.BentoViewMode == "auto" && rz2.BentoGroupKind == "auto_rule" && !DesktopEngine.IsManualBentoZone(rz2)
                && rz6x5.BentoCols == 6 && rz6x5.BentoRows == 5
                && rz10x6.BentoCols == 10 && rz10x6.BentoRows == 6
                && rzMax.BentoCols == 24 && rzMax.BentoRows == 16,
                "DesktopZoneConfig.Bento* fields normalize (1..24 cols, 1..16 rows, 6x5/10x6 preserved) & round-trip cleanly");

            Check(reloaded.PinnedSingleTiles.Count == 2
                && reloaded.PinnedSingleTiles[0].Id == "t1" && reloaded.PinnedSingleTiles[0].Path == @"C:\Foo\Bar.lnk"
                && reloaded.PinnedSingleTiles[0].Wing == "right" && reloaded.PinnedSingleTiles[0].Col == 3 && reloaded.PinnedSingleTiles[0].Row == 0
                && reloaded.PinnedSingleTiles[0].CustomLabel == "MyApp" && reloaded.PinnedSingleTiles[0].Accent == "#38BDF8"
                && reloaded.PinnedSingleTiles[1].Wing == "left" && reloaded.PinnedSingleTiles[1].Col == 0 && reloaded.PinnedSingleTiles[1].Row == 15
                && reloaded.Widgets.CustomSizes.Count == 1
                && reloaded.Widgets.CustomSizes["clock"].Width == 320 && reloaded.Widgets.CustomSizes["clock"].Height == 0,
                "PinnedSingleTiles & Widgets.CustomSizes normalize and round-trip cleanly");

            // C. IsPinnedSingleTile, loose-file skip, manual Bento zone immunity, AutoFitZoneSizes, & ComputeNativeGridLayout
            var eng = new DesktopEngine(Path.Combine(bentoDir, "EngineBox"));
            string pinnedImgPath = Path.Combine(eng.UserDesktopPath, "PinnedPhoto.png");
            string looseTxtPath = Path.Combine(eng.UserDesktopPath, "LooseNote.txt");
            string devExePath = Path.Combine(eng.UserDesktopPath, "GitHelper.exe");
            File.WriteAllBytes(pinnedImgPath, new byte[] { 137, 80, 78, 71 });
            File.WriteAllText(looseTxtPath, "hello");
            File.WriteAllBytes(devExePath, new byte[] { 77, 90 });

            eng.Config.Zones = new List<DesktopZoneConfig>
            {
                new DesktopZoneConfig { Id = "dev", Name = "开发", StartCol = 0, StartRow = 0, Cols = 4, Rows = 3, AutoSize = true, Keywords = new List<string> { "git" }, Extensions = new List<string>() },
                new DesktopZoneConfig { Id = "tools", Name = "工具", StartCol = 12, StartRow = 0, Cols = 4, Rows = 3, AutoSize = true, Keywords = new List<string>(), Extensions = new List<string> { ".txt" } },
                new DesktopZoneConfig
                {
                    Id = "bento_manual", Name = "手动分组", StartCol = 6, StartRow = 2, Cols = 3, Rows = 2,
                    AutoSize = false, CustomPosition = true, BentoGroupKind = "manual_group",
                    Keywords = new List<string> { "githelper" }, Extensions = new List<string> { ".exe" }
                }
            };
            eng.Config.PinnedSingleTiles = new List<PinnedSingleTileConfig>
            {
                new PinnedSingleTileConfig { Id = "p1", Path = pinnedImgPath.Replace('\\', '/').ToUpperInvariant(), Wing = "left", Col = 0, Row = 0 },
                new PinnedSingleTileConfig { Id = "p2", Path = "shell::virtual\\此电脑", Wing = "right", Col = 1, Row = 0 }
            };

            Check(eng.IsPinnedSingleTile(pinnedImgPath)
                && eng.IsPinnedSingleTile("SHELL::VIRTUAL\\此电脑")
                && !eng.IsPinnedSingleTile(looseTxtPath)
                && !eng.IsPinnedSingleTile(""),
                "DesktopEngine.IsPinnedSingleTile matches normalized disk paths and exact shell:: paths");

            var snap = eng.ScanAsync(false).GetAwaiter().GetResult();
            var pinnedItem = snap.Items.First(i => string.Equals(i.Name, "PinnedPhoto.png", StringComparison.OrdinalIgnoreCase));
            var looseItem = snap.Items.First(i => string.Equals(i.Name, "LooseNote.txt", StringComparison.OrdinalIgnoreCase));
            var devItem = snap.Items.First(i => string.Equals(i.Name, "GitHelper.exe", StringComparison.OrdinalIgnoreCase));
            var loosePlan = eng.BuildLooseFilePlan();

            Check(pinnedItem.ZoneId == "" && !pinnedItem.IsLooseFile
                && !loosePlan.Any(p => string.Equals(p.ItemName, "PinnedPhoto.png", StringComparison.OrdinalIgnoreCase))
                && looseItem.IsLooseFile && loosePlan.Any(p => string.Equals(p.ItemName, "LooseNote.txt", StringComparison.OrdinalIgnoreCase))
                && devItem.ZoneId == "dev",
                "Scan/Classify spares pinned single tiles from auto-zones & loose-file archiving and keeps manual Bento zones out of auto-rules");

            // AutoFitZoneSizes preserves manual Bento zone sizing/position even with forceAll=true
            eng.AutoFitZoneSizes(true);
            var manualAfterFit = eng.Config.Zones.First(z => z.Id == "bento_manual");
            Check(manualAfterFit.StartCol == 6 && manualAfterFit.StartRow == 2 && manualAfterFit.Cols == 3 && manualAfterFit.Rows == 2,
                "AutoFitZoneSizes preserves manual Bento zone position and dimensions");

            // ComputeNativeGridLayout keeps pinned single tile at its existing cell (0,0) and avoids placing devItem onto (0,0)
            var devZone = eng.Config.Zones.First(z => z.Id == "dev");
            devZone.StartCol = 0; devZone.StartRow = 0; devZone.Cols = 4; devZone.Rows = 3;
            pinnedItem.ZoneId = "dev"; // Simulate stale zone assignment to verify ComputeNativeGridLayout double-guards
            var gridMetrics = new DesktopMetrics
            {
                GridOriginX = 14, GridOriginY = 2, CellW = 76, CellH = 98, TotalCols = 18, TotalRows = 10
            };
            var liveIcons = new List<NativeIconInfo>
            {
                new NativeIconInfo { Index = 0, Label = "PinnedPhoto.png", X = 14, Y = 2 },
                new NativeIconInfo { Index = 1, Label = "GitHelper.exe", X = 14 + 5 * 76, Y = 2 + 5 * 98 }
            };
            List<string> warnings;
            var layoutMap = eng.ComputeNativeGridLayout(gridMetrics, liveIcons, out warnings);
            Tuple<int, int> pinnedTarget = layoutMap.ContainsKey("pinnedphoto.png") ? layoutMap["pinnedphoto.png"][0] : null;
            Tuple<int, int> devTarget = layoutMap.ContainsKey("githelper.exe") ? layoutMap["githelper.exe"][0] : null;
            Check(pinnedTarget != null && pinnedTarget.Item1 == 14 && pinnedTarget.Item2 == 2
                && devTarget != null && !(devTarget.Item1 == 14 && devTarget.Item2 == 2)
                && devTarget.Item1 == 14 + 76 && devTarget.Item2 == 2,
                "ComputeNativeGridLayout preserves pinned single tile position/cell and places auto-zone icons without collision");
        }

        private static void TestSpatialAndBentoAppearanceConfig(DirectoryInfo sandbox)
        {
            // 1. Fresh DeskPilotConfig defaults
            var defCfg = new DeskPilotConfig();
            Check(Math.Abs(defCfg.SpatialFoldMaxAngle - 10.0) < 1e-6
                && Math.Abs(defCfg.SpatialFoldFlatCenterRatio - 0.30) < 1e-6
                && Math.Abs(defCfg.SpatialFoldHoverFlattenRatio - 0.32) < 1e-6
                && defCfg.BentoIconSize == 34
                && Math.Abs(defCfg.BentoLabelFontSize - 10.0) < 1e-6
                && defCfg.BentoCardCornerRadius == 18
                && Math.Abs(defCfg.BentoCardOpacity - 0.96) < 1e-6
                && defCfg.BentoMagneticGapPx == 10
                && defCfg.BentoShowMagneticSeams
                && defCfg.BentoShowCardHeaders,
                "DeskPilotConfig initializes spatial fold & Bento appearance defaults accurately");

            // 2. Boundary clamping (including SpatialFoldMaxAngle 0..22 and SpatialFoldHoverFlattenRatio 0.0 allowed)
            var clampCfg = new DeskPilotConfig
            {
                SpatialFoldMaxAngle = 21.5,
                SpatialFoldFlatCenterRatio = 0.05,
                SpatialFoldHoverFlattenRatio = 0.0,
                BentoIconSize = 10,
                BentoLabelFontSize = 4.0,
                BentoCardCornerRadius = -5,
                BentoCardOpacity = 0.20,
                BentoMagneticGapPx = 1,
                BentoShowMagneticSeams = false
            };
            clampCfg.Normalize();
            Check(Math.Abs(clampCfg.SpatialFoldMaxAngle - 21.5) < 1e-6
                && Math.Abs(clampCfg.SpatialFoldFlatCenterRatio - 0.10) < 1e-6
                && Math.Abs(clampCfg.SpatialFoldHoverFlattenRatio - 0.0) < 1e-6
                && clampCfg.BentoIconSize == 22
                && Math.Abs(clampCfg.BentoLabelFontSize - 8.0) < 1e-6
                && clampCfg.BentoCardCornerRadius == 0
                && Math.Abs(clampCfg.BentoCardOpacity - 0.50) < 1e-6
                && clampCfg.BentoMagneticGapPx == 4
                && !clampCfg.BentoShowMagneticSeams,
                "DeskPilotConfig.Normalize clamps lower bounds (corner radius negative->0), keeps 21.5deg fold angle and allows HoverFlattenRatio=0.0");

            var hiCfg = new DeskPilotConfig
            {
                SpatialFoldMaxAngle = 35.0,
                SpatialFoldFlatCenterRatio = 0.85,
                SpatialFoldHoverFlattenRatio = 0.95,
                BentoIconSize = 96,
                BentoLabelFontSize = 22.0,
                BentoCardCornerRadius = 48,
                BentoCardOpacity = 1.40,
                BentoMagneticGapPx = 40
            };
            hiCfg.Normalize();
            Check(Math.Abs(hiCfg.SpatialFoldMaxAngle - 22.0) < 1e-6
                && Math.Abs(hiCfg.SpatialFoldFlatCenterRatio - 0.50) < 1e-6
                && Math.Abs(hiCfg.SpatialFoldHoverFlattenRatio - 0.60) < 1e-6
                && hiCfg.BentoIconSize == 52
                && Math.Abs(hiCfg.BentoLabelFontSize - 14.0) < 1e-6
                && hiCfg.BentoCardCornerRadius == 28
                && Math.Abs(hiCfg.BentoCardOpacity - 1.0) < 1e-6
                && hiCfg.BentoMagneticGapPx == 24
                && Math.Abs(DeskPilotConfig.ClampSpatialFoldMaxAngle(-3.0) - 0.0) < 1e-6
                && Math.Abs(DeskPilotConfig.ClampSpatialFoldMaxAngle(double.NaN) - 10.0) < 1e-6
                && Math.Abs(DeskPilotConfig.ClampSpatialFoldHoverFlattenRatio(double.NaN) - 0.32) < 1e-6,
                "DeskPilotConfig.Normalize clamps upper bounds (max angle 22deg) and guards NaN values");

            // 3. Legacy JSON deserialization missing fields + explicit zero fallback protection
            string spatialDir = Directory.CreateDirectory(Path.Combine(sandbox.FullName, "SpatialBentoAppearance")).FullName;
            string legacyMissingJson = @"{ ""ActiveLayoutMode"": ""function"", ""SpatialFoldMaxAngle"": 15.0 }";
            string legacyMissingPath = Path.Combine(spatialDir, "legacy-missing.json");
            File.WriteAllText(legacyMissingPath, legacyMissingJson);
            var legacyLoaded = JsonStore.Load<DeskPilotConfig>(legacyMissingPath);
            legacyLoaded.Normalize();
            Check(Math.Abs(legacyLoaded.SpatialFoldMaxAngle - 15.0) < 1e-6
                && Math.Abs(legacyLoaded.SpatialFoldFlatCenterRatio - 0.30) < 1e-6
                && Math.Abs(legacyLoaded.SpatialFoldHoverFlattenRatio - 0.32) < 1e-6
                && legacyLoaded.BentoIconSize == 34
                && Math.Abs(legacyLoaded.BentoLabelFontSize - 10.0) < 1e-6
                && legacyLoaded.BentoCardCornerRadius == 18
                && Math.Abs(legacyLoaded.BentoCardOpacity - 0.96) < 1e-6
                && legacyLoaded.BentoMagneticGapPx == 10
                && legacyLoaded.BentoShowMagneticSeams
                && legacyLoaded.BentoShowCardHeaders,
                "Legacy config.json missing spatial/Bento fields falls back to default visual anchors");

            string zeroedJson = @"{
                ""SpatialFoldFlatCenterRatio"": 0.0,
                ""SpatialFoldHoverFlattenRatio"": 0.0,
                ""BentoIconSize"": 0,
                ""BentoLabelFontSize"": 0.0,
                ""BentoCardCornerRadius"": 0,
                ""BentoCardOpacity"": 0.0,
                ""BentoMagneticGapPx"": 0
            }";
            var zeroCfg = System.Text.Json.JsonSerializer.Deserialize<DeskPilotConfig>(zeroedJson);
            zeroCfg.Normalize();
            Check(Math.Abs(zeroCfg.SpatialFoldFlatCenterRatio - 0.30) < 1e-6
                && Math.Abs(zeroCfg.SpatialFoldHoverFlattenRatio - 0.0) < 1e-6
                && zeroCfg.BentoIconSize == 34
                && Math.Abs(zeroCfg.BentoLabelFontSize - 10.0) < 1e-6
                && zeroCfg.BentoCardCornerRadius == 0
                && Math.Abs(zeroCfg.BentoCardOpacity - 0.96) < 1e-6
                && zeroCfg.BentoMagneticGapPx == 10,
                "DeskPilotConfig.Normalize restores default visual anchors for zeroed fields while preserving HoverFlattenRatio=0.0 and BentoCardCornerRadius=0 (square corners)");

            // 4. DesktopZoneConfig.BentoIconSize & PinnedSingleTileConfig.IconSize (0 follow global, non-zero clamped 22..52)
            var iconCfg = new DeskPilotConfig
            {
                Zones = new List<DesktopZoneConfig>
                {
                    new DesktopZoneConfig { Id = "z_global", BentoIconSize = 0 },
                    new DesktopZoneConfig { Id = "z_neg", BentoIconSize = -8 },
                    new DesktopZoneConfig { Id = "z_small", BentoIconSize = 14 },
                    new DesktopZoneConfig { Id = "z_mid", BentoIconSize = 42 },
                    new DesktopZoneConfig { Id = "z_big", BentoIconSize = 80 }
                },
                PinnedSingleTiles = new List<PinnedSingleTileConfig>
                {
                    new PinnedSingleTileConfig { Id = "p_global", Path = "a.lnk", IconSize = 0 },
                    new PinnedSingleTileConfig { Id = "p_neg", Path = "b.lnk", IconSize = -4 },
                    new PinnedSingleTileConfig { Id = "p_small", Path = "c.lnk", IconSize = 12 },
                    new PinnedSingleTileConfig { Id = "p_mid", Path = "d.lnk", IconSize = 44 },
                    new PinnedSingleTileConfig { Id = "p_big", Path = "e.lnk", IconSize = 72 }
                }
            };
            iconCfg.Normalize();
            Check(iconCfg.Zones[0].BentoIconSize == 0
                && iconCfg.Zones[1].BentoIconSize == 0
                && iconCfg.Zones[2].BentoIconSize == 22
                && iconCfg.Zones[3].BentoIconSize == 42
                && iconCfg.Zones[4].BentoIconSize == 52
                && iconCfg.PinnedSingleTiles[0].IconSize == 0
                && iconCfg.PinnedSingleTiles[1].IconSize == 0
                && iconCfg.PinnedSingleTiles[2].IconSize == 22
                && iconCfg.PinnedSingleTiles[3].IconSize == 44
                && iconCfg.PinnedSingleTiles[4].IconSize == 52,
                "DesktopZoneConfig.BentoIconSize and PinnedSingleTileConfig.IconSize preserve 0 (follow global) and clamp non-zero values to 22..52");

            // 5. DesktopZoneConfig.BentoHeaderMode normalization ("inherit" | "show" | "hide")
            var headerCfg = new DeskPilotConfig
            {
                Zones = new List<DesktopZoneConfig>
                {
                    new DesktopZoneConfig { Id = "h_default" },
                    new DesktopZoneConfig { Id = "h_show", BentoHeaderMode = " SHOW " },
                    new DesktopZoneConfig { Id = "h_hide", BentoHeaderMode = "HiDe" },
                    new DesktopZoneConfig { Id = "h_null", BentoHeaderMode = null },
                    new DesktopZoneConfig { Id = "h_bad", BentoHeaderMode = "unknown" }
                }
            };
            headerCfg.Normalize();
            Check(headerCfg.Zones[0].BentoHeaderMode == "inherit"
                && headerCfg.Zones[1].BentoHeaderMode == "show"
                && headerCfg.Zones[2].BentoHeaderMode == "hide"
                && headerCfg.Zones[3].BentoHeaderMode == "inherit"
                && headerCfg.Zones[4].BentoHeaderMode == "inherit",
                "DesktopZoneConfig.BentoHeaderMode normalizes inherit/show/hide and falls back unknown/null values to inherit");
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct PROCESS_BASIC_INFORMATION
        {
            public IntPtr Reserved1;
            public IntPtr PebBaseAddress;
            public IntPtr Reserved2_0;
            public IntPtr Reserved2_1;
            public IntPtr UniqueProcessId;
            public IntPtr InheritedFromUniqueProcessId;
        }

        [DllImport("ntdll.dll")]
        private static extern int NtQueryInformationProcess(IntPtr processHandle, int processInformationClass, ref PROCESS_BASIC_INFORMATION processInformation, int processInformationLength, out int returnLength);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern IntPtr OpenProcess(uint dwDesiredAccess, [MarshalAs(UnmanagedType.Bool)] bool bInheritHandle, uint dwProcessId);

        [DllImport("kernel32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static extern bool CloseHandle(IntPtr hObject);

        private static uint TryQueryParentPid(uint pid)
        {
            IntPtr h = OpenProcess(0x1000 /* PROCESS_QUERY_LIMITED_INFORMATION */, false, pid);
            if (h == IntPtr.Zero) return 0;
            try
            {
                var pbi = new PROCESS_BASIC_INFORMATION();
                int retLen;
                int st = NtQueryInformationProcess(h, 0, ref pbi, Marshal.SizeOf<PROCESS_BASIC_INFORMATION>(), out retLen);
                return st == 0 ? (uint)pbi.InheritedFromUniqueProcessId.ToInt64() : 0;
            }
            finally
            {
                CloseHandle(h);
            }
        }
    }
}
