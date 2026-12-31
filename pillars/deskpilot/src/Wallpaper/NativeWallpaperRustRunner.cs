#nullable enable
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;

namespace DeskPilot
{
    public enum RustWallpaperKind
    {
        Pack,
        Scene,
        Video,
        Web,
        App
    }

    /// <summary>
    /// Lifecycle helper for the standalone zero-.NET Rust wallpaper renderer (`deskpilot-wallpaper.exe`):
    /// - Supports legacy native OpenGL 4K shader packs (`--pack`)
    /// - Supports native wgpu/DX12/Vulkan Wallpaper Engine Scene rendering (`--scene` + `--assets`, PKGV0001..PKGV9999)
    /// - Supports native Media Foundation hardware-decoded Video wallpapers (`--video`, with WebView2 media fallback)
    /// - Supports OS Edge WebView2 Web wallpapers with WE JS API shim (`--web` + `--props`)
    /// - Supports Win32 Job-Object-isolated Application wallpapers (`--app`)
    /// - Manages parent-PID watchdog, named graceful-stop event, glitch-free `--ready-event` handover,
    ///   and headless validation probes.
    /// </summary>
    public sealed class NativeWallpaperRustRunner : IDisposable
    {
        private readonly object _lock = new object();
        private Process? _proc;
        private EventWaitHandle? _stopEvent;
        private string? _stopEventName;
        private string? _activeScenePath;
        private RustWallpaperKind? _activeKind;
        private int _startEpoch;

        public void CancelPendingStart()
        {
            Interlocked.Increment(ref _startEpoch);
        }

        private static bool IsHttpUrl(string? path)
        {
            if (string.IsNullOrWhiteSpace(path)) return false;
            string s = path.Trim();
            return s.StartsWith("http://", StringComparison.OrdinalIgnoreCase)
                || s.StartsWith("https://", StringComparison.OrdinalIgnoreCase);
        }

        private static void KillProcessTreeSafe(Process p)
        {
            try
            {
                if (!p.HasExited)
                    p.Kill(true);
            }
            catch
            {
                try
                {
                    if (!p.HasExited)
                        p.Kill();
                }
                catch (Exception diagEx) { DiagLog.Swallow("NativeWallpaperRustRunner.KillFallback", diagEx); }
            }
        }

        private static string FormatWorkerStderrSummary(string raw)
        {
            if (string.IsNullOrWhiteSpace(raw)) return "";
            string clean = raw.Trim();
            try
            {
                string userProfile = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
                if (!string.IsNullOrEmpty(userProfile))
                    clean = clean.Replace(userProfile, "%USERPROFILE%", StringComparison.OrdinalIgnoreCase);
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("NativeWallpaperRustRunner.FormatWorkerStderrSummary", diagEx);
            }

            clean = Regex.Replace(clean, @"sk-[A-Za-z0-9_-]{8,}", "sk-***", RegexOptions.IgnoreCase);
            clean = Regex.Replace(clean, @"(Bearer\s+)\S+", "$1***", RegexOptions.IgnoreCase);
            clean = Regex.Replace(clean, @"(?i)(api[_-]?key|password|passwd|secret|token)\s*[:=]\s*\S+", "$1=***");

            string[] lines = clean.Split(new[] { '\r', '\n' }, StringSplitOptions.RemoveEmptyEntries);
            if (lines.Length == 0) return "";

            string chosen = "";
            for (int i = lines.Length - 1; i >= 0; i--)
            {
                string line = lines[i].Trim();
                if (string.IsNullOrEmpty(line)) continue;
                if (string.IsNullOrEmpty(chosen)) chosen = line;
                if (line.IndexOf("error", StringComparison.OrdinalIgnoreCase) >= 0
                    || line.IndexOf("fatal", StringComparison.OrdinalIgnoreCase) >= 0
                    || line.IndexOf("failed", StringComparison.OrdinalIgnoreCase) >= 0
                    || line.IndexOf("panic", StringComparison.OrdinalIgnoreCase) >= 0
                    || line.IndexOf("0x", StringComparison.OrdinalIgnoreCase) >= 0)
                {
                    chosen = line;
                    break;
                }
            }

            chosen = Regex.Replace(chosen, @"\s+", " ").Trim();
            if (chosen.Length > 180)
                chosen = chosen.Substring(0, 177) + "...";
            return chosen;
        }

        public string? ActiveScenePath
        {
            get
            {
                lock (_lock)
                {
                    return (_proc != null && !_proc.HasExited) ? _activeScenePath : null;
                }
            }
        }

        public RustWallpaperKind? ActiveKind
        {
            get
            {
                lock (_lock)
                {
                    return (_proc != null && !_proc.HasExited) ? _activeKind : null;
                }
            }
        }

