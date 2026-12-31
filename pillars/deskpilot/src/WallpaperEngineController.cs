using System;
using System.Collections.Concurrent;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;
using System.Threading.Tasks;
using System.Web.Script.Serialization;
using System.Windows.Media.Imaging;
using Microsoft.Win32;

namespace DeskPilot
{
    public class WeWallpaperItem : System.ComponentModel.INotifyPropertyChanged
    {
        public string Id { get; set; }
        public string Title { get; set; }
        public string Type { get; set; }             // "scene" | "video" | "web" | "application" | "other"
        public int EffectCount { get; set; }
        public string FolderPath { get; set; }
        public string ProjectJsonPath { get; set; }
        public string ContentFilePath { get; set; }
        public string PreviewPath { get; set; }
        public bool IsPkg { get; set; }
        public int PkgVersion { get; set; }
        public long SizeBytes { get; set; }
        public DateTime LastModifiedUtc { get; set; }
        public string SourceTag { get; set; }        // "workshop" | "imported" | "builtin" | "local"
        private bool active;
        public event System.ComponentModel.PropertyChangedEventHandler PropertyChanged;
        public bool IsActive
        {
            get { return active; }
            set
            {
                if (active == value) return;
                active = value;
                var handler = PropertyChanged;
                if (handler == null) return;
                handler(this, new System.ComponentModel.PropertyChangedEventArgs("IsActive"));
                handler(this, new System.ComponentModel.PropertyChangedEventArgs("ActionText"));
            }
        }
        public string ActionText { get { return active ? "✓ 再次应用" : "✨ 设为壁纸"; } }
    }

    public class WeInstallStatus
    {
        public bool IsInstalled { get; set; }
        public bool IsRenderer { get; set; }
        public bool IsRustSceneCapable { get; set; }
        public bool IsRunning { get; set; }
        public string InstallDir { get; set; }
        public string ExePath { get; set; }
        public string EngineVersion { get; set; }
        public string ExternalEnginePath { get; set; }
        public string ExternalEngineVersion { get; set; }
        public string ConfigPath { get; set; }
        public List<string> WorkshopDirs { get; set; }
        public string ActiveFileRaw { get; set; }
        public string ActiveTitle { get; set; }
        public bool HasPlaylistRotation { get; set; }

        public WeInstallStatus()
        {
            WorkshopDirs = new List<string>();
        }
    }

    /// <summary>
    /// Ultra-lightweight, 0%-idle-CPU native control center for DeskPilot's self-contained built-in wallpaper renderer:
    /// - Strictly self-contained: uses only DeskPilot's bundled/managed renderer and DeskPilot's own wallpaper/workshop/linked libraries.
    /// - Does NOT probe, attach to, share, or index external Steam Wallpaper Engine installations or Steam libraryfolders.vdf.
    /// - Uses "-control" CLI commands (openWallpaper / pause / play / mute / unmute / stop) against DeskPilot's managed renderer.
    /// </summary>
    public static partial class WallpaperEngineController
    {
        private static readonly BitmapCache _coverCache = ImageResources.Covers;
        private static readonly SemaphoreSlim _coverThrottle = new SemaphoreSlim(4, 4);

        public static string LastApplyError { get; private set; }

        public static string ReadEngineVersion(string installDir)
        {
            if (string.IsNullOrEmpty(installDir)) return "";
            try
            {
                string vp = Path.Combine(installDir, "version.json");
                if (!File.Exists(vp)) return "";
                string raw = File.ReadAllText(vp, Encoding.UTF8);
                var m = Regex.Match(raw, @"""version""\s*:\s*""([^""]+)""", RegexOptions.IgnoreCase);
                return m.Success ? m.Groups[1].Value.Trim() : "";
            }
            catch { return ""; }
        }

        public static int ReadPkgVersion(string pkgPath)
        {
            if (string.IsNullOrEmpty(pkgPath) || !pkgPath.EndsWith(".pkg", StringComparison.OrdinalIgnoreCase) || !File.Exists(pkgPath))
                return 0;
            try
            {
                using (var fs = new FileStream(pkgPath, FileMode.Open, FileAccess.Read, FileShare.ReadWrite))
                {
                    byte[] buf = new byte[20];
                    int n = fs.Read(buf, 0, buf.Length);
                    if (n < 12) return 0;
                    string ascii = Encoding.ASCII.GetString(buf, 0, n);
                    var m = Regex.Match(ascii, @"PKGV(\d{4})");
                    int v;
                    if (m.Success && int.TryParse(m.Groups[1].Value, out v)) return v;
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("WallpaperEngineController.ReadPkgVersion", diagEx); }
            return 0;
        }

        public static bool IsVersionLowerThan(string version, int major, int minor)
        {
            if (string.IsNullOrWhiteSpace(version)) return false;
            var parts = version.Split('.');
            int maj, min = 0;
            if (parts.Length == 0 || !int.TryParse(parts[0], out maj)) return false;
            if (parts.Length > 1) int.TryParse(parts[1], out min);
            return maj < major || (maj == major && min < minor);
        }

        public static int CompareVersionStrings(string a, string b)
        {
            int[] pa = ParseVersionTuple(a);
            int[] pb = ParseVersionTuple(b);
            for (int i = 0; i < 4; i++)
            {
                if (pa[i] != pb[i]) return pa[i].CompareTo(pb[i]);
            }
            return 0;
        }

        private static int[] ParseVersionTuple(string v)
        {
            var nums = new int[4];
            if (string.IsNullOrWhiteSpace(v)) return nums;
            string[] parts = v.Trim().Split('.');
            for (int i = 0; i < parts.Length && i < 4; i++)
            {
                int n;
                if (int.TryParse(parts[i], out n)) nums[i] = n;
            }
            return nums;
        }

        internal static bool IsManagedRendererDir(string dir)
        {
            if (string.IsNullOrWhiteSpace(dir)) return false;
            return File.Exists(Path.Combine(dir, ".deskpilot-renderer"))
                || File.Exists(Path.Combine(dir, ".deskpilot-renderer-2.7.3"));
        }

        internal static bool CanWriteDirectorySafe(string dir)
        {
            try
            {
                Directory.CreateDirectory(dir);
                string probe = Path.Combine(dir, ".dp_probe_" + Guid.NewGuid().ToString("N"));
                File.WriteAllText(probe, "ok");
                File.Delete(probe);
                return true;
            }
            catch { return false; }
        }

        internal static string ResolveManagedRendererDir()
        {
            string appLocal = Path.Combine(AppDomain.CurrentDomain.BaseDirectory, @"DeskPilotRuntime\Renderer");
            if (CanWriteDirectorySafe(appLocal)) return appLocal;
            string appData = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData), @"DeskPilot\Renderer");
            try { Directory.CreateDirectory(appData); } catch (Exception diagEx) { DiagLog.Swallow("WallpaperEngineController.ResolveManagedRendererDir", diagEx); }
            return appData;
        }

        public static bool IsPkgIncompatibleWithEngine(WeInstallStatus st, WeWallpaperItem item)
        {
            if (st == null || item == null || !item.IsPkg || item.PkgVersion <= 0) return false;
            if (st.IsRustSceneCapable) return false;
            // Wallpaper Engine 2.7.x supports up to PKGV0022/23; PKGV0024+ requires WE 2.8+/2.9+.
            return IsVersionLowerThan(st.EngineVersion, 2, 8) && item.PkgVersion >= 24;
        }

