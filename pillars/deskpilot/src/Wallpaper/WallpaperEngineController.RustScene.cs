using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Threading;
using System.Threading.Tasks;
using System.Web.Script.Serialization;

namespace DeskPilot
{
    public static partial class WallpaperEngineController
    {
        private static readonly NativeWallpaperRustRunner _rustSceneRunner = new NativeWallpaperRustRunner();
        private static string _rustSceneActivePath = "";
        private static string _rustSceneActiveTitle = "";
        private static WeWallpaperItem _rustSceneLastItem;
        private static bool _rustSceneMuted;
        private static bool _rustScenePaused;

        public static bool IsRustSceneRunning
        {
            get { return _rustSceneRunner.IsRunning; }
        }

        public static bool IsSceneWallpaperItem(WeWallpaperItem item)
        {
            if (item == null) return false;
            if (string.Equals(item.Type, "scene", StringComparison.OrdinalIgnoreCase)) return true;
            if (item.IsPkg) return true;
            string content = item.ContentFilePath ?? "";
            return content.EndsWith(".pkg", StringComparison.OrdinalIgnoreCase);
        }

        internal static void CancelPendingRustStart()
        {
            _rustSceneRunner.CancelPendingStart();
        }

        private static bool IsHttpUrl(string path)
        {
            if (string.IsNullOrWhiteSpace(path)) return false;
            string s = path.Trim();
            return s.StartsWith("http://", StringComparison.OrdinalIgnoreCase)
                || s.StartsWith("https://", StringComparison.OrdinalIgnoreCase);
        }

        private static bool HasRenderableSceneAsset(WeWallpaperItem item)
        {
            if (item == null) return false;
            if (item.IsPkg) return true;

            string content = (item.ContentFilePath ?? "").Trim();
            if (!string.IsNullOrEmpty(content) && File.Exists(content))
            {
                if (content.EndsWith(".pkg", StringComparison.OrdinalIgnoreCase)) return true;
                if (string.Equals(Path.GetFileName(content), "scene.json", StringComparison.OrdinalIgnoreCase)) return true;
            }

            string dir = !string.IsNullOrEmpty(item.FolderPath) && Directory.Exists(item.FolderPath)
                ? item.FolderPath
                : (!string.IsNullOrEmpty(item.ProjectJsonPath) ? Path.GetDirectoryName(item.ProjectJsonPath) : "");
            if (string.IsNullOrEmpty(dir) || !Directory.Exists(dir)) return false;

            try
            {
                if (File.Exists(Path.Combine(dir, "scene.pkg"))) return true;
                if (File.Exists(Path.Combine(dir, "scene.json"))) return true;
                if (Directory.EnumerateFiles(dir, "*.pkg").Any()) return true;
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("WallpaperEngineController.HasRenderableSceneAsset", diagEx);
            }

            if (!string.IsNullOrEmpty(item.ProjectJsonPath) && File.Exists(item.ProjectJsonPath))
            {
                try
                {
                    var ser = new JavaScriptSerializer { MaxJsonLength = 2 * 1024 * 1024 };
                    var pj = ReadProjectJson(item.ProjectJsonPath, ser);
                    if (pj != null && pj.ContainsKey("file"))
                    {
                        string fileVal = Convert.ToString(pj["file"] ?? "").Trim();
                        if (fileVal.EndsWith(".pkg", StringComparison.OrdinalIgnoreCase)
                            || string.Equals(Path.GetFileName(fileVal), "scene.json", StringComparison.OrdinalIgnoreCase))
                        {
                            string candidate = Path.Combine(dir, fileVal.Replace("/", "\\").TrimStart('\\'));
                            if (File.Exists(candidate)) return true;
                        }
                    }
                }
                catch (Exception diagEx)
                {
                    DiagLog.Swallow("WallpaperEngineController.HasRenderableSceneAsset.ProjectJson", diagEx);
                }
            }

            return false;
        }

        private static bool TryGetUnsupportedRustSceneReason(WeWallpaperItem item, out string reason)
        {
            reason = "";
            if (item == null) return false;
            string t = (item.Type ?? "").Trim().ToLowerInvariant();
            if (t != "live2d" && t != "preset" && t != "music")
                return false;

            if (HasRenderableSceneAsset(item))
                return false;

            reason = t switch
            {
                "live2d" => "该壁纸为 Live2D 模型格式（未包含 scene.json / scene.pkg），纯 Rust 壁纸引擎暂不支持直接渲染。",
                "preset" => "该条目为效果预设（preset，未包含独立 scene.json / scene.pkg），无法单独作为壁纸渲染。",
                "music" => "该条目为音频/音乐资源（music，未包含 scene.json / scene.pkg），无法作为桌面壁纸渲染。",
                _ => "该壁纸格式暂不支持作为 Scene 壁纸渲染。"
            };
            return true;
        }