        public static string? TryFindExecutablePath(string? baseDir = null)
        {
            string root = string.IsNullOrWhiteSpace(baseDir) ? AppDomain.CurrentDomain.BaseDirectory : baseDir!;
            if (string.IsNullOrWhiteSpace(root)) return null;

            string direct = Path.Combine(root, "deskpilot-wallpaper.exe");
            if (File.Exists(direct)) return direct;

            string nativeBin = Path.Combine(root, "native", "bin", "x64", "deskpilot-wallpaper.exe");
            if (File.Exists(nativeBin)) return nativeBin;

            string rustRelease = Path.Combine(root, "rust", "target", "release", "deskpilot-wallpaper.exe");
            if (File.Exists(rustRelease)) return rustRelease;

            // Dev/test runs executing from bin\Release\net8.0...\win-x64\
            try
            {
                DirectoryInfo? cur = new DirectoryInfo(root);
                for (int depth = 0; depth < 5 && cur != null; depth++, cur = cur.Parent)
                {
                    string upNative = Path.Combine(cur.FullName, "native", "bin", "x64", "deskpilot-wallpaper.exe");
                    if (File.Exists(upNative)) return upNative;
                    string upRust = Path.Combine(cur.FullName, "rust", "target", "release", "deskpilot-wallpaper.exe");
                    if (File.Exists(upRust)) return upRust;
                }
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("NativeWallpaperRustRunner.TryFindExecutablePath", diagEx);
            }

            return null;
        }

        public static bool IsValidWeAssetsDirectory(string? dir)
        {
            if (string.IsNullOrWhiteSpace(dir)) return false;
            try
            {
                return Directory.Exists(dir)
                    && Directory.Exists(Path.Combine(dir, "shaders"))
                    && Directory.Exists(Path.Combine(dir, "materials"));
            }
            catch
            {
                return false;
            }
        }

        /// <summary>
        /// Resolves DeskPilot's managed/configured Wallpaper Engine stock `assets/` directory
        /// (priority: explicit override -> DESKPILOT_WE_ASSETS -> local managed/workspace directories).
        /// </summary>
        public static string? TryFindWeAssetsDirectory(string? baseDir = null, string? explicitOverride = null)
        {
            if (!string.IsNullOrWhiteSpace(explicitOverride))
            {
                if (IsValidWeAssetsDirectory(explicitOverride)) return explicitOverride;
                string nested = Path.Combine(explicitOverride!, "assets");
                if (IsValidWeAssetsDirectory(nested)) return nested;
            }

            string? envVal = Environment.GetEnvironmentVariable("DESKPILOT_WE_ASSETS");
            if (!string.IsNullOrWhiteSpace(envVal))
            {
                if (IsValidWeAssetsDirectory(envVal)) return envVal;
                string nested = Path.Combine(envVal!, "assets");
                if (IsValidWeAssetsDirectory(nested)) return nested;
            }

            string root = string.IsNullOrWhiteSpace(baseDir) ? AppDomain.CurrentDomain.BaseDirectory : baseDir!;
            var searchRoots = new List<string>();
            if (!string.IsNullOrWhiteSpace(root))
            {
                searchRoots.Add(root);
                try
                {
                    DirectoryInfo? cur = new DirectoryInfo(root).Parent;
                    for (int depth = 0; depth < 5 && cur != null; depth++, cur = cur.Parent)
                        searchRoots.Add(cur.FullName);
                }
                catch (Exception diagEx)
                {
                    DiagLog.Swallow("NativeWallpaperRustRunner.TryFindWeAssetsDirectory", diagEx);
                }
            }

            try
            {
                string appDataRenderer = Path.Combine(
                    Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData),
                    "DeskPilot", "Renderer", "assets");
                if (IsValidWeAssetsDirectory(appDataRenderer)) return appDataRenderer;
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("NativeWallpaperRustRunner.AppDataAssets", diagEx);
            }

            string[] relCandidates = new[]
            {
                "scene-assets",
                Path.Combine("DeskPilotRuntime", "Renderer", "assets"),
                Path.Combine("新建文件夹", "资源包"),
                "assets"
            };

            foreach (string sr in searchRoots)
            {
                foreach (string rel in relCandidates)
                {
                    string cand = Path.Combine(sr, rel);
                    if (IsValidWeAssetsDirectory(cand)) return cand;
                }
            }

            return null;
        }

        public static bool IsEngineAvailable(string? baseDir = null)
        {
            return !string.IsNullOrEmpty(TryFindExecutablePath(baseDir));
        }

        public static bool IsSceneRendererAvailable(string? baseDir = null, string? assetsOverride = null)
        {
            return IsEngineAvailable(baseDir)
                && !string.IsNullOrEmpty(TryFindWeAssetsDirectory(baseDir, assetsOverride));
        }

        public static string BuildLaunchArguments(
            string packDir,
            int targetFps,
            int parentPid,
            string stopEventName,
            bool pauseOccluded,
            string? glassBackdropQuality = null)
        {
            int fps = targetFps <= 35 ? 30 : Math.Min(144, targetFps);
            string pauseFlag = pauseOccluded ? "--pause-occluded" : "--no-pause-occluded";
            string glassMaxSize = DeskPilotConfig.FormatGlassBackdropMaxSize(glassBackdropQuality);
            return string.Format(
                "--pack \"{0}\" --fps {1} --parent-pid {2} --stop-event \"{3}\" --glass-max-size {4} {5}",
                (packDir ?? "").Trim().Trim('"'),
                fps,
                parentPid,
                stopEventName ?? "",
                glassMaxSize,
                pauseFlag);
        }