        public static Task<Tuple<bool, string>> SwitchToEngineAsync(string targetExePath)
        {
            return Task.Run(delegate
            {
                if (string.IsNullOrEmpty(targetExePath) || !File.Exists(targetExePath))
                    return Tuple.Create(false, "目标引擎程序不存在。");
                lock (commandLock)
                {
                    var current = DetectStatus(false);
                    if (current.IsRunning && !string.Equals(current.ExePath, targetExePath, StringComparison.OrdinalIgnoreCase))
                    {
                        SendCommand("quit");
                        Thread.Sleep(500);
                    }
                    try
                    {
                        string dir = Path.GetDirectoryName(targetExePath);
                        using (var p = Process.Start(new ProcessStartInfo(targetExePath, "-silent")
                        {
                            WorkingDirectory = dir,
                            UseShellExecute = true
                        }))
                        {
                            Thread.Sleep(1200);
                        }
                        var after = DetectStatus(false);
                        if (after.IsRunning)
                            return Tuple.Create(true, "已切换至引擎 v" + (string.IsNullOrEmpty(after.EngineVersion) ? "未知" : after.EngineVersion));
                        return Tuple.Create(false, "已尝试启动新版引擎，请稍候片刻后点击刷新壁纸库。");
                    }
                    catch (Exception ex)
                    {
                        return Tuple.Create(false, "启动目标引擎失败：" + ex.Message);
                    }
                }
            });
        }