        internal static RustWallpaperKind ResolveRustWallpaperKind(WeWallpaperItem item)
        {
            if (item == null) return RustWallpaperKind.Scene;
            string t = (item.Type ?? "").Trim().ToLowerInvariant();
            if (t == "video") return RustWallpaperKind.Video;
            if (t == "web") return RustWallpaperKind.Web;
            if (t == "application" || t == "app") return RustWallpaperKind.App;
            if (IsSceneWallpaperItem(item)) return RustWallpaperKind.Scene;

            string rawContent = (item.ContentFilePath ?? "").Trim();
            if (IsHttpUrl(rawContent)) return RustWallpaperKind.Web;

            string content = rawContent.ToLowerInvariant();
            string ext = Path.GetExtension(content);
            if (ext == ".html" || ext == ".htm") return RustWallpaperKind.Web;
            if (ext == ".exe") return RustWallpaperKind.App;
            if (ext == ".mp4" || ext == ".m4v" || ext == ".webm" || ext == ".mov" || ext == ".avi" || ext == ".wmv" || ext == ".mkv"
                || ext == ".png" || ext == ".jpg" || ext == ".jpeg" || ext == ".gif" || ext == ".webp" || ext == ".bmp")
                return RustWallpaperKind.Video;
            return RustWallpaperKind.Scene;
        }

        internal static void StopRustSceneRunner(bool clearLastItem = false)
        {
            _rustSceneRunner.Stop();
            _rustSceneActivePath = "";
            _rustSceneActiveTitle = "";
            if (clearLastItem)
            {
                _rustSceneLastItem = null;
                _rustScenePaused = false;
            }
        }

        private static string ResolvePreferredInstallDir(string localRootDir, string exePath, bool skipAppData)
        {
            string localRenderer = string.IsNullOrWhiteSpace(localRootDir)
                ? ""
                : Path.Combine(localRootDir, @"DeskPilotRuntime\Renderer");
            if (!string.IsNullOrEmpty(localRenderer) && Directory.Exists(localRenderer))
                return localRenderer;

            if (!skipAppData)
            {
                try
                {
                    string appDataRenderer = Path.Combine(
                        Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData),
                        @"DeskPilot\Renderer");
                    if (Directory.Exists(appDataRenderer)) return appDataRenderer;
                }
                catch (Exception diagEx)
                {
                    DiagLog.Swallow("WallpaperEngineController.ResolvePreferredInstallDir", diagEx);
                }
            }
            return string.IsNullOrEmpty(exePath) ? localRenderer : Path.GetDirectoryName(exePath);
        }

        internal static bool HasManagedWeExecutable(WeInstallStatus st)
        {
            // DeskPilot uses its own pure-Rust `deskpilot-wallpaper.exe` engine exclusively;
            // legacy Wallpaper Engine (`wallpaper64.exe`) execution is permanently retired.
            return false;
        }

        internal static bool IsManagedWePkgBlocked(WeInstallStatus st, WeWallpaperItem item)
        {
            if (st == null || item == null || !item.IsPkg || item.PkgVersion < 24) return false;
            string realVer = !string.IsNullOrEmpty(st.InstallDir) ? ReadEngineVersion(st.InstallDir) : "";
            string effVer = !string.IsNullOrEmpty(realVer) ? realVer : st.EngineVersion;
            return IsVersionLowerThan(effVer, 2, 8);
        }

        internal static bool ShouldUseRustWallpaperEngine(WeInstallStatus st, WeWallpaperItem item, RustWallpaperKind rustKind)
        {
            return rustKind == RustWallpaperKind.Scene
                ? (st != null && st.IsRustSceneCapable)
                : NativeWallpaperRustRunner.IsEngineAvailable();
        }