        private static string BuildCommonRuntimeArgs(
            int targetFps,
            int parentPid,
            string stopEventName,
            string? readyEventName,
            bool pauseOccluded,
            bool freeVramOnPause,
            bool mute,
            int volumePct,
            bool highPerfGpu,
            bool lowPriority = false,
            bool highPrecisionTimer = true,
            int renderScalePct = 100,
            string? glassBackdropQuality = null)
        {
            int fps = Math.Clamp(targetFps <= 0 ? 60 : targetFps, 10, 240);
            int vol = Math.Clamp(volumePct, 0, 100);
            int scale = Math.Clamp(renderScalePct <= 0 ? 100 : renderScalePct, 50, 100);
            string glassMaxSize = DeskPilotConfig.FormatGlassBackdropMaxSize(glassBackdropQuality);
            var parts = new List<string>
            {
                string.Format("--fps {0}", fps),
                string.Format("--parent-pid {0}", parentPid),
                string.Format("--stop-event \"{0}\"", stopEventName ?? ""),
                string.Format("--volume {0}", vol),
                string.Format("--render-scale {0}", scale),
                string.Format("--glass-max-size {0}", glassMaxSize),
                pauseOccluded ? "--pause-occluded" : "--no-pause-occluded",
                freeVramOnPause ? "--free-vram-pause" : "--no-free-vram-pause",
                highPerfGpu ? "--high-perf" : "--low-power",
                lowPriority ? "--low-priority" : "--normal-priority",
                highPrecisionTimer ? "--high-precision-timer" : "--no-high-precision-timer"
            };
            if (!string.IsNullOrWhiteSpace(readyEventName))
                parts.Add(string.Format("--ready-event \"{0}\"", readyEventName!.Trim().Trim('"')));
            if (mute)
                parts.Add("--mute");
            return string.Join(" ", parts);
        }

        public static string BuildSceneLaunchArguments(
            string scenePath,
            string? assetsDir,
            int targetFps,
            int parentPid,
            string stopEventName,
            string? readyEventName,
            bool pauseOccluded,
            bool freeVramOnPause,
            bool mute,
            int volumePct,
            bool highPerfGpu,
            string? propsPath = null,
            bool lowPriority = false,
            bool highPrecisionTimer = true,
            int renderScalePct = 100,
            bool bloomEnabled = true,
            int shadowTileDim = 1024,
            bool reflectionsEnabled = true,
            bool ssaoEnabled = true,
            string? glassBackdropQuality = null)
        {
            int safeShadowDim = shadowTileDim <= 0 ? 0 : (shadowTileDim <= 512 ? 512 : 1024);
            var parts = new List<string>
            {
                string.Format("--scene \"{0}\"", (scenePath ?? "").Trim().Trim('"')),
                BuildCommonRuntimeArgs(targetFps, parentPid, stopEventName, readyEventName, pauseOccluded, freeVramOnPause, mute, volumePct, highPerfGpu, lowPriority, highPrecisionTimer, renderScalePct, glassBackdropQuality),
                bloomEnabled ? "--bloom" : "--no-bloom",
                string.Format("--shadow-dim {0}", safeShadowDim),
                reflectionsEnabled ? "--reflections" : "--no-reflections",
                ssaoEnabled ? "--ssao" : "--no-ssao"
            };
            if (!string.IsNullOrWhiteSpace(assetsDir))
                parts.Add(string.Format("--assets \"{0}\"", assetsDir!.Trim().Trim('"')));
            if (!string.IsNullOrWhiteSpace(propsPath))
                parts.Add(string.Format("--props \"{0}\"", propsPath!.Trim().Trim('"')));
            return string.Join(" ", parts);
        }

        public static string BuildVideoLaunchArguments(
            string videoPath,
            int targetFps,
            int parentPid,
            string stopEventName,
            string? readyEventName,
            bool pauseOccluded,
            bool freeVramOnPause,
            bool mute,
            int volumePct,
            bool highPerfGpu,
            string fit = "cover",
            bool lowPriority = false,
            bool highPrecisionTimer = true,
            int renderScalePct = 100,
            string? glassBackdropQuality = null)
        {
            string safeFit = string.IsNullOrWhiteSpace(fit) ? "cover" : fit.Trim().Trim('"');
            return string.Format(
                "--video \"{0}\" --fit \"{1}\" {2}",
                (videoPath ?? "").Trim().Trim('"'),
                safeFit,
                BuildCommonRuntimeArgs(targetFps, parentPid, stopEventName, readyEventName, pauseOccluded, freeVramOnPause, mute, volumePct, highPerfGpu, lowPriority, highPrecisionTimer, renderScalePct, glassBackdropQuality));
        }