        public static string FindLocalEngine(string root, bool includeAppData = true)
        {
            var dirs = new List<string>();
            if (includeAppData)
            {
                try
                {
                    string appDataRenderer = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData), @"DeskPilot\Renderer");
                    if (Directory.Exists(appDataRenderer)) dirs.Add(appDataRenderer);
                }
                catch (Exception diagEx) { DiagLog.Swallow("WallpaperEngineController.FindLocalEngine", diagEx); }
            }
            dirs.Add(Path.Combine(root, @"DeskPilotRuntime\Renderer"));
            dirs.Add(Path.Combine(root, @"DeskPilotRuntime\wp"));
            dirs.Add(Path.Combine(root, "wp"));
            string packages = Path.Combine(root, "Wallpaper");
            if (Directory.Exists(packages))
            {
                try
                {
                    dirs.Add(Path.Combine(packages, "wp"));
                    dirs.AddRange(Directory.GetDirectories(packages, "Wallpaper_Engine_v*")
                        .OrderByDescending(x => x, StringComparer.OrdinalIgnoreCase).Select(x => Path.Combine(x, "wp")));
                }
                catch (IOException diagEx) { DiagLog.Swallow("WallpaperEngineController.FindLocalEngine.Packages", diagEx); }
                catch (UnauthorizedAccessException diagEx) { DiagLog.Swallow("WallpaperEngineController.FindLocalEngine.Packages", diagEx); }
            }

            string bestExe = null;
            string bestVer = "";
            foreach (string dir in dirs)
            {
                if (!Directory.Exists(Path.Combine(dir, "bin"))) continue;
                string found = null;
                foreach (string name in new[] { "wallpaper64.exe", "wallpaper32.exe" })
                {
                    if (File.Exists(Path.Combine(dir, name))) { found = Path.Combine(dir, name); break; }
                }
                if (found == null) continue;
                string ver = ReadEngineVersion(dir);
                if (bestExe == null || CompareVersionStrings(ver, bestVer) > 0)
                {
                    bestExe = found;
                    bestVer = ver;
                }
            }
            return bestExe;
        }

        public static WeInstallStatus DetectStatus(bool includeLibrary = true)
        {
            return DetectStatusCore(includeLibrary, AppDomain.CurrentDomain.BaseDirectory, false);
        }

        internal static WeInstallStatus DetectStatusCore(bool includeLibrary, string localRootDir, bool skipRunningProbe)
        {
            var st = new WeInstallStatus();
            string rustExe = NativeWallpaperRustRunner.TryFindExecutablePath(localRootDir);
            bool hasRustEngine = !string.IsNullOrEmpty(rustExe);
            string local = hasRustEngine ? null : FindLocalEngine(localRootDir, !skipRunningProbe);

            if (hasRustEngine)
            {
                st.IsInstalled = true;
                st.IsRenderer = true;
                st.ExePath = rustExe;
                st.InstallDir = ResolvePreferredInstallDir(localRootDir, rustExe, skipRunningProbe);
                st.EngineVersion = "2.9.99-rust";
                PopulateConfigState(st);
                if (!includeLibrary)
                {
                    PopulateRustSceneStatus(st, localRootDir, skipRunningProbe);
                    return st;
                }
            }

            // Legacy probe fallback ONLY when deskpilot-wallpaper.exe is absent (e.g. isolated unit-test sandboxes)
            if (!hasRustEngine && !skipRunningProbe)
            try
            {
                foreach (string pname in new[] { "wallpaper64", "wallpaper32" })
                {
                    var procs = Process.GetProcessesByName(pname);
                    try
                    {
                        foreach (var proc in procs)
                        {
                            string exe = null;
                            try { exe = proc.MainModule.FileName; } catch (Exception diagEx) { DiagLog.Swallow("WallpaperEngineController.DetectStatusCore", diagEx); }
                            if (string.IsNullOrEmpty(exe) || !File.Exists(exe)) continue;
                            string exeDir = Path.GetDirectoryName(exe);
                            if (!IsManagedRendererDir(exeDir)) continue;
                            st.IsRunning = true;
                            st.ExePath = exe;
                            st.InstallDir = exeDir;
                            st.IsInstalled = true;
                            break;
                        }
                    }
                    finally { foreach (var proc in procs) proc.Dispose(); }
                    if (st.IsRunning) break;
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("WallpaperEngineController.DetectStatusCore", diagEx); }

            if (!hasRustEngine && !includeLibrary && st.IsInstalled)
            {
                st.IsRenderer = true;
                st.EngineVersion = ReadEngineVersion(st.InstallDir);
                PopulateConfigState(st);
                PopulateRustSceneStatus(st, localRootDir, skipRunningProbe);
                return st;
            }

            if (!hasRustEngine && !st.IsInstalled && local != null)
            {
                st.ExePath = local;
                st.InstallDir = Path.GetDirectoryName(local);
                st.IsInstalled = true;
            }

            // 2. Index ONLY DeskPilot's own managed wallpaper dirs, independent Workshop download dir, and explicitly linked user folders
            var workshopSet = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            Action<string> addWorkshopDir = delegate(string dirPath)
            {
                if (string.IsNullOrWhiteSpace(dirPath)) return;
                try
                {
                    if (!Directory.Exists(dirPath)) return;
                    string norm = Path.GetFullPath(dirPath).TrimEnd('\\');
                    if (workshopSet.Add(norm)) st.WorkshopDirs.Add(norm);
                }
                catch (Exception diagEx) { DiagLog.Swallow("WallpaperEngineController.DetectStatusCore", diagEx); }
            };

            if (local != null)
            {
                string localDir = Path.GetDirectoryName(local);
                addWorkshopDir(Path.Combine(localDir, @"projects\myprojects"));
                addWorkshopDir(Path.Combine(localDir, @"projects\defaultprojects"));
            }

            addWorkshopDir(Path.Combine(localRootDir, @"DeskPilotRuntime\Renderer\projects\myprojects"));
            addWorkshopDir(Path.Combine(localRootDir, @"DeskPilotRuntime\Renderer\projects\defaultprojects"));
            addWorkshopDir(Path.Combine(localRootDir, "wallpapers"));
            try
            {
                string appDataWp = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData), @"DeskPilot\wallpapers");
                addWorkshopDir(appDataWp);
                addWorkshopDir(WorkshopService.GetDownloadRootDir());
            }
            catch (Exception diagEx) { DiagLog.Swallow("WallpaperEngineController.DetectStatusCore", diagEx); }

            if (!string.IsNullOrEmpty(st.InstallDir))
            {
                if (!hasRustEngine)
                {
                    st.IsRenderer = IsManagedRendererDir(st.InstallDir);
                    st.EngineVersion = ReadEngineVersion(st.InstallDir);
                }
                try
                {
                    addWorkshopDir(Path.Combine(st.InstallDir, @"projects\myprojects"));
                    addWorkshopDir(Path.Combine(st.InstallDir, @"projects\defaultprojects"));
                }
                catch (Exception diagEx) { DiagLog.Swallow("WallpaperEngineController.DetectStatusCore", diagEx); }

                if (string.IsNullOrEmpty(st.ConfigPath))
                    PopulateConfigState(st);
            }

            if (includeLibrary)
            {
                foreach (string userLib in WallpaperImports.ReadLibraries())
                    addWorkshopDir(userLib);
            }

            PopulateRustSceneStatus(st, localRootDir, skipRunningProbe);
            return st;
        }

        private static void PopulateConfigState(WeInstallStatus st)
        {
            if (st == null || string.IsNullOrEmpty(st.InstallDir)) return;
            string cfg = Path.Combine(st.InstallDir, "config.json");
            if (!File.Exists(cfg)) return;
            st.ConfigPath = cfg;
            ReadActiveStateFromConfig(cfg, st);
            if (!string.IsNullOrEmpty(st.ActiveFileRaw) && !Path.IsPathRooted(st.ActiveFileRaw))
                st.ActiveFileRaw = Path.Combine(st.InstallDir, st.ActiveFileRaw);
        }

        private static void ReadActiveStateFromConfig(string cfgPath, WeInstallStatus st)
        {
            try
            {
                string raw = File.ReadAllText(cfgPath, Encoding.UTF8);
                var ser = new JavaScriptSerializer { MaxJsonLength = 32 * 1024 * 1024 };
                var root = ser.DeserializeObject(raw) as IDictionary<string, object>;
                if (root == null) return;

                foreach (var kv in root.OrderByDescending(x => x.Key == Environment.UserName))
                {
                    if (kv.Key == "?installdirectory") continue;
                    var uObj = kv.Value as IDictionary<string, object>;
                    if (uObj == null || !uObj.ContainsKey("general")) continue;
                    var gen = uObj["general"] as IDictionary<string, object>;
                    if (gen == null || !gen.ContainsKey("wallpaperconfig")) continue;
                    var wc = gen["wallpaperconfig"] as IDictionary<string, object>;
                    if (wc == null || !wc.ContainsKey("selectedwallpapers")) continue;
                    var sw = wc["selectedwallpapers"] as IDictionary<string, object>;
                    if (sw == null) continue;

                    foreach (var mk in sw.OrderByDescending(x => x.Key == "Monitor0"))
                    {
                        var mon = mk.Value as IDictionary<string, object>;
                        if (mon == null) continue;
                        if (mon.ContainsKey("playlist") && mon["playlist"] != null)
                            st.HasPlaylistRotation = true;
                        if (string.IsNullOrEmpty(st.ActiveFileRaw) && mon.ContainsKey("file"))
                            st.ActiveFileRaw = Convert.ToString(mon["file"] ?? "").Trim();
                    }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("WallpaperEngineController.ReadActiveStateFromConfig", diagEx); }
        }

        private static readonly HashSet<string> _ignoredAssetDirs = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            "shaders", "materials", "models", "particles", "scripts", "fonts", "effects",
            "presets", "locale", "locales", "bin", "ui", "plugins", "assets", "node_modules",
            ".git", "cache", "uicache", "blobssm40", "__macosx"
        };

        private static readonly string[] _videoExts = new[] { ".mp4", ".webm", ".mkv", ".mov", ".avi", ".wmv", ".m4v" };

        public static Task<Tuple<WeInstallStatus, List<WeWallpaperItem>>> ScanLibraryAsync()
        {
            return Task.Run(delegate
            {
                var status = DetectStatus(true);
                var importedFolders = WallpaperImports.ReadFolders();
                if (!status.IsInstalled && status.WorkshopDirs.Count == 0 && importedFolders.Length == 0)
                    return Tuple.Create(status, new List<WeWallpaperItem>());

                var items = ScanDirectories(status.WorkshopDirs, importedFolders, status);
                return Tuple.Create(status, items);
            });
        }

        internal static List<WeWallpaperItem> ScanDirectories(IEnumerable<string> rootDirs, IEnumerable<string> importedFolders, WeInstallStatus status)
        {
            var items = new List<WeWallpaperItem>();
            string activeNorm = status != null ? NormalizeWePath(status.ActiveFileRaw) : "";
            string activeDirNorm = !string.IsNullOrEmpty(activeNorm) ? NormalizeWePath(Path.GetDirectoryName(activeNorm)) : "";
            var ser = new JavaScriptSerializer { MaxJsonLength = 8 * 1024 * 1024 };
            var seenDirs = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            var importedSet = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            if (importedFolders != null)
            {
                foreach (string imp in importedFolders)
                {
                    string impNorm = NormalizeWePath(imp);
                    if (!string.IsNullOrEmpty(impNorm)) importedSet.Add(impNorm);
                }
            }
            string workshopDownloadRoot = "";
            try { workshopDownloadRoot = NormalizeWePath(WorkshopService.GetDownloadRootDir()); }
            catch (Exception diagEx) { DiagLog.Swallow("WallpaperEngineController.ScanDirectories", diagEx); }
            string installDirNorm = status != null ? NormalizeWePath(status.InstallDir) : "";

            Action<string, bool> tryAddDir = delegate(string dir, bool allowStandaloneMedia)
            {
                string norm = NormalizeWePath(dir);
                if (string.IsNullOrEmpty(norm) || !seenDirs.Add(norm)) return;
                var item = TryLoadWallpaperItem(dir, activeNorm, activeDirNorm, status, ser, allowStandaloneMedia);
                if (item != null)
                {
                    item.SourceTag = WallpaperLibraryManager.ClassifySource(norm, installDirNorm, workshopDownloadRoot, importedSet);
                    DateTime modifiedUtc;
                    item.SizeBytes = WallpaperLibraryManager.MeasureDirectoryStats(dir, out modifiedUtc);
                    item.LastModifiedUtc = modifiedUtc;
                    items.Add(item);
                }
            };

            if (rootDirs != null)
            {
                foreach (string root in rootDirs)
                {
                    if (string.IsNullOrWhiteSpace(root) || !Directory.Exists(root)) continue;
                    foreach (string dir in EnumerateWallpaperDirs(root, 0, 3))
                        tryAddDir(dir, false);
                }
            }

            if (importedFolders != null)
            {
                foreach (string imported in importedFolders)
                {
                    if (string.IsNullOrWhiteSpace(imported) || !Directory.Exists(imported)) continue;
                    if (File.Exists(Path.Combine(imported, "project.json")) || HasDirectPkgOrMedia(imported))
                    {
                        tryAddDir(imported, true);
                    }
                    else
                    {
                        foreach (string dir in EnumerateWallpaperDirs(imported, 0, 3))
                            tryAddDir(dir, true);
                    }
                }
            }

            // Active item first, then sorted alphabetically
            items.Sort(delegate(WeWallpaperItem a, WeWallpaperItem b)
            {
                if (a.IsActive != b.IsActive) return a.IsActive ? -1 : 1;
                return string.Compare(a.Title, b.Title, StringComparison.CurrentCultureIgnoreCase);
            });
            return items;
        }

        private static IEnumerable<string> EnumerateWallpaperDirs(string current, int depth, int maxDepth)
        {
            if (depth > 0)
            {
                bool hasProject = false;
                bool hasPkg = false;
                try
                {
                    hasProject = File.Exists(Path.Combine(current, "project.json"));
                    if (!hasProject) hasPkg = Directory.EnumerateFiles(current, "*.pkg").Any();
                }
                catch { yield break; }

                if (hasProject || hasPkg)
                {
                    yield return current;
                    yield break;
                }
            }

            if (depth >= maxDepth) yield break;

            string[] subDirs;
            try { subDirs = Directory.GetDirectories(current); }
            catch { yield break; }

            foreach (string sub in subDirs)
            {
                string name = Path.GetFileName(sub.TrimEnd('\\'));
                if (string.IsNullOrEmpty(name) || _ignoredAssetDirs.Contains(name)) continue;
                foreach (string found in EnumerateWallpaperDirs(sub, depth + 1, maxDepth))
                    yield return found;
            }
        }

        internal static bool HasDirectPkgOrMedia(string dir)
        {
            try
            {
                if (Directory.EnumerateFiles(dir, "*.pkg").Any()) return true;
                foreach (string f in Directory.EnumerateFiles(dir))
                {
                    string ext = Path.GetExtension(f);
                    if (_videoExts.Any(v => v.Equals(ext, StringComparison.OrdinalIgnoreCase))) return true;
                    if (ext.Equals(".html", StringComparison.OrdinalIgnoreCase) || ext.Equals(".htm", StringComparison.OrdinalIgnoreCase)) return true;
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("WallpaperEngineController.HasDirectPkgOrMedia", diagEx); }
            return false;
        }

        private static Dictionary<string, object> ReadProjectJson(string projPath, JavaScriptSerializer ser)
        {
            string raw = File.ReadAllText(projPath, Encoding.UTF8);
            if (!string.IsNullOrEmpty(raw) && raw[0] == '\uFEFF') raw = raw.Substring(1);
            try { return ser.DeserializeObject(raw) as Dictionary<string, object>; }
            catch
            {
                string cleaned = Regex.Replace(raw, @",\s*([}\]])", "$1");
                return ser.DeserializeObject(cleaned) as Dictionary<string, object>;
            }
        }

        internal static string ResolveWallpaperContent(string dir, string type, string fileRel, out bool isPkg)
        {
            isPkg = false;
            string cleanRel = (fileRel ?? "").Trim().Replace("/", "\\");
            while (cleanRel.StartsWith(".\\")) cleanRel = cleanRel.Substring(2);
            cleanRel = cleanRel.TrimStart('\\');

            string candidate = !string.IsNullOrEmpty(cleanRel) ? Path.Combine(dir, cleanRel) : "";
            if (!string.IsNullOrEmpty(candidate) && File.Exists(candidate))
            {
                isPkg = candidate.EndsWith(".pkg", StringComparison.OrdinalIgnoreCase);
                if (type == "scene" && !isPkg && File.Exists(Path.Combine(dir, "scene.pkg")))
                    isPkg = true;
                return candidate;
            }

            if (type == "scene" || type == "pkg" || string.IsNullOrEmpty(type))
            {
                string scenePkg = Path.Combine(dir, "scene.pkg");
                if (File.Exists(scenePkg)) { isPkg = true; return scenePkg; }
                if (!string.IsNullOrEmpty(cleanRel))
                {
                    string namedPkg = Path.Combine(dir, Path.GetFileNameWithoutExtension(cleanRel) + ".pkg");
                    if (File.Exists(namedPkg)) { isPkg = true; return namedPkg; }
                }
                try
                {
                    string anyPkg = Directory.EnumerateFiles(dir, "*.pkg").FirstOrDefault();
                    if (!string.IsNullOrEmpty(anyPkg)) { isPkg = true; return anyPkg; }
                }
                catch (Exception diagEx) { DiagLog.Swallow("WallpaperEngineController.ResolveWallpaperContent", diagEx); }
                string sceneJson = Path.Combine(dir, "scene.json");
                if (File.Exists(sceneJson)) return sceneJson;
            }

            if (type == "web")
            {
                if (cleanRel.StartsWith("http:", StringComparison.OrdinalIgnoreCase) || cleanRel.StartsWith("https:", StringComparison.OrdinalIgnoreCase))
                    return fileRel.Trim();
                foreach (string htmlName in new[] { "index.html", "index.htm" })
                {
                    string p = Path.Combine(dir, htmlName);
                    if (File.Exists(p)) return p;
                }
                try
                {
                    string anyHtml = Directory.EnumerateFiles(dir, "*.html").FirstOrDefault()
                        ?? Directory.EnumerateFiles(dir, "*.htm").FirstOrDefault();
                    if (!string.IsNullOrEmpty(anyHtml)) return anyHtml;
                }
                catch (Exception diagEx) { DiagLog.Swallow("WallpaperEngineController.ResolveWallpaperContent", diagEx); }
                return "";
            }

            if (type == "video")
            {
                try
                {
                    string anyVideo = Directory.EnumerateFiles(dir).FirstOrDefault(f =>
                        _videoExts.Any(v => v.Equals(Path.GetExtension(f), StringComparison.OrdinalIgnoreCase)));
                    if (!string.IsNullOrEmpty(anyVideo)) return anyVideo;
                }
                catch (Exception diagEx) { DiagLog.Swallow("WallpaperEngineController.ResolveWallpaperContent", diagEx); }
            }

            return !string.IsNullOrEmpty(candidate) ? candidate : "";
        }

        private static string FindPreviewImage(string dir, string previewRel)
        {
            if (!string.IsNullOrEmpty(previewRel))
            {
                string rel = previewRel.Trim().Replace("/", "\\");
                while (rel.StartsWith(".\\")) rel = rel.Substring(2);
                rel = rel.TrimStart('\\');
                string p = Path.Combine(dir, rel);
                if (File.Exists(p)) return p;
            }
            foreach (string cand in new[] { "preview.jpg", "preview.png", "preview.jpeg", "preview.gif", "preview.bmp", "thumb.jpg", "thumb.png" })
            {
                string p = Path.Combine(dir, cand);
                if (File.Exists(p)) return p;
            }
            return "";
        }

        private static string InferWallpaperType(string rawType, string fileRel, string dir)
        {
            string type = (rawType ?? "").Trim().ToLowerInvariant();
            if (type == "pkg") return "scene";
            if (!string.IsNullOrEmpty(type)) return type;
            string ext = Path.GetExtension((fileRel ?? "").Trim()).ToLowerInvariant();
            if (_videoExts.Contains(ext)) return "video";
            if (ext == ".html" || ext == ".htm") return "web";
            if (ext == ".exe") return "application";
            if (ext == ".pkg" || ext == ".json") return "scene";
            try
            {
                if (Directory.EnumerateFiles(dir, "*.pkg").Any()) return "scene";
                if (Directory.EnumerateFiles(dir).Any(f => _videoExts.Any(v => v.Equals(Path.GetExtension(f), StringComparison.OrdinalIgnoreCase)))) return "video";
                if (File.Exists(Path.Combine(dir, "index.html"))) return "web";
            }
            catch (Exception diagEx) { DiagLog.Swallow("WallpaperEngineController.InferWallpaperType", diagEx); }
            return "scene";
        }

        private static WeWallpaperItem TryLoadWallpaperItem(string dir, string activeNorm, string activeDirNorm, WeInstallStatus status, JavaScriptSerializer ser, bool allowStandaloneMedia)
        {
            string id = Path.GetFileName(dir.TrimEnd('\\'));
            string projPath = Path.Combine(dir, "project.json");
            if (File.Exists(projPath))
            {
                try
                {
                    var pj = ReadProjectJson(projPath, ser);
                    if (pj == null) return null;

                    string title = pj.ContainsKey("title") ? Convert.ToString(pj["title"] ?? "").Trim() : id;
                    if (string.IsNullOrEmpty(title)) title = id;
                    string fileRel = pj.ContainsKey("file") ? Convert.ToString(pj["file"] ?? "").Trim() : "";
                    string type = InferWallpaperType(pj.ContainsKey("type") ? Convert.ToString(pj["type"] ?? "") : "", fileRel, dir);

                    bool isPkg;
                    string contentFull = ResolveWallpaperContent(dir, type, fileRel, out isPkg);
                    if (type == "web" && string.IsNullOrEmpty(contentFull)) return null;
                    if (string.IsNullOrEmpty(contentFull)) contentFull = projPath;

                    string previewRel = pj.ContainsKey("preview") ? Convert.ToString(pj["preview"] ?? "").Trim() : "";
                    string previewFull = FindPreviewImage(dir, previewRel);

                    string dirNorm = NormalizeWePath(dir);
                    bool isActive = (!string.IsNullOrEmpty(activeDirNorm) && dirNorm.Equals(activeDirNorm, StringComparison.OrdinalIgnoreCase))
                        || (!string.IsNullOrEmpty(activeNorm) && (activeNorm.Equals(NormalizeWePath(contentFull), StringComparison.OrdinalIgnoreCase)
                            || activeNorm.Equals(NormalizeWePath(projPath), StringComparison.OrdinalIgnoreCase)));
                    if (isActive && status != null && string.IsNullOrEmpty(status.ActiveTitle))
                        status.ActiveTitle = title;

                    return new WeWallpaperItem
                    {
                        Id = id,
                        Title = title,
                        Type = type,
                        IsPkg = isPkg,
                        PkgVersion = isPkg ? ReadPkgVersion(contentFull) : 0,
                        FolderPath = dir,
                        ProjectJsonPath = projPath,
                        EffectCount = WallpaperSettings.Parse(pj).Values.Count,
                        ContentFilePath = contentFull,
                        PreviewPath = previewFull,
                        IsActive = isActive
                    };
                }
                catch { return null; }
            }

            // Fallback: standalone .pkg (or explicitly imported video/web) without project.json
            try
            {
                string pkg = File.Exists(Path.Combine(dir, "scene.pkg"))
                    ? Path.Combine(dir, "scene.pkg")
                    : Directory.EnumerateFiles(dir, "*.pkg").FirstOrDefault();
                string contentFull = pkg;
                string type = "scene";
                bool isPkg = !string.IsNullOrEmpty(pkg);

                if (string.IsNullOrEmpty(contentFull) && allowStandaloneMedia)
                {
                    string video = Directory.EnumerateFiles(dir).FirstOrDefault(f =>
                        _videoExts.Any(v => v.Equals(Path.GetExtension(f), StringComparison.OrdinalIgnoreCase)));
                    if (!string.IsNullOrEmpty(video)) { contentFull = video; type = "video"; }
                    else
                    {
                        string html = File.Exists(Path.Combine(dir, "index.html"))
                            ? Path.Combine(dir, "index.html")
                            : Directory.EnumerateFiles(dir, "*.html").FirstOrDefault();
                        if (!string.IsNullOrEmpty(html)) { contentFull = html; type = "web"; }
                    }
                }

                if (string.IsNullOrEmpty(contentFull)) return null;

                string title = !string.IsNullOrEmpty(id) ? id : Path.GetFileNameWithoutExtension(contentFull);
                string dirNorm = NormalizeWePath(dir);
                bool isActive = (!string.IsNullOrEmpty(activeDirNorm) && dirNorm.Equals(activeDirNorm, StringComparison.OrdinalIgnoreCase))
                    || (!string.IsNullOrEmpty(activeNorm) && activeNorm.Equals(NormalizeWePath(contentFull), StringComparison.OrdinalIgnoreCase));
                if (isActive && status != null && string.IsNullOrEmpty(status.ActiveTitle))
                    status.ActiveTitle = title;

                return new WeWallpaperItem
                {
                    Id = id,
                    Title = title,
                    Type = type,
                    IsPkg = isPkg,
                    PkgVersion = isPkg ? ReadPkgVersion(contentFull) : 0,
                    FolderPath = dir,
                    ProjectJsonPath = "",
                    EffectCount = 0,
                    ContentFilePath = contentFull,
                    PreviewPath = FindPreviewImage(dir, ""),
                    IsActive = isActive
                };
            }
            catch { return null; }
        }

        private static string NormalizeWePath(string p)
        {
            if (string.IsNullOrWhiteSpace(p)) return "";
            try { return Path.GetFullPath(p.Replace("/", "\\")).TrimEnd('\\').ToLowerInvariant(); }
            catch { return p.Replace("/", "\\").Trim().TrimEnd('\\').ToLowerInvariant(); }
        }

        public static Task<bool> ApplyWallpaperAsync(WeWallpaperItem item)
        {
            return Task.Run(delegate
            {
                Interlocked.Increment(ref applyInFlight);
                try
                {
                    LastApplyError = "";
                    if (item == null) return false;
                    bool hasProject = !string.IsNullOrEmpty(item.ProjectJsonPath) && File.Exists(item.ProjectJsonPath);
                    bool hasContent = !string.IsNullOrEmpty(item.ContentFilePath) && File.Exists(item.ContentFilePath);
                    if (!hasProject && !hasContent) { LastApplyError = "壁纸文件不存在或未完整下载。"; return false; }
                    string targetFile = hasProject ? item.ProjectJsonPath : item.ContentFilePath;

                    lock (commandLock)
                    {
                        var st = DetectStatus(false);

                        // Always route all wallpaper types (Scene / Video / Web / App) to DeskPilot's
                        // self-developed pure-Rust `deskpilot-wallpaper.exe` engine (zero wallpaper64.exe / CEF).
                        var rustKind = ResolveRustWallpaperKind(item);
                        if (ShouldUseRustWallpaperEngine(st, item, rustKind))
                        {
                            string rustErr;
                            if (ApplyRustWallpaperLocked(st, item, rustKind, out rustErr))
                                return true;

                            LastApplyError = string.IsNullOrEmpty(rustErr)
                                ? "自研纯 Rust 壁纸引擎加载该壁纸失败。"
                                : rustErr;
                            return false;
                        }

                        if (NativeWallpaperRustRunner.IsEngineAvailable())
                        {
                            LastApplyError = rustKind == RustWallpaperKind.Scene
                                ? "未检测到自研 Scene 素材库（assets/shaders 与 assets/materials），请确认素材库完整。"
                                : "自研纯 Rust 壁纸引擎不可用。";
                            return false;
                        }

                        if (!st.IsInstalled || string.IsNullOrEmpty(st.ExePath))
                        {
                            LastApplyError = "未检测到可用的壁纸渲染引擎。";
                            return false;
                        }
                        if (IsPkgIncompatibleWithEngine(st, item))
                        {
                            LastApplyError = string.Format("该壁纸为新版 PKGV{0:0000} 格式，当前内置引擎 (v{1}) 暂不支持；请点击顶部「⬆ 在线升级内置引擎」直接更新到应用目录（视频/网页壁纸不受影响）。",
                                item.PkgVersion, st.EngineVersion);
                            return false;
                        }

                        int maxAttempts = st.IsRenderer ? 2 : 1;
                        for (int attempt = 0; attempt < maxAttempts; attempt++)
                        {
                            if (attempt > 0)
                            {
                                // Self-heal: previous renderer was hung/detached on WorkerW -> clean restart once!
                                ForceKillManagedRendererProcesses(st);
                                Thread.Sleep(220);
                                st = DetectStatus(false);
                                if (!st.IsInstalled || string.IsNullOrEmpty(st.ExePath))
                                {
                                    LastApplyError = "未检测到可用的壁纸渲染引擎。";
                                    return false;
                                }
                            }

                            string logPath = Path.Combine(st.InstallDir, "log.txt");
                            long logBefore = 0;
                            try { if (File.Exists(logPath)) logBefore = new FileInfo(logPath).Length; } catch (Exception diagEx) { DiagLog.Swallow("WallpaperEngineController.ApplyWallpaperAsync", diagEx); }

                            string file = RendererPath(st, targetFile);
                            if (st.IsRenderer && st.IsRunning && NeedsCefCommandLinePatch(st))
                            {
                                if (!SendCommand("quit")) ForceKillManagedRendererProcesses(st);
                                st.IsRunning = false;
                                Thread.Sleep(180);
                            }
                            bool cold = !st.IsRunning;
                            if (!EnsureRunning(st, RendererPath(st, hasContent ? item.ContentFilePath : targetFile)))
                            {
                                LastApplyError = "壁纸渲染器未能成功启动。";
                                continue;
                            }
                            if (cold) Thread.Sleep(240);

                            bool cmdOk = RunWeControlCommand(st, "-control openWallpaper -file \"" + file + "\"");
                            if (!cmdOk)
                            {
                                LastApplyError = "发送切换指令失败，正在尝试自动重启渲染器…";
                                continue;
                            }
                            if (!st.IsRenderer) { if (hasProject) RestoreProfile(st, item.ProjectJsonPath); return true; }

                            // Often already committed by the time the command returns.
                            var clock = Stopwatch.StartNew();
                            int delay = 25;
                            bool confirmed = false;
                            do
                            {
                                if (IsSelected(st, item))
                                {
                                    Thread.Sleep(220);
                                    string logErr = CheckRendererLogForError(logPath, logBefore, st.EngineVersion);
                                    if (!string.IsNullOrEmpty(logErr))
                                    {
                                        LastApplyError = logErr;
                                        return false;
                                    }
                                    if (hasProject)
                                    {
                                        RestoreProfile(st, item.ProjectJsonPath);
                                        if (string.Equals(item.Type, "web", StringComparison.OrdinalIgnoreCase))
                                            ScheduleDelayedWebProfileRestore(st.InstallDir, item.ProjectJsonPath, item.FolderPath);
                                    }
                                    if (wasManuallyPaused || pausedByMonitor)
                                    {
                                        RunWeControlCommand(st, "-control play");
                                    }
                                    wasManuallyPaused = false;
                                    playbackRequested = true;
                                    pausedByMonitor = false;
                                    confirmed = true;
                                    break;
                                }
                                if (cold && clock.ElapsedMilliseconds > 700)
                                {
                                    cold = false;
                                    if (!RunWeControlCommand(st, string.Format("-control openWallpaper -file \"{0}\"", file)))
                                        break;
                                }
                                Thread.Sleep(delay);
                                delay = Math.Min(180, delay * 2);
                            } while (clock.ElapsedMilliseconds < 3000);

                            if (confirmed) return true;
                            LastApplyError = "切换壁纸超时，渲染器未确认加载。";
                        }

                        if (string.IsNullOrEmpty(LastApplyError))
                            LastApplyError = "切换壁纸失败，请点击「刷新壁纸库」后重试。";
                        return false;
                    }
                }
                finally
                {
                    Interlocked.Decrement(ref applyInFlight);
                }
            });
        }

        private static string CheckRendererLogForError(string logPath, long offset, string engineVersion)
        {
            try
            {
                if (!File.Exists(logPath)) return "";
                using (var fs = new FileStream(logPath, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete))
                {
                    if (fs.Length <= offset) return "";
                    fs.Seek(offset, SeekOrigin.Begin);
                    int len = (int)Math.Min(16384, fs.Length - offset);
                    byte[] buf = new byte[len];
                    int r = fs.Read(buf, 0, len);
                    string added = Encoding.UTF8.GetString(buf, 0, r);
                    var m = Regex.Match(added, @"version\s+(\d+)\s+not\s+supported", RegexOptions.IgnoreCase);
                    if (m.Success)
                    {
                        return string.Format("该壁纸打包版本 (PKGV{0}) 超出当前引擎 (v{1}) 支持范围，请切换至新版引擎渲染。",
                            m.Groups[1].Value.PadLeft(4, '0'), string.IsNullOrEmpty(engineVersion) ? "2.7.3" : engineVersion);
                    }
                    if (added.IndexOf("Failed parsing scene.json", StringComparison.OrdinalIgnoreCase) >= 0)
                        return "场景文件解析失败（可能不兼容当前引擎版本或文件损坏）。";
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("WallpaperEngineController.CheckRendererLogForError", diagEx); }
            return "";
        }

        private static bool IsSelected(WeInstallStatus st, WeWallpaperItem item)
        {
            var current = new WeInstallStatus();
            ReadActiveStateFromConfig(Path.Combine(st.InstallDir, "config.json"), current);
            if (string.IsNullOrEmpty(current.ActiveFileRaw)) return false;
            string path = NormalizeWePath(Path.Combine(st.InstallDir, current.ActiveFileRaw));
            if (path == NormalizeWePath(item.ContentFilePath)) return true;
            if (!string.IsNullOrEmpty(item.ProjectJsonPath) && path == NormalizeWePath(item.ProjectJsonPath)) return true;
            string activeDir = NormalizeWePath(Path.GetDirectoryName(path));
            return !string.IsNullOrEmpty(activeDir) && activeDir == NormalizeWePath(item.FolderPath);
        }

        private static string RendererPath(WeInstallStatus st, string file)
        {
            if (!st.IsRenderer || String.IsNullOrEmpty(file)) return file;
            Uri root = new Uri(st.InstallDir.TrimEnd('\\') + "\\");
            Uri target = new Uri(file);
            if (Path.GetPathRoot(st.InstallDir) != Path.GetPathRoot(file)) return file;
            return Uri.UnescapeDataString(root.MakeRelativeUri(target).ToString());
        }

        // Only manage playback for the bundled renderer selected by this session.
        private static volatile bool playbackRequested;
        private static volatile bool pausedByMonitor;
        private static volatile bool desiredCovered;
        private static volatile bool monitorBusy;
        private static long lastSetCoveredFailTicks;
        private static int applyInFlight;
        private static readonly object commandLock = new object();
        internal static bool NeedsVisibilityCheck { get { return playbackRequested; } }
        internal static Func<WeInstallStatus, string, bool> ControlCommandRunnerOverride = null;

        internal static void AttachRunningRendererForPauseControl()
        {
            var st = DetectStatus(false);
            if (st != null && st.IsRenderer && st.IsRunning && !wasManuallyPaused)
            {
                if (NeedsCefCommandLinePatch(st))
                {
                    lock (commandLock)
                    {
                        var fresh = DetectStatus(false);
                        if (fresh != null && fresh.IsRenderer && fresh.IsRunning && NeedsCefCommandLinePatch(fresh))
                        {
                            if (!SendCommand("quit")) ForceKillManagedRendererProcesses(fresh);
                            fresh.IsRunning = false;
                            Thread.Sleep(180);
                            if (EnsureRunning(fresh))
                            {
                                Thread.Sleep(240);
                                RestoreLastProfile(fresh);
                            }
                        }
                    }
                }
                playbackRequested = true;
                pausedByMonitor = false;
                Interlocked.Exchange(ref lastSetCoveredFailTicks, 0);
            }
        }

        internal static void ResetPauseControlForTest(bool active)
        {
            playbackRequested = active;
            pausedByMonitor = false;
            desiredCovered = false;
            monitorBusy = false;
            wasManuallyPaused = false;
            Interlocked.Exchange(ref lastSetCoveredFailTicks, 0);
        }

        internal static bool IsPausedByMonitorForTest { get { return pausedByMonitor; } }

        internal static void SetCovered(bool covered)
        {
            if (!playbackRequested || Volatile.Read(ref applyInFlight) > 0) return;
            desiredCovered = covered;
            if (monitorBusy || pausedByMonitor == covered) return;
            long failTicks = Interlocked.Read(ref lastSetCoveredFailTicks);
            if (failTicks > 0 && (Stopwatch.GetTimestamp() - failTicks) * 1000L < Stopwatch.Frequency * 1200L)
                return;
            monitorBusy = true;
            Task.Run(delegate
            {
                try
                {
                    while (playbackRequested && Volatile.Read(ref applyInFlight) == 0)
                    {
                        bool target = desiredCovered;
                        if (pausedByMonitor == target) break;
                        lock (commandLock)
                        {
                            if (!playbackRequested || Volatile.Read(ref applyInFlight) > 0) break;
                            var status = ControlCommandRunnerOverride != null
                                ? new WeInstallStatus { IsInstalled = true, IsRenderer = true, IsRunning = true }
                                : DetectStatus(false);
                            if (!status.IsRenderer || !status.IsRunning) { playbackRequested = false; break; }
                            string cmd = target ? "-control pause" : "-control play";
                            bool cmdOk = ControlCommandRunnerOverride != null
                                ? ControlCommandRunnerOverride(status, cmd)
                                : RunWeControlCommand(status, cmd);
                            if (cmdOk)
                            {
                                pausedByMonitor = target;
                                Interlocked.Exchange(ref lastSetCoveredFailTicks, 0);
                            }
                            else
                            {
                                Interlocked.Exchange(ref lastSetCoveredFailTicks, Stopwatch.GetTimestamp());
                                break;
                            }
                        }
                    }
                }
                finally { monitorBusy = false; }
            });
        }

        private static readonly object RendererLock = new object();

        private static bool EnsureRunning(WeInstallStatus st, string initialFile = null)
        {
            if (st == null || string.IsNullOrEmpty(st.ExePath)) return false;
            if (st.ExePath.EndsWith("deskpilot-wallpaper.exe", StringComparison.OrdinalIgnoreCase)
                || NativeWallpaperRustRunner.IsEngineAvailable())
                return false;
            if (st.IsRunning) return true;
            lock (RendererLock)
            {
                RegistryKey tray = null;
                object previous = null;
                try
                {
                    if (st.IsRenderer)
                    {
                        string config = Path.Combine(st.InstallDir, "config.json");
                        if (!File.Exists(config))
                        {
                            var data = InitialConfig(st, initialFile);
                            File.WriteAllText(config, new JavaScriptSerializer().Serialize(data), new UTF8Encoding(false));
                        }
                        else
                        {
                            PatchRendererConfigCefCommandLine(config);
                        }
                        // This setting is read on startup. Restore it for other installations.
                        tray = Registry.CurrentUser.CreateSubKey(@"Software\WallpaperEngine");
                        previous = tray.GetValue("hideTrayIcon");
                        tray.SetValue("hideTrayIcon", 1, RegistryValueKind.DWord);
                    }
                    using (var p = Process.Start(new ProcessStartInfo(st.ExePath, "-silent")
                        { WorkingDirectory = st.InstallDir, UseShellExecute = false }))
                    {
                        if (p == null) return false;
                        try { p.WaitForInputIdle(1800); }
                        catch (InvalidOperationException) { if (p.WaitForExit(500)) return false; }
                        p.Refresh();
                        return !p.HasExited && (!st.IsRenderer || p.MainWindowTitle != "Process Error");
                    }
                }
                catch { return false; }
                finally
                {
                    if (tray != null)
                    {
                        using (tray)
                        {
                            if (previous == null) tray.DeleteValue("hideTrayIcon", false);
                            else tray.SetValue("hideTrayIcon", previous);
                        }
                    }
                }
            }
        }

        public static void StopRenderer()
        {
            StopRustSceneRunner(clearLastItem: true);
            var st = DetectStatus(false);
            if (st.IsRenderer && st.IsRunning) SendControlAsync("quit").GetAwaiter().GetResult();
        }

        /// <summary>
        /// Cleanly hands off WorkerW to DeskPilot's Native 4K OpenGL engine:
        /// quits the managed built-in renderer completely (freeing RAM/VRAM and avoiding stale WorkerW handles on next switch back!),
        /// or sends "stop" for non-managed external installations.
        /// </summary>
        internal static void StopForNativeHandoff()
        {
            lock (commandLock)
            {
                StopRustSceneRunner(clearLastItem: true);
                playbackRequested = false;
                pausedByMonitor = false;
                wasManuallyPaused = false;
                var st = DetectStatus(false);
                if (!st.IsInstalled || !st.IsRunning) return;
                if (st.IsRenderer)
                {
                    if (!SendCommand("quit"))
                        ForceKillManagedRendererProcesses(st);
                }
                else
                {
                    SendCommand("stop");
                }
            }
        }

        private static void ForceKillManagedRendererProcesses(WeInstallStatus st)
        {
            if (st == null || !st.IsRenderer || string.IsNullOrEmpty(st.ExePath)) return;
            string procName = Path.GetFileNameWithoutExtension(st.ExePath);
            if (string.IsNullOrEmpty(procName)) return;
            try
            {
                foreach (var p in Process.GetProcessesByName(procName))
                using (p)
                {
                    try
                    {
                        string fn = p.MainModule.FileName;
                        if (!string.Equals(fn, st.ExePath, StringComparison.OrdinalIgnoreCase)) continue;
                        p.Kill();
                        p.WaitForExit(1500);
                    }
                    catch (Exception diagEx) { DiagLog.Swallow("WallpaperEngineController.ForceKillManagedRendererProcesses", diagEx); }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("WallpaperEngineController.ForceKillManagedRendererProcesses", diagEx); }
        }

        public static Task<bool> SendControlAsync(string command)
        {
            return Task.Run(delegate
            {
                lock (commandLock)
                {
                    bool ok = SendCommand(command);
                    if (ok && (command == "play" || command == "pause" || command == "launch")) wasManuallyPaused = command == "pause";
                    if (ok && (command == "pause" || command == "stop" || command == "quit"))
                    {
                        playbackRequested = false;
                        pausedByMonitor = false;
                    }
                    return ok;
                }
            });
        }

        private static bool SendCommand(string command)
        {
            bool rustHandledOk;
            if (TryHandleRustSceneControlLocked(command, out rustHandledOk))
                return rustHandledOk;

            var st = DetectStatus(false);
            if (!st.IsInstalled || string.IsNullOrEmpty(st.ExePath)) return false;

            if (command == "launch")
            {
                if (!EnsureRunning(st)) return false;
                if (st.IsRenderer) RestoreLastProfile(st);
                playbackRequested = st.IsRenderer;
                pausedByMonitor = false;
                return true;
            }
            if (command == "quit")
            {
                if (!st.IsRunning) return true;
                foreach (var p in Process.GetProcessesByName(Path.GetFileNameWithoutExtension(st.ExePath)))
                using (p)
                {
                    try
                    {
                        if (!string.Equals(p.MainModule.FileName, st.ExePath, StringComparison.OrdinalIgnoreCase)) continue;
                        if (st.IsRenderer)
                        {
                            RunWeControlCommand(st, "-control stop");
                            if (p.HasExited) return true;
                            if (p.CloseMainWindow() && p.WaitForExit(1000)) return true;
                            p.Kill();
                            return p.WaitForExit(2000);
                        }
                        return p.CloseMainWindow() && p.WaitForExit(3500);
                    }
                    catch { return false; }
                }
                return false;
            }

            if (!st.IsRunning) return false;
            bool sent = RunWeControlCommand(st, "-control " + command);
            if (sent && command == "play") { playbackRequested = st.IsRenderer; pausedByMonitor = false; }
            return sent;
        }

        /// <summary>
        /// Safely strips any active playlist rotation from Wallpaper Engine's config.json (with .bak backup)
        /// while keeping the currently active wallpaper intact!
        /// </summary>
        public static Task<bool> DisablePlaylistRotationAsync()
        {
            return Task.Run(delegate
            {
                var st = DetectStatus(false);
                if (!st.IsInstalled || string.IsNullOrEmpty(st.ConfigPath) || !File.Exists(st.ConfigPath))
                    return false;

                bool wasRunning = st.IsRunning;
                if (wasRunning)
                {
                    if (!SendControlAsync("quit").GetAwaiter().GetResult()) return false;
                    Thread.Sleep(700);
                }

                try
                {
                    string bakPath = st.ConfigPath + ".bak";
                    File.Copy(st.ConfigPath, bakPath, true);
                    string raw = File.ReadAllText(st.ConfigPath, Encoding.UTF8);
                    var ser = new JavaScriptSerializer { MaxJsonLength = 32 * 1024 * 1024 };
                    var root = ser.DeserializeObject(raw) as IDictionary<string, object>;
                    if (root == null) return false;

                    foreach (var kv in root)
                    {
                        if (kv.Key == "?installdirectory") continue;
                        var uObj = kv.Value as IDictionary<string, object>;
                        if (uObj == null || !uObj.ContainsKey("general")) continue;
                        var gen = uObj["general"] as IDictionary<string, object>;
                        if (gen == null || !gen.ContainsKey("wallpaperconfig")) continue;
                        var wc = gen["wallpaperconfig"] as IDictionary<string, object>;
                        if (wc == null || !wc.ContainsKey("selectedwallpapers")) continue;
                        var sw = wc["selectedwallpapers"] as IDictionary<string, object>;
                        if (sw == null) continue;

                        foreach (var mk in sw)
                        {
                            var mon = mk.Value as IDictionary<string, object>;
                            if (mon != null && mon.ContainsKey("playlist"))
                                mon.Remove("playlist");
                        }
                    }

                    File.WriteAllText(st.ConfigPath, ser.Serialize(root), new UTF8Encoding(false));
                }
                catch { return false; }

                if (wasRunning && !string.IsNullOrEmpty(st.ExePath))
                {
                    try
                    {
                        Process.Start(new ProcessStartInfo(st.ExePath, "-silent")
                        {
                            WorkingDirectory = st.InstallDir,
                            UseShellExecute = true
                        });
                    }
                    catch (Exception diagEx) { DiagLog.Swallow("WallpaperEngineController.DisablePlaylistRotationAsync", diagEx); }
                }
                return true;
            });
        }

        private static bool RunWeControlCommand(WeInstallStatus st, string args)
        {
            try
            {
                var psi = new ProcessStartInfo(st.ExePath, args)
                {
                    WorkingDirectory = st.InstallDir,
                    UseShellExecute = false,
                    CreateNoWindow = true
                };
                using (var p = Process.Start(psi))
                {
                    if (p == null) return false;
                    if (!p.WaitForExit(3500))
                    {
                        // CRITICAL: Kill timed-out control helper subprocess so it NEVER lingers as a zombie wallpaper64.exe!
                        try { p.Kill(); } catch (Exception diagEx) { DiagLog.Swallow("WallpaperEngineController.RunWeControlCommand", diagEx); }
                        return false;
                    }
                    return p.ExitCode == 0;
                }
            }
            catch { return false; }
        }

        public static BitmapSource TryGetCachedCover(string previewPath)
        {
            if (string.IsNullOrEmpty(previewPath)) return null;
            BitmapSource cached;
            return _coverCache.TryGetValue(previewPath, out cached) ? cached : null;
        }

        public static Task<BitmapSource> LoadCoverThumbnailAsync(string previewPath, int decodeWidth = 300)
        {
            if (string.IsNullOrEmpty(previewPath))
                return Task.FromResult<BitmapSource>(null);

            BitmapSource cached;
            if (_coverCache.TryGetValue(previewPath, out cached))
                return Task.FromResult(cached);

            return Task.Run(delegate
            {
                _coverThrottle.Wait();
                try
                {
                    BitmapSource again;
                    if (_coverCache.TryGetValue(previewPath, out again)) return again;

                    using (var fs = new FileStream(previewPath, FileMode.Open, FileAccess.Read, FileShare.ReadWrite))
                    {
                        var bi = new BitmapImage();
                        bi.BeginInit();
                        bi.DecodePixelWidth = decodeWidth;
                        bi.CacheOption = BitmapCacheOption.OnLoad;
                        bi.CreateOptions = BitmapCreateOptions.IgnoreColorProfile;
                        bi.StreamSource = fs;
                        bi.EndInit();
                        bi.Freeze();
                        _coverCache[previewPath] = bi;
                        return (BitmapSource)bi;
                    }
                }
                catch { return null; }
                finally
                {
                    _coverThrottle.Release();
                }
            });
        }
    }
}