        internal static bool RetireLegacyManagedWeProcesses()
        {
            bool retiredAny = false;
            foreach (string procName in new[] { "wallpaper64", "wallpaper32", "webwallpaper64", "webwallpaper32" })
            {
                System.Diagnostics.Process[] procs;
                try { procs = System.Diagnostics.Process.GetProcessesByName(procName); }
                catch { continue; }
                foreach (var p in procs)
                using (p)
                {
                    try
                    {
                        string fn = p.MainModule != null ? p.MainModule.FileName : "";
                        if (string.IsNullOrEmpty(fn)) continue;
                        string dir = Path.GetDirectoryName(fn) ?? "";
                        bool isDeskPilotLegacy = IsManagedRendererDir(dir)
                            || dir.EndsWith(@"DeskPilotRuntime\Renderer", StringComparison.OrdinalIgnoreCase)
                            || dir.IndexOf(@"\DeskPilotRuntime\Renderer\", StringComparison.OrdinalIgnoreCase) >= 0;
                        if (!isDeskPilotLegacy) continue;
                        if (!p.HasExited)
                        {
                            if (!p.CloseMainWindow() || !p.WaitForExit(600))
                            {
                                p.Kill();
                                p.WaitForExit(1500);
                            }
                        }
                        retiredAny = true;
                    }
                    catch (Exception diagEx)
                    {
                        DiagLog.Swallow("WallpaperEngineController.RetireLegacyManagedWeProcesses", diagEx);
                    }
                }
            }
            return retiredAny;
        }

        private static void PopulateRustSceneStatus(WeInstallStatus st, string localRootDir, bool skipRunningProbe)
        {
            if (st == null) return;
            st.IsRustSceneCapable = NativeWallpaperRustRunner.IsSceneRendererAvailable(localRootDir);
            string rustExe = NativeWallpaperRustRunner.TryFindExecutablePath(localRootDir);
            if (string.IsNullOrEmpty(rustExe)) return;

            st.IsInstalled = true;
            st.IsRenderer = true;
            st.ExePath = rustExe;
            st.EngineVersion = "2.9.99-rust";
            if (string.IsNullOrEmpty(st.InstallDir))
                st.InstallDir = ResolvePreferredInstallDir(localRootDir, rustExe, skipRunningProbe);
            if (string.IsNullOrEmpty(st.ConfigPath))
                PopulateConfigState(st);

            if (!skipRunningProbe && _rustSceneRunner.IsRunning)
            {
                st.IsRunning = true;
                if (!string.IsNullOrEmpty(_rustSceneActivePath))
                    st.ActiveFileRaw = _rustSceneActivePath;
                if (!string.IsNullOrEmpty(_rustSceneActiveTitle))
                    st.ActiveTitle = _rustSceneActiveTitle;
            }
            else
            {
                st.IsRunning = false;
            }
        }

        private static string ResolveTargetForRust(WeWallpaperItem item, RustWallpaperKind kind)
        {
            if (item == null) return "";
            if (kind == RustWallpaperKind.Video || kind == RustWallpaperKind.App)
            {
                if (!string.IsNullOrEmpty(item.ContentFilePath) && File.Exists(item.ContentFilePath))
                    return item.ContentFilePath;
                if (!string.IsNullOrEmpty(item.FolderPath) && Directory.Exists(item.FolderPath))
                    return item.FolderPath;
                return "";
            }
            if (kind == RustWallpaperKind.Web)
            {
                if (!string.IsNullOrEmpty(item.FolderPath) && Directory.Exists(item.FolderPath))
                    return item.FolderPath;
                if (!string.IsNullOrEmpty(item.ProjectJsonPath) && File.Exists(item.ProjectJsonPath))
                    return Path.GetDirectoryName(item.ProjectJsonPath) ?? item.ProjectJsonPath;
                if (IsHttpUrl(item.ContentFilePath))
                    return item.ContentFilePath.Trim();
                if (!string.IsNullOrEmpty(item.ContentFilePath) && File.Exists(item.ContentFilePath))
                    return item.ContentFilePath;
                return "";
            }
            if (!string.IsNullOrEmpty(item.FolderPath) && Directory.Exists(item.FolderPath))
                return item.FolderPath;
            if (!string.IsNullOrEmpty(item.ContentFilePath) && File.Exists(item.ContentFilePath))
                return item.ContentFilePath;
            if (!string.IsNullOrEmpty(item.ProjectJsonPath) && File.Exists(item.ProjectJsonPath))
                return Path.GetDirectoryName(item.ProjectJsonPath) ?? item.ProjectJsonPath;
            return "";
        }

        private static bool ReadBoolPref(Dictionary<string, object> values, string key, bool fallback)
        {
            if (values == null || !values.TryGetValue(key, out object raw) || raw == null) return fallback;
            if (raw is bool b) return b;
            string s = Convert.ToString(raw, System.Globalization.CultureInfo.InvariantCulture) ?? "";
            if (string.Equals(s, "true", StringComparison.OrdinalIgnoreCase) || s == "1") return true;
            if (string.Equals(s, "false", StringComparison.OrdinalIgnoreCase) || s == "0") return false;
            return fallback;
        }

        private sealed class RustRuntimePrefs
        {
            public int TargetFps = 60;
            public int VolumePct = 100;
            public bool HighPerfGpu = true;
            public bool LowPriority = false;
            public bool HighPrecisionTimer = true;
            public bool PauseOccluded = true;
            public bool FreeVramOnPause = false;
            public int RenderScalePct = 100;
            public bool BloomEnabled = true;
            public int ShadowTileDim = 1024;
            public bool ReflectionsEnabled = true;
            public bool SsaoEnabled = true;
            public bool VideoAudioOutput = true;
            public string GlassBackdropQuality = "balanced";
        }

        private static int ResolveAutoDefaultRenderScalePct(string glassBackdropQuality)
        {
            try
            {
                var scr = NativeDisplayHelper.GetPrimaryScreenBounds();
                if (scr.Height >= 2000 && !string.Equals(glassBackdropQuality, "ultra", StringComparison.OrdinalIgnoreCase))
                    return 75;
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("WallpaperEngineController.ResolveAutoDefaultRenderScalePct", diagEx);
            }
            return 100;
        }

        private static RustRuntimePrefs ReadRustSceneRuntimePreferences(WeInstallStatus st)
        {
            string effGlassQuality = DeskPilotConfig.NormalizeGlassBackdropQuality(DesktopEngine.ActiveGlassBackdropQuality);
            int autoScale = ResolveAutoDefaultRenderScalePct(effGlassQuality);
            var prefs = new RustRuntimePrefs
            {
                GlassBackdropQuality = effGlassQuality,
                RenderScalePct = autoScale
            };
            try
            {
                string dir = (st != null && !string.IsNullOrEmpty(st.InstallDir))
                    ? st.InstallDir
                    : ResolveManagedRendererDir();
                if (!string.IsNullOrEmpty(dir))
                {
                    string cfgPath = Path.Combine(dir, "config.json");
                    bool hasExplicitScale = false;
                    if (File.Exists(cfgPath))
                    {
                        try
                        {
                            var rawUser = WallpaperSettings.EngineUser(WallpaperSettings.Read(cfgPath));
                            hasExplicitScale = rawUser.ContainsKey("renderscale");
                        }
                        catch (Exception diagEx)
                        {
                            DiagLog.Swallow("WallpaperEngineController.CheckExplicitRenderScale", diagEx);
                        }
                    }

                    var engine = WallpaperSettings.Engine(dir);
                    int cfgFps = (int)Math.Round(WallpaperSettings.Number(engine.Values, "fps", 60));
                    if (cfgFps >= 10 && cfgFps <= 240) prefs.TargetFps = cfgFps;

                    int cfgVol = (int)Math.Round(WallpaperSettings.Number(engine.Values, "wallpapervolume", 100));
                    prefs.VolumePct = Math.Clamp(cfgVol, 0, 100);
                    prefs.VideoAudioOutput = ReadBoolPref(engine.Values, "videoaudiooutput", true);

                    string gpuPref = WallpaperSettings.Text(engine.Values, "gpupreference").Trim().ToLowerInvariant();
                    prefs.HighPerfGpu = gpuPref != "lowpower";

                    string prio = WallpaperSettings.Text(engine.Values, "processpriority").Trim().ToLowerInvariant();
                    prefs.LowPriority = prio == "belownormal" || prio == "low";

                    prefs.HighPrecisionTimer = ReadBoolPref(engine.Values, "highprecisiontimer", true);
                    prefs.PauseOccluded = ReadBoolPref(engine.Values, "pauseonoccluded", true);
                    prefs.FreeVramOnPause = ReadBoolPref(engine.Values, "pausevram", false);

                    int scale = hasExplicitScale
                        ? (int)Math.Round(WallpaperSettings.Number(engine.Values, "renderscale", autoScale))
                        : autoScale;
                    string res = WallpaperSettings.Text(engine.Values, "resolution").Trim().ToLowerInvariant();
                    if (res == "half" && scale > 65) scale = 60;
                    prefs.RenderScalePct = Math.Clamp(scale, 50, 100);

                    string pp = WallpaperSettings.Text(engine.Values, "postprocessing").Trim().ToLowerInvariant();
                    prefs.BloomEnabled = pp != "disabled" && pp != "off" && pp != "0";

                    string sh = WallpaperSettings.Text(engine.Values, "shadows").Trim().ToLowerInvariant();
                    prefs.ShadowTileDim = sh == "disabled" || sh == "off" ? 0
                        : ((sh == "low" || sh == "medium") ? 512 : 1024);

                    prefs.ReflectionsEnabled = ReadBoolPref(engine.Values, "reflection", true);

                    string volu = WallpaperSettings.Text(engine.Values, "volumetrics").Trim().ToLowerInvariant();
                    prefs.SsaoEnabled = volu != "disabled" && volu != "off" && volu != "0";
                }
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("WallpaperEngineController.ReadRustSceneRuntimePreferences", diagEx);
            }
            return prefs;
        }

        internal static WeWallpaperItem ResolveCurrentRustItem(WeInstallStatus st)
        {
            if (_rustSceneLastItem != null) return _rustSceneLastItem;
            string activeRaw = st != null ? st.ActiveFileRaw : "";
            if (string.IsNullOrWhiteSpace(activeRaw))
            {
                var fresh = DetectStatus(false);
                activeRaw = fresh != null ? fresh.ActiveFileRaw : "";
            }
            if (string.IsNullOrWhiteSpace(activeRaw)) return null;
            return TryBuildItemFromActivePath(activeRaw);
        }

        private static void PersistActiveWallpaperToConfig(WeInstallStatus st, string activeFile)
        {
            if (string.IsNullOrWhiteSpace(activeFile)) return;
            try
            {
                string dir = (st != null && !string.IsNullOrEmpty(st.InstallDir) && CanWriteDirectorySafe(st.InstallDir))
                    ? st.InstallDir
                    : ResolveManagedRendererDir();
                if (string.IsNullOrEmpty(dir)) return;
                string cfgPath = Path.Combine(dir, "config.json");
                var root = File.Exists(cfgPath)
                    ? WallpaperSettings.Read(cfgPath)
                    : InitialConfig(new WeInstallStatus { InstallDir = dir }, activeFile);
                var gen = WallpaperSettings.Child(WallpaperSettings.Child(root, Environment.UserName), "general");
                var wc = WallpaperSettings.Child(gen, "wallpaperconfig");
                var sw = WallpaperSettings.Child(wc, "selectedwallpapers");
                var mon0 = WallpaperSettings.Child(sw, "Monitor0");
                mon0["file"] = activeFile;
                WallpaperSettings.Write(cfgPath, root);
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("WallpaperEngineController.PersistActiveWallpaperToConfig", diagEx);
            }
        }

        private static WeWallpaperItem TryBuildItemFromActivePath(string activePath)
        {
            if (string.IsNullOrWhiteSpace(activePath)) return null;
            try
            {
                string dir = File.Exists(activePath) ? Path.GetDirectoryName(activePath) : activePath;
                if (string.IsNullOrEmpty(dir) || !Directory.Exists(dir)) return null;
                var ser = new JavaScriptSerializer { MaxJsonLength = 8 * 1024 * 1024 };
                var item = TryLoadWallpaperItem(dir, NormalizeWePath(activePath), NormalizeWePath(dir), null, ser, true);
                if (item != null) return item;

                if (File.Exists(activePath))
                {
                    string ext = Path.GetExtension(activePath).ToLowerInvariant();
                    string t = ext == ".html" || ext == ".htm" ? "web"
                        : (ext == ".exe" ? "application"
                        : (Array.IndexOf(_videoExts, ext) >= 0 || ext == ".png" || ext == ".jpg" || ext == ".gif" ? "video" : "scene"));
                    return new WeWallpaperItem
                    {
                        Id = Path.GetFileName(dir),
                        Title = Path.GetFileNameWithoutExtension(activePath),
                        Type = t,
                        IsPkg = ext == ".pkg",
                        PkgVersion = ext == ".pkg" ? ReadPkgVersion(activePath) : 0,
                        FolderPath = dir,
                        ContentFilePath = activePath
                    };
                }
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("WallpaperEngineController.TryBuildItemFromActivePath", diagEx);
            }
            return null;
        }

        /// <summary>
        /// Renders any wallpaper type (Scene / Video / Web / App) via DeskPilot's pure-Rust
        /// `deskpilot-wallpaper.exe` worker (zero `wallpaper64.exe` / zero `libcef.dll`).
        /// Caller must hold `commandLock`.
        /// </summary>
        private static bool ApplyRustWallpaperLocked(
            WeInstallStatus st,
            WeWallpaperItem item,
            RustWallpaperKind kind,
            out string error)
        {
            error = "";
            if (kind == RustWallpaperKind.Scene && TryGetUnsupportedRustSceneReason(item, out string unsupportedReason))
            {
                error = unsupportedReason;
                return false;
            }
            string target = ResolveTargetForRust(item, kind);
            if (string.IsNullOrEmpty(target))
            {
                error = "未找到可加载的壁纸文件或目录。";
                return false;
            }

            // Retire any legacy DeskPilot-managed wallpaper64.exe left over from an older install.
            if (RetireLegacyManagedWeProcesses())
                Thread.Sleep(140);

            string assetsDir = kind == RustWallpaperKind.Scene
                ? NativeWallpaperRustRunner.TryFindWeAssetsDirectory()
                : null;
            string propsPath = null;
            if (!string.IsNullOrEmpty(item.ProjectJsonPath) && File.Exists(item.ProjectJsonPath))
            {
                string cand = WallpaperSettings.Profile(item.ProjectJsonPath);
                if (File.Exists(cand)) propsPath = cand;
            }

            var prefs = ReadRustSceneRuntimePreferences(st);
            bool effMute = _rustSceneMuted
                || prefs.VolumePct <= 0
                || (kind == RustWallpaperKind.Video && !prefs.VideoAudioOutput);

            bool ok = _rustSceneRunner.StartUnified(
                kind,
                target,
                assetsDir,
                propsPath,
                prefs.TargetFps,
                pauseOccluded: prefs.PauseOccluded,
                freeVramOnPause: prefs.FreeVramOnPause,
                mute: effMute,
                volumePct: effMute ? 0 : prefs.VolumePct,
                highPerfGpu: prefs.HighPerfGpu,
                out error,
                lowPriority: prefs.LowPriority,
                highPrecisionTimer: prefs.HighPrecisionTimer,
                renderScalePct: prefs.RenderScalePct,
                bloomEnabled: prefs.BloomEnabled,
                shadowTileDim: prefs.ShadowTileDim,
                reflectionsEnabled: prefs.ReflectionsEnabled,
                ssaoEnabled: prefs.SsaoEnabled,
                glassBackdropQuality: prefs.GlassBackdropQuality);

            if (!ok) return false;

            string activeFile = !string.IsNullOrEmpty(item.ProjectJsonPath) && File.Exists(item.ProjectJsonPath)
                ? item.ProjectJsonPath
                : (!string.IsNullOrEmpty(item.ContentFilePath) ? item.ContentFilePath : target);

            _rustSceneActivePath = activeFile;
            _rustSceneActiveTitle = item.Title ?? Path.GetFileName(target);
            _rustSceneLastItem = item;
            _rustScenePaused = false;
            PersistActiveWallpaperToConfig(st, activeFile);

            // Rust worker handles its own native per-monitor occlusion pause + 2s VRAM unload.
            wasManuallyPaused = false;
            playbackRequested = false;
            pausedByMonitor = false;
            return true;
        }

        /// <summary>
        /// Restarts the currently running pure-Rust wallpaper worker cleanly in the background so updated
        /// global runtime flags (such as `--glass-max-size`) take effect immediately without glitching.
        /// </summary>
        public static Task<bool> ReapplyActiveRustWallpaperAsync()
        {
            return Task.Run(delegate
            {
                lock (commandLock)
                {
                    if (!_rustSceneRunner.IsRunning) return false;
                    var st = DetectStatus(false);
                    var targetItem = ResolveCurrentRustItem(st);
                    if (targetItem == null) return false;
                    var kind = ResolveRustWallpaperKind(targetItem);
                    string applyErr;
                    return ApplyRustWallpaperLocked(st, targetItem, kind, out applyErr);
                }
            });
        }

        private static bool SendLegacyQuitOnly(WeInstallStatus st)
        {
            if (st == null || string.IsNullOrEmpty(st.ExePath)) return false;
            if (st.ExePath.EndsWith("deskpilot-wallpaper.exe", StringComparison.OrdinalIgnoreCase)) return false;
            try
            {
                string procName = Path.GetFileNameWithoutExtension(st.ExePath);
                foreach (var p in System.Diagnostics.Process.GetProcessesByName(procName))
                using (p)
                {
                    try
                    {
                        if (!string.Equals(p.MainModule.FileName, st.ExePath, StringComparison.OrdinalIgnoreCase)) continue;
                        RunWeControlCommand(st, "-control stop");
                        if (p.HasExited) return true;
                        if (p.CloseMainWindow() && p.WaitForExit(1000)) return true;
                        p.Kill();
                        return p.WaitForExit(1500);
                    }
                    catch { return false; }
                }
            }
            catch { return false; }
            return false;
        }

        internal static bool IsRustItemCurrentlyActive(WeWallpaperItem item)
        {
            if (!_rustSceneRunner.IsRunning || item == null) return false;
            var current = ResolveCurrentRustItem(null);
            if (current == null) return false;
            string a = NormalizeWePath(current.FolderPath);
            string b = NormalizeWePath(item.FolderPath);
            if (!string.IsNullOrEmpty(a) && a == b) return true;
            string ca = NormalizeWePath(current.ContentFilePath);
            string cb = NormalizeWePath(item.ContentFilePath);
            return !string.IsNullOrEmpty(ca) && ca == cb;
        }

        /// <summary>
        /// Handles `quit` / `stop` / `pause` / `play` / `launch` / `mute` / `unmute` for the active
        /// pure-Rust wallpaper worker. Caller must hold `commandLock`.
        /// </summary>
        private static bool TryHandleRustSceneControlLocked(string command, out bool handledResult)
        {
            handledResult = false;
            bool running = _rustSceneRunner.IsRunning;
            bool hasLast = _rustSceneLastItem != null;

            bool rustAvailable = NativeWallpaperRustRunner.IsEngineAvailable();

            if (command == "quit" || command == "stop")
            {
                bool retiredLegacy = RetireLegacyManagedWeProcesses();
                if (!running)
                {
                    if (_rustScenePaused && command == "quit") _rustSceneLastItem = null;
                    if (rustAvailable || retiredLegacy || _rustScenePaused)
                    {
                        _rustScenePaused = false;
                        handledResult = true;
                        return true;
                    }
                    return false;
                }
                StopRustSceneRunner(clearLastItem: command == "quit");
                _rustScenePaused = false;
                handledResult = true;
                return true;
            }

            if (command == "pause")
            {
                if (!running) return rustAvailable;
                StopRustSceneRunner(clearLastItem: false);
                _rustScenePaused = true;
                handledResult = true;
                return true;
            }

            if (command == "play" || command == "launch")
            {
                if (running)
                {
                    handledResult = true;
                    return true;
                }
                if (hasLast)
                {
                    var st = DetectStatus(false);
                    var kind = ResolveRustWallpaperKind(_rustSceneLastItem);
                    handledResult = ApplyRustWallpaperLocked(st, _rustSceneLastItem, kind, out _);
                    return true;
                }
                if (rustAvailable)
                {
                    RetireLegacyManagedWeProcesses();
                    var st = DetectStatus(false);
                    var coldItem = TryBuildItemFromActivePath(st.ActiveFileRaw);
                    if (coldItem != null)
                    {
                        var kind = ResolveRustWallpaperKind(coldItem);
                        if (ShouldUseRustWallpaperEngine(st, coldItem, kind))
                        {
                            handledResult = ApplyRustWallpaperLocked(st, coldItem, kind, out _);
                            return true;
                        }
                    }
                    handledResult = false;
                    return true;
                }
                return false;
            }

            if (command == "mute" || command == "unmute")
            {
                if (!running) return rustAvailable;
                var st = DetectStatus(false);
                var current = ResolveCurrentRustItem(st);
                if (current == null) return rustAvailable;
                _rustSceneMuted = command == "mute";
                var kind = ResolveRustWallpaperKind(current);
                handledResult = ApplyRustWallpaperLocked(st, current, kind, out _);
                return true;
            }

            return false;
        }
    }
}