        public static string BuildWebLaunchArguments(
            string webPath,
            string? propsPath,
            int targetFps,
            int parentPid,
            string stopEventName,
            string? readyEventName,
            bool pauseOccluded,
            bool mute,
            int volumePct,
            bool highPerfGpu,
            bool lowPriority = false,
            bool highPrecisionTimer = true,
            int renderScalePct = 100,
            string? glassBackdropQuality = null)
        {
            var parts = new List<string>
            {
                string.Format("--web \"{0}\"", (webPath ?? "").Trim().Trim('"')),
                BuildCommonRuntimeArgs(targetFps, parentPid, stopEventName, readyEventName, pauseOccluded, false, mute, volumePct, highPerfGpu, lowPriority, highPrecisionTimer, renderScalePct, glassBackdropQuality)
            };
            if (!string.IsNullOrWhiteSpace(propsPath))
                parts.Add(string.Format("--props \"{0}\"", propsPath!.Trim().Trim('"')));
            return string.Join(" ", parts);
        }

        public static string BuildAppLaunchArguments(
            string appPath,
            int parentPid,
            string stopEventName,
            string? readyEventName,
            bool pauseOccluded,
            string? glassBackdropQuality = null)
        {
            return string.Format(
                "--app \"{0}\" {1}",
                (appPath ?? "").Trim().Trim('"'),
                BuildCommonRuntimeArgs(30, parentPid, stopEventName, readyEventName, pauseOccluded, false, true, 0, false, glassBackdropQuality: glassBackdropQuality));
        }

        private static bool RunHeadlessProbe(string args, int timeoutMs, string diagTag, string? exePath = null)
        {
            string? bin = string.IsNullOrWhiteSpace(exePath) ? TryFindExecutablePath() : exePath;
            if (string.IsNullOrEmpty(bin) || !File.Exists(bin))
                return false;
            try
            {
                var psi = new ProcessStartInfo(bin, args)
                {
                    UseShellExecute = false,
                    CreateNoWindow = true
                };
                using var p = Process.Start(psi);
                if (p == null) return false;
                if (!p.WaitForExit(timeoutMs))
                {
                    try { p.Kill(); } catch (Exception diagEx) { DiagLog.Swallow(diagTag + ".Kill", diagEx); }
                    return false;
                }
                return p.ExitCode == 0;
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow(diagTag, diagEx);
                return false;
            }
        }

        public static bool ProbePackHeadless(string packDir, string? exePath = null)
        {
            if (string.IsNullOrWhiteSpace(packDir)) return false;
            return RunHeadlessProbe(
                string.Format("--check-pack \"{0}\"", packDir.Trim().Trim('"')),
                3000, "NativeWallpaperRustRunner.ProbePackHeadless", exePath);
        }

        public static bool ProbeSceneHeadless(string scenePath, string? assetsDir = null, string? exePath = null)
        {
            if (string.IsNullOrWhiteSpace(scenePath)) return false;
            string? resolvedAssets = TryFindWeAssetsDirectory(null, assetsDir);
            string args = string.IsNullOrWhiteSpace(resolvedAssets)
                ? string.Format("--check-scene \"{0}\"", scenePath.Trim().Trim('"'))
                : string.Format("--check-scene \"{0}\" --assets \"{1}\"", scenePath.Trim().Trim('"'), resolvedAssets!.Trim().Trim('"'));
            return RunHeadlessProbe(args, 5000, "NativeWallpaperRustRunner.ProbeSceneHeadless", exePath);
        }

        public static bool ProbeVideoHeadless(string videoPath, string? exePath = null)
        {
            if (string.IsNullOrWhiteSpace(videoPath)) return false;
            return RunHeadlessProbe(
                string.Format("--check-video \"{0}\"", videoPath.Trim().Trim('"')),
                3000, "NativeWallpaperRustRunner.ProbeVideoHeadless", exePath);
        }

        public static bool ProbeWebHeadless(string webPath, string? exePath = null)
        {
            if (string.IsNullOrWhiteSpace(webPath)) return false;
            return RunHeadlessProbe(
                string.Format("--check-web \"{0}\"", webPath.Trim().Trim('"')),
                3000, "NativeWallpaperRustRunner.ProbeWebHeadless", exePath);
        }

        public static bool ProbeAppHeadless(string appPath, string? exePath = null)
        {
            if (string.IsNullOrWhiteSpace(appPath)) return false;
            return RunHeadlessProbe(
                string.Format("--check-app \"{0}\"", appPath.Trim().Trim('"')),
                3000, "NativeWallpaperRustRunner.ProbeAppHeadless", exePath);
        }

        private const string SharedRustStopEventName = "DeskPilot_RustWpStop_Active";

        /// <summary>
        /// Exact resident `deskpilot-host.exe` PID passed via `--parent-pid` into `--console-host`
        /// so wallpaper workers always bind to the true main resident host (never the watchdog child).
        /// </summary>
        public static volatile int KnownResidentHostPid = 0;

        /// <summary>
        /// When launched from the ephemeral `--console-host` settings process, bind the wallpaper worker
        /// to the resident `deskpilot-host` PID instead of `--console-host` so closing the console window
        /// to background NEVER kills the active live wallpaper!
        /// </summary>
        private static int ResolveWallpaperWatchdogParentPid()
        {
            if (Program.IsConsoleHostProcess)
            {
                int knownPid = KnownResidentHostPid;
                if (knownPid > 0 && knownPid != Environment.ProcessId)
                {
                    try
                    {
                        using var kp = Process.GetProcessById(knownPid);
                        if (!kp.HasExited) return knownPid;
                    }
                    catch (Exception diagEx) { DiagLog.Swallow("NativeWallpaperRustRunner.CheckKnownHostPid", diagEx); }
                }
                try
                {
                    var hosts = Process.GetProcessesByName("deskpilot-host");
                    int bestPid = 0;
                    long bestWs = -1;
                    foreach (var p in hosts)
                    {
                        try
                        {
                            if (!p.HasExited && p.Id != Environment.ProcessId)
                            {
                                long ws = p.WorkingSet64;
                                if (bestPid == 0 || ws > bestWs)
                                {
                                    bestPid = p.Id;
                                    bestWs = ws;
                                }
                            }
                        }
                        catch (Exception diagEx) { DiagLog.Swallow("NativeWallpaperRustRunner.InspectHostProcess", diagEx); }
                        finally
                        {
                            try { p.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("NativeWallpaperRustRunner.DisposeHostProcess", diagEx); }
                        }
                    }
                    if (bestPid > 0) return bestPid;
                }
                catch (Exception diagEx)
                {
                    DiagLog.Swallow("NativeWallpaperRustRunner.ResolveResidentHostPid", diagEx);
                }
                // Do not tie wallpaper lifetime to ephemeral console-host if resident host wasn't found.
                return 0;
            }
            return Environment.ProcessId;
        }

        private static bool HasAnyExternalRustWallpaperProcess()
        {
            try
            {
                var procs = Process.GetProcessesByName("deskpilot-wallpaper");
                bool any = false;
                foreach (var p in procs)
                {
                    try { if (!p.HasExited) any = true; } catch (Exception diagEx) { DiagLog.Swallow("NativeWallpaperRustRunner.CheckExternalWallpaper", diagEx); }
                    finally { try { p.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("NativeWallpaperRustRunner.DisposeExternalWallpaper", diagEx); } }
                }
                return any;
            }
            catch
            {
                return false;
            }
        }

        private static void StopExternalRustWallpaperProcesses(int excludePid)
        {
            try
            {
                if (EventWaitHandle.TryOpenExisting(SharedRustStopEventName, out var existingEv))
                {
                    using (existingEv)
                    {
                        existingEv.Set();
                    }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("NativeWallpaperRustRunner.SignalExternalStopEvent", diagEx); }

            try
            {
                var procs = Process.GetProcessesByName("deskpilot-wallpaper");
                var active = new List<Process>();
                foreach (var p in procs)
                {
                    try
                    {
                        if (p.Id == excludePid || p.HasExited)
                        {
                            p.Dispose();
                            continue;
                        }
                        active.Add(p);
                    }
                    catch (Exception diagEx)
                    {
                        DiagLog.Swallow("NativeWallpaperRustRunner.FilterExternalWallpaper", diagEx);
                        try { p.Dispose(); } catch (Exception dEx) { DiagLog.Swallow("NativeWallpaperRustRunner.DisposeFilteredWallpaper", dEx); }
                    }
                }

                if (active.Count > 0)
                {
                    var waitSw = Stopwatch.StartNew();
                    foreach (var p in active)
                    {
                        try
                        {
                            int rem = (int)Math.Max(0, 250 - waitSw.ElapsedMilliseconds);
                            if (rem > 0 && !p.HasExited)
                                p.WaitForExit(rem);
                            if (!p.HasExited)
                            {
                                KillProcessTreeSafe(p);
                                try { p.WaitForExit(150); } catch (Exception wEx) { DiagLog.Swallow("NativeWallpaperRustRunner.WaitKilledExternalWallpaper", wEx); }
                            }
                        }
                        catch (Exception diagEx) { DiagLog.Swallow("NativeWallpaperRustRunner.KillExternalWallpaper", diagEx); }
                        finally
                        {
                            try { p.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("NativeWallpaperRustRunner.DisposeKilledWallpaper", diagEx); }
                        }
                    }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("NativeWallpaperRustRunner.StopExternalWallpaperProcesses", diagEx); }
        }

        public bool IsRunning
        {
            get
            {
                lock (_lock)
                {
                    if (_proc != null && !_proc.HasExited) return true;
                }
                return Program.IsConsoleHostProcess && HasAnyExternalRustWallpaperProcess();
            }
        }

        public bool Start(string packDir, int targetFps, bool pauseOccluded, string? glassBackdropQuality = null)
        {
            Stop();
            string? bin = TryFindExecutablePath();
            if (string.IsNullOrEmpty(bin) || string.IsNullOrWhiteSpace(packDir) || !Directory.Exists(packDir))
                return false;

            lock (_lock)
            {
                try
                {
                    StopExternalRustWallpaperProcesses(0);
                    _stopEventName = SharedRustStopEventName;
                    _stopEvent = new EventWaitHandle(false, EventResetMode.ManualReset, _stopEventName);
                    _stopEvent.Reset();
                    int ownerPid = ResolveWallpaperWatchdogParentPid();
                    string effGlassQuality = string.IsNullOrWhiteSpace(glassBackdropQuality)
                        ? DesktopEngine.ActiveGlassBackdropQuality
                        : glassBackdropQuality;
                    string args = BuildLaunchArguments(packDir, targetFps, ownerPid, _stopEventName, pauseOccluded, effGlassQuality);
                    var psi = new ProcessStartInfo(bin, args)
                    {
                        UseShellExecute = false,
                        CreateNoWindow = true,
                        WorkingDirectory = Path.GetDirectoryName(bin) ?? ""
                    };
                    _proc = Process.Start(psi);
                    _activeScenePath = packDir;
                    _activeKind = RustWallpaperKind.Pack;
                    return _proc != null;
                }
                catch (Exception diagEx)
                {
                    DiagLog.Swallow("NativeWallpaperRustRunner.Start", diagEx);
                    StopLocked();
                    return false;
                }
            }
        }

        /// <summary>
        /// Launches a Wallpaper Engine Scene wallpaper (`scene.pkg` or project folder) in the isolated
        /// pure-Rust `deskpilot-wallpaper.exe` process with glitch-free `--ready-event` handover.
        /// </summary>
        public bool StartScene(
            string scenePath,
            string? assetsDir,
            int targetFps,
            bool pauseOccluded,
            bool freeVramOnPause,
            bool mute,
            int volumePct,
            bool highPerfGpu,
            out string error,
            string? glassBackdropQuality = null)
        {
            return StartUnified(
                RustWallpaperKind.Scene,
                scenePath,
                assetsDir,
                null,
                targetFps,
                pauseOccluded,
                freeVramOnPause,
                mute,
                volumePct,
                highPerfGpu,
                out error,
                glassBackdropQuality: glassBackdropQuality);
        }

        /// <summary>
        /// Launches any Wallpaper Engine wallpaper type (Scene / Video / Web / App) in the isolated
        /// pure-Rust `deskpilot-wallpaper.exe` process with glitch-free `--ready-event` handover.
        /// </summary>
        public bool StartUnified(
            RustWallpaperKind kind,
            string targetPath,
            string? assetsDir,
            string? propsPath,
            int targetFps,
            bool pauseOccluded,
            bool freeVramOnPause,
            bool mute,
            int volumePct,
            bool highPerfGpu,
            out string error,
            bool lowPriority = false,
            bool highPrecisionTimer = true,
            int renderScalePct = 100,
            bool bloomEnabled = true,
            int shadowTileDim = 1024,
            bool reflectionsEnabled = true,
            bool ssaoEnabled = true,
            string? glassBackdropQuality = null)
        {
            error = "";
            string? bin = TryFindExecutablePath();
            if (string.IsNullOrEmpty(bin) || !File.Exists(bin))
            {
                error = "未找到纯 Rust 壁纸引擎 deskpilot-wallpaper.exe。";
                return false;
            }
            bool validTarget = !string.IsNullOrWhiteSpace(targetPath)
                && (Directory.Exists(targetPath) || File.Exists(targetPath)
                    || (kind == RustWallpaperKind.Web && IsHttpUrl(targetPath)));
            if (!validTarget)
            {
                error = "目标壁纸路径不存在。";
                return false;
            }

            string? resolvedAssets = null;
            if (kind == RustWallpaperKind.Scene)
            {
                resolvedAssets = TryFindWeAssetsDirectory(null, assetsDir);
                if (string.IsNullOrWhiteSpace(resolvedAssets))
                {
                    error = "未检测到公共 Scene 资源包（assets/shaders + materials）。";
                    return false;
                }
            }

            int myEpoch = Volatile.Read(ref _startEpoch);

            // Retire any existing wallpaper worker FIRST (with a tight 250ms graceful wait + kill)
            // so WebView2 `webview-wallpaper` profile directory never hits 0x8007139F lock conflicts
            // and heavy old/new GPU/CPU/IO processes never contend simultaneously.
            lock (_lock)
            {
                StopLocked();
                StopExternalRustWallpaperProcesses(0);
            }

            if (Volatile.Read(ref _startEpoch) != myEpoch)
            {
                error = "壁纸切换已由最新操作取代。";
                return false;
            }

            int ownerPid = ResolveWallpaperWatchdogParentPid();
            string newStopName = "DeskPilot_RustWpStop_" + Guid.NewGuid().ToString("N");
            string newReadyName = "DeskPilot_RustWpReady_" + Guid.NewGuid().ToString("N");
            EventWaitHandle? newStopEvent = null;
            EventWaitHandle? newReadyEvent = null;
            Process? newProc = null;
            ManualResetEventSlim? stderrEof = null;
            var stderrLock = new object();
            var stderrBuf = new StringBuilder(512);
            const int MaxStderrChars = 4096;
            bool stderrCapturing = true;

            try
            {
                newStopEvent = new EventWaitHandle(false, EventResetMode.ManualReset, newStopName);
                newReadyEvent = new EventWaitHandle(false, EventResetMode.ManualReset, newReadyName);
                stderrEof = new ManualResetEventSlim(false);
                string effGlassQuality = string.IsNullOrWhiteSpace(glassBackdropQuality)
                    ? DesktopEngine.ActiveGlassBackdropQuality
                    : glassBackdropQuality;
                string args = kind switch
                {
                    RustWallpaperKind.Scene => BuildSceneLaunchArguments(
                        targetPath, resolvedAssets, targetFps, ownerPid,
                        newStopName, newReadyName, pauseOccluded, freeVramOnPause, mute, volumePct, highPerfGpu, propsPath,
                        lowPriority, highPrecisionTimer, renderScalePct,
                        bloomEnabled, shadowTileDim, reflectionsEnabled, ssaoEnabled, effGlassQuality),
                    RustWallpaperKind.Video => BuildVideoLaunchArguments(
                        targetPath, targetFps, ownerPid,
                        newStopName, newReadyName, pauseOccluded, freeVramOnPause, mute, volumePct, highPerfGpu, "cover",
                        lowPriority, highPrecisionTimer, renderScalePct, effGlassQuality),
                    RustWallpaperKind.Web => BuildWebLaunchArguments(
                        targetPath, propsPath, targetFps, ownerPid,
                        newStopName, newReadyName, pauseOccluded, mute, volumePct, highPerfGpu,
                        lowPriority, highPrecisionTimer, renderScalePct, effGlassQuality),
                    RustWallpaperKind.App => BuildAppLaunchArguments(
                        targetPath, ownerPid, newStopName, newReadyName, pauseOccluded, effGlassQuality),
                    _ => BuildLaunchArguments(targetPath, targetFps, ownerPid, newStopName, pauseOccluded, effGlassQuality),
                };

                var psi = new ProcessStartInfo(bin, args)
                {
                    UseShellExecute = false,
                    CreateNoWindow = true,
                    RedirectStandardError = true,
                    StandardErrorEncoding = Encoding.UTF8,
                    WorkingDirectory = Path.GetDirectoryName(bin) ?? ""
                };
                newProc = new Process { StartInfo = psi };
                newProc.ErrorDataReceived += (_, ev) =>
                {
                    if (ev.Data == null)
                    {
                        try { stderrEof?.Set(); } catch (Exception diagEx) { DiagLog.Swallow("NativeWallpaperRustRunner.StderrEofSet", diagEx); }
                        return;
                    }
                    lock (stderrLock)
                    {
                        if (!stderrCapturing) return;
                        if (stderrBuf.Length + ev.Data.Length + 1 > MaxStderrChars)
                        {
                            int keep = Math.Max(0, MaxStderrChars - ev.Data.Length - 1);
                            if (keep == 0)
                            {
                                stderrBuf.Clear();
                            }
                            else if (stderrBuf.Length > keep)
                            {
                                stderrBuf.Remove(0, stderrBuf.Length - keep);
                            }
                        }
                        if (ev.Data.Length > MaxStderrChars)
                            stderrBuf.Append(ev.Data, ev.Data.Length - MaxStderrChars, MaxStderrChars);
                        else
                            stderrBuf.AppendLine(ev.Data);
                    }
                };
                if (!newProc.Start())
                {
                    error = "无法启动纯 Rust 壁纸渲染进程。";
                    return false;
                }
                newProc.BeginErrorReadLine();

                // Wait up to 8s for frame-1 ready signal (or early exit / supersede).
                var sw = Stopwatch.StartNew();
                bool ready = false;
                while (sw.ElapsedMilliseconds < 8000)
                {
                    if (Volatile.Read(ref _startEpoch) != myEpoch)
                    {
                        error = "壁纸切换已由最新操作取代。";
                        return false;
                    }
                    if (newReadyEvent.WaitOne(40))
                    {
                        ready = true;
                        break;
                    }
                    if (newProc.HasExited)
                    {
                        try { stderrEof.Wait(150); } catch (Exception diagEx) { DiagLog.Swallow("NativeWallpaperRustRunner.StderrEofWaitEarly", diagEx); }
                        string summary;
                        lock (stderrLock) { summary = FormatWorkerStderrSummary(stderrBuf.ToString()); }
                        error = string.IsNullOrEmpty(summary)
                            ? string.Format("纯 Rust 壁纸渲染进程提前退出（ExitCode={0}）。", newProc.ExitCode)
                            : string.Format("纯 Rust 壁纸渲染进程提前退出（ExitCode={0}）：{1}", newProc.ExitCode, summary);
                        return false;
                    }
                }

                if (!ready)
                {
                    if (newProc.HasExited)
                    {
                        try { stderrEof.Wait(150); } catch (Exception diagEx) { DiagLog.Swallow("NativeWallpaperRustRunner.StderrEofWaitTimeout", diagEx); }
                        string summary;
                        lock (stderrLock) { summary = FormatWorkerStderrSummary(stderrBuf.ToString()); }
                        error = string.IsNullOrEmpty(summary)
                            ? string.Format("纯 Rust 壁纸渲染初始化失败（ExitCode={0}）。", newProc.ExitCode)
                            : string.Format("纯 Rust 壁纸渲染初始化失败（ExitCode={0}）：{1}", newProc.ExitCode, summary);
                    }
                    else
                    {
                        string summary;
                        lock (stderrLock) { summary = FormatWorkerStderrSummary(stderrBuf.ToString()); }
                        error = string.IsNullOrEmpty(summary)
                            ? "纯 Rust 壁纸渲染初始化超时（未在规定时间内就绪）。"
                            : "纯 Rust 壁纸渲染初始化超时：" + summary;
                    }
                    return false;
                }

                lock (_lock)
                {
                    if (Volatile.Read(ref _startEpoch) != myEpoch)
                    {
                        error = "壁纸切换已由最新操作取代。";
                        return false;
                    }
                    StopLocked();
                    StopExternalRustWallpaperProcesses(newProc.Id);
                    _proc = newProc;
                    _stopEvent = newStopEvent;
                    _stopEventName = newStopName;
                    _activeScenePath = targetPath;
                    _activeKind = kind;
                    newProc = null;
                    newStopEvent = null;
                }
                lock (stderrLock)
                {
                    stderrCapturing = false;
                    stderrBuf.Clear();
                }
                return true;
            }
            catch (Exception ex)
            {
                DiagLog.Swallow("NativeWallpaperRustRunner.StartUnified", ex);
                error = "启动纯 Rust 壁纸渲染器异常：" + ex.Message;
                return false;
            }
            finally
            {
                lock (stderrLock)
                {
                    stderrCapturing = false;
                    stderrBuf.Clear();
                }
                if (stderrEof != null)
                {
                    try { stderrEof.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("NativeWallpaperRustRunner.DisposeStderrEof", diagEx); }
                }
                if (newReadyEvent != null)
                {
                    try { newReadyEvent.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("NativeWallpaperRustRunner.DisposeReady", diagEx); }
                }
                if (newProc != null)
                {
                    KillProcessTreeSafe(newProc);
                    try { newProc.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("NativeWallpaperRustRunner.DisposeFailed", diagEx); }
                }
                if (newStopEvent != null)
                {
                    try { newStopEvent.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("NativeWallpaperRustRunner.DisposeStop", diagEx); }
                }
            }
        }

        public void Stop()
        {
            CancelPendingStart();
            lock (_lock)
            {
                StopLocked();
                StopExternalRustWallpaperProcesses(0);
            }
        }

        private void StopLocked()
        {
            if (_stopEvent != null)
            {
                try { _stopEvent.Set(); } catch (Exception diagEx) { DiagLog.Swallow("NativeWallpaperRustRunner.SignalStop", diagEx); }
            }
            if (_proc != null)
            {
                try
                {
                    if (!_proc.HasExited && !_proc.WaitForExit(250))
                    {
                        KillProcessTreeSafe(_proc);
                        try { _proc.WaitForExit(150); } catch (Exception wEx) { DiagLog.Swallow("NativeWallpaperRustRunner.WaitKilledProcess", wEx); }
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("NativeWallpaperRustRunner.StopProcess", diagEx); }
                try { _proc.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("NativeWallpaperRustRunner.DisposeProcess", diagEx); }
                _proc = null;
            }
            if (_stopEvent != null)
            {
                try { _stopEvent.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("NativeWallpaperRustRunner.DisposeEvent", diagEx); }
                _stopEvent = null;
            }
            _stopEventName = null;
            _activeScenePath = null;
            _activeKind = null;
        }

        public void Dispose()
        {
            // CRITICAL: When ephemeral `--console-host` exits to background, detach cleanly without
            // killing the resident `deskpilot-wallpaper.exe` process owned by `deskpilot-host.exe`!
            if (Program.IsConsoleHostProcess)
            {
                lock (_lock)
                {
                    try { _proc?.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("NativeWallpaperRustRunner.DisposeProc", diagEx); }
                    _proc = null;
                    try { _stopEvent?.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("NativeWallpaperRustRunner.DisposeStopEvent", diagEx); }
                    _stopEvent = null;
                    _stopEventName = null;
                }
                return;
            }
            Stop();
        }
    }
}
