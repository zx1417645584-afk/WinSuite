using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.RegularExpressions;
using System.Globalization;
using System.Threading;
using System.Threading.Tasks;
using System.Web.Script.Serialization;
using Map = System.Collections.Generic.Dictionary<string, object>;

namespace DeskPilot
{
    internal sealed class WallpaperSettings
    {
        internal readonly Map Values = new Map();
        internal readonly Map Defaults = new Map();
        internal readonly List<KeyValuePair<string, Map>> Fields = new List<KeyValuePair<string, Map>>();
        internal readonly Dictionary<string, string> Localization = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        private static readonly string[] PreferredLocales = new[]
        {
            "en", "en-gb", "en-us",
            "zh", "zh-hant", "zh-hk", "zh-tw", "zh-cht",
            "zh-hans", "zh-sg", "zh-cn", "zh-chs"
        };
        internal static readonly Map EngineDefaults = new Map {
            {"fps",60}, {"resolution","full"}, {"renderscale",100}, {"msaa","x2"}, {"postprocessing","disabled"},
            {"shadows","medium"}, {"volumetrics","medium"}, {"reflection",true},
            {"gpupreference","highperf"}, {"processpriority","normal"},
            {"highprecisiontimer",true}, {"pauseonoccluded",true}, {"pausevram",false},
            {"wallpapervolume",100}, {"audioinputvolume",50},
            {"videohardwareacceleration",true}, {"videoaudiooutput",true}
        };

        internal static JavaScriptSerializer Json()
        {
            return new JavaScriptSerializer { MaxJsonLength = 32 * 1024 * 1024 };
        }
        internal static Map Read(string path)
        {
            return Json().Deserialize<Map>(File.ReadAllText(path, Encoding.UTF8)) ?? new Map();
        }
        internal static object Get(Map data, string key, object fallback)
        {
            object obj;
            return data != null && data.TryGetValue(key, out obj) && obj != null ? obj : fallback;
        }
        internal static string Text(Map data, string key)
        {
            return Convert.ToString(Get(data, key, ""), CultureInfo.InvariantCulture);
        }
        internal static double Number(Map data, string key, double fallback)
        {
            double n;
            return Double.TryParse(Text(data,key), NumberStyles.Float, CultureInfo.InvariantCulture, out n)
                && !Double.IsNaN(n) && !Double.IsInfinity(n) ? n : fallback;
        }
        internal static Map Child(Map data, string key)
        {
            var next = Get(data, key, null) as Map;
            if (next == null) data[key] = next = new Map();
            return next;
        }
        internal static Map EngineUser(Map root)
        {
            return Child(Child(Child(root, Environment.UserName), "general"), "user");
        }
        internal static WallpaperSettings Engine(string dir)
        {
            string path = Path.Combine(dir, "config.json");
            var user = File.Exists(path) ? EngineUser(Read(path)) : new Map();
            var model = new WallpaperSettings();
            foreach (var kv in EngineDefaults)
            {
                model.Defaults[kv.Key] = kv.Value;
                model.Values[kv.Key] = Get(user, kv.Key, kv.Value);
            }
            return model;
        }

        internal static string Profile(string project)
        {
            string path = Path.GetFullPath(project).ToUpperInvariant();
            using (var sha = System.Security.Cryptography.SHA256.Create())
            {
                string key = BitConverter.ToString(sha.ComputeHash(Encoding.UTF8.GetBytes(path))).Replace("-", "");
                return Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData),
                    "DeskPilot", "WallpaperProfiles", key + ".json");
            }
        }

        internal static WallpaperSettings Effects(string project)
        {
            return Parse(Read(project), project);
        }

        internal static WallpaperSettings Parse(Map data, string project = null)
        {
            var general = Get(data, "general", null) as Map;
            var props = Child(Child(data, "general"), "properties");
            var model = new WallpaperSettings();
            var locRoot = Get(general, "localization", null) as Map;
            if (locRoot != null)
            {
                var byLocale = new Dictionary<string, Map>(StringComparer.OrdinalIgnoreCase);
                foreach (var lkv in locRoot)
                {
                    var lmap = lkv.Value as Map;
                    if (lmap != null) byLocale[lkv.Key] = lmap;
                }
                foreach (string code in PreferredLocales)
                {
                    Map lmap;
                    if (!byLocale.TryGetValue(code, out lmap)) continue;
                    foreach (var tkv in lmap)
                    {
                        string val = Convert.ToString(tkv.Value, CultureInfo.InvariantCulture);
                        if (!string.IsNullOrEmpty(val)) model.Localization[tkv.Key] = val;
                    }
                }
            }
            string path = project == null ? null : Profile(project);
            Map saved = File.Exists(path) ? Read(path) : new Map();
            foreach (var kv in props.OrderBy(x => Number(x.Value as Map,"order",Number(x.Value as Map,"index",9999))))
            {
                var field = kv.Value as Map;
                string type = Text(field, "type");
                if (type == "group") { model.Fields.Add(new KeyValuePair<string,Map>("",field)); continue; }
                if (!new[] {"bool","slider","color","combo","textinput","file","scenetexture"}.Contains(type)) continue;
                if (!Regex.IsMatch(kv.Key, @"^[\p{L}\p{N}_\-.]+$")) continue;
                object initial = Get(field, "value", type == "bool" ? (object)false : "");
                model.Defaults[kv.Key] = initial;
                model.Values[kv.Key] = Get(saved, kv.Key, initial);
                model.Fields.Add(new KeyValuePair<string,Map>(kv.Key,field));
            }
            return model;
        }

        internal string Localize(string raw)
        {
            if (string.IsNullOrEmpty(raw)) return "";
            string mapped;
            return Localization.TryGetValue(raw, out mapped) && !string.IsNullOrEmpty(mapped) ? mapped : raw;
        }

        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        private static extern int GetShortPathName(string lpszLongPath, StringBuilder lpszShortPath, int cchBuffer);

        internal static string DefaultCefCacheDir()
        {
            return Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData), "DeskPilot", "CefCache");
        }

        private static string FormatCefDirArg(string dir)
        {
            string full = Path.GetFullPath(dir).TrimEnd('\\');
            try { Directory.CreateDirectory(full); } catch (Exception diagEx) { DiagLog.Swallow("WallpaperSettings.FormatCefDirArg", diagEx); }
            if (full.IndexOf(' ') >= 0)
            {
                try
                {
                    var sb = new StringBuilder(512);
                    int len = GetShortPathName(full, sb, sb.Capacity);
                    if (len > 0 && len < sb.Capacity)
                    {
                        string shortPath = sb.ToString();
                        if (shortPath.IndexOf(' ') < 0) full = shortPath;
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("WallpaperSettings.FormatCefDirArg", diagEx); }
            }
            return full.IndexOf(' ') >= 0 ? "\"" + full + "\"" : full;
        }

        internal static bool EnsureCefCommandLine(Map user, string cefCacheDir = null, bool readOnlyCheck = false)
        {
            if (user == null) return false;
            string current = Text(user, "cefcommandline").Trim();
            bool hasValidUserDataDir = false;
            string cleaned = Regex.Replace(current, @"(?:^|\s)--user-data-dir=(?:""([^""]*)""|(\S+))", delegate(Match m)
            {
                string existing = m.Groups[1].Success ? m.Groups[1].Value : m.Groups[2].Value;
                if (!string.IsNullOrWhiteSpace(existing) &&
                    existing.IndexOf(@"CEF\User Data", StringComparison.OrdinalIgnoreCase) < 0 &&
                    existing.IndexOf(@"CEF/User Data", StringComparison.OrdinalIgnoreCase) < 0)
                {
                    hasValidUserDataDir = true;
                    return m.Value;
                }
                return "";
            }, RegexOptions.IgnoreCase).Trim();
            bool hasAllowFileAccess = Regex.IsMatch(cleaned, @"(?:^|\s)--allow-file-access-from-files(?:\s|$)", RegexOptions.IgnoreCase);
            if (hasValidUserDataDir && hasAllowFileAccess) return false;
            if (readOnlyCheck) return true;

            string targetDir = string.IsNullOrWhiteSpace(cefCacheDir) ? DefaultCefCacheDir() : cefCacheDir;
            var parts = new List<string>();
            if (!string.IsNullOrWhiteSpace(cleaned)) parts.Add(cleaned);
            if (!hasValidUserDataDir) parts.Add("--user-data-dir=" + FormatCefDirArg(targetDir));
            if (!hasAllowFileAccess) parts.Add("--allow-file-access-from-files");
            string finalCmd = Regex.Replace(string.Join(" ", parts.ToArray()), @"\s{2,}", " ").Trim();
            if (string.Equals(current, finalCmd, StringComparison.Ordinal)) return false;
            user["cefcommandline"] = finalCmd;
            return true;
        }

        // Evaluate simple declarative dependencies only. Never run project-supplied scripts.
        internal bool Enabled(string condition)
        {
            if (string.IsNullOrWhiteSpace(condition)) return true;
            foreach (string branch in condition.Split(new[]{"||"}, StringSplitOptions.None))
            {
                bool pass = true;
                foreach (string part in branch.Split(new[]{"&&"}, StringSplitOptions.None))
                {
                    var test = Regex.Match(part, @"^\s*(!?)\s*([\w-]+)\.value\s*(?:(==?=?|!==?)\s*['""]?([\w.-]+)['""]?)?\s*$");
                    if (!test.Success || !Values.ContainsKey(test.Groups[2].Value)) return true;
                    string value = Text(Values,test.Groups[2].Value);
                    string op = test.Groups[3].Value;
                    bool result = op.Length == 0 ? !String.IsNullOrEmpty(value) && value != "0" &&
                        !value.Equals("false",StringComparison.OrdinalIgnoreCase) :
                        value.Equals(test.Groups[4].Value,StringComparison.OrdinalIgnoreCase) != op.StartsWith("!");
                    if (result == (test.Groups[1].Value == "!")) pass = false;
                }
                if (pass) return true;
            }
            return false;
        }

        internal static void Write(string path, Map data)
        {
            Directory.CreateDirectory(Path.GetDirectoryName(path));
            string temp = path + "." + Guid.NewGuid().ToString("N") + ".tmp";
            try
            {
                File.WriteAllText(temp, Json().Serialize(data), new UTF8Encoding(false));
                if (File.Exists(path)) File.Replace(temp, path, path + ".deskpilot.bak");
                else File.Move(temp, path);
            }
            finally { if (File.Exists(temp)) File.Delete(temp); }
        }

        internal static string PropertiesCommand(Map values)
        {
            string payload = Json().Serialize(values).Replace(")~END", @"\u0029~END");
            if (payload.Length > 30000) throw new InvalidDataException("动效参数过长，请缩短自定义文字。");
            return "-control applyProperties -monitor 0 -properties RAW~(" + payload + ")~END";
        }
    }

    public static partial class WallpaperEngineController
    {
        private static bool RestoreProfile(WeInstallStatus st, string project)
        {
            try
            {
                var path = WallpaperSettings.Profile(project);
                if (!File.Exists(path)) return true;
                var values = WallpaperSettings.Read(path);
                return values.Count == 0 || RunWeControlCommand(st, WallpaperSettings.PropertiesCommand(values));
            }
            catch { return false; }
        }

        private static void RestoreLastProfile(WeInstallStatus st)
        {
            var state = new WeInstallStatus();
            ReadActiveStateFromConfig(Path.Combine(st.InstallDir, "config.json"), state);
            if (string.IsNullOrEmpty(state.ActiveFileRaw)) return;
            string activeFull = Path.GetFullPath(Path.Combine(st.InstallDir, state.ActiveFileRaw));
            string folder = Path.GetDirectoryName(activeFull);
            string projectPath = Path.Combine(folder, "project.json");
            RestoreProfile(st, projectPath);
            if (activeFull.EndsWith(".html", StringComparison.OrdinalIgnoreCase) ||
                activeFull.EndsWith(".htm", StringComparison.OrdinalIgnoreCase))
            {
                ScheduleDelayedWebProfileRestore(st.InstallDir, projectPath, folder);
            }
        }

        private static int _delayedRestoreSeq;
        private static void ScheduleDelayedWebProfileRestore(string expectedDir, string projectPath, string folderPath)
        {
            if (string.IsNullOrEmpty(projectPath) || !File.Exists(projectPath)) return;
            int seq = Interlocked.Increment(ref _delayedRestoreSeq);
            Task.Run(async delegate
            {
                await Task.Delay(1400).ConfigureAwait(false);
                if (Volatile.Read(ref _delayedRestoreSeq) != seq) return;
                if (Volatile.Read(ref applyInFlight) > 0) return;
                lock (commandLock)
                {
                    if (Volatile.Read(ref _delayedRestoreSeq) != seq) return;
                    if (Volatile.Read(ref applyInFlight) > 0) return;
                    var current = DetectStatus(false);
                    if (!current.IsRenderer || !current.IsRunning) return;
                    if (!string.Equals(NormalizeWePath(current.InstallDir), NormalizeWePath(expectedDir), StringComparison.OrdinalIgnoreCase)) return;
                    var active = new WeWallpaperItem { ProjectJsonPath = projectPath, FolderPath = folderPath };
                    if (!IsSelected(current, active)) return;
                    RestoreProfile(current, projectPath);
                }
            });
        }

        internal static bool NeedsCefCommandLinePatch(WeInstallStatus st, string cefCacheDir = null)
        {
            if (st == null || !st.IsRenderer || string.IsNullOrEmpty(st.InstallDir)) return false;
            string config = Path.Combine(st.InstallDir, "config.json");
            if (!File.Exists(config)) return false;
            try
            {
                var root = WallpaperSettings.Read(config);
                return WallpaperSettings.EnsureCefCommandLine(WallpaperSettings.EngineUser(root), cefCacheDir, true);
            }
            catch { return false; }
        }

        internal static bool PatchRendererConfigCefCommandLine(string configPath, string cefCacheDir = null)
        {
            if (string.IsNullOrEmpty(configPath) || !File.Exists(configPath)) return false;
            try
            {
                var root = WallpaperSettings.Read(configPath);
                if (!WallpaperSettings.EnsureCefCommandLine(WallpaperSettings.EngineUser(root), cefCacheDir, false)) return false;
                WallpaperSettings.Write(configPath, root);
                return true;
            }
            catch { return false; }
        }

        internal static Task<string> SaveEffectsAsync(WeWallpaperItem item, Map values)
        {
            return Task.Run(delegate
            {
                lock (commandLock)
                {
                    string command = WallpaperSettings.PropertiesCommand(values);
                    string profilePath = WallpaperSettings.Profile(item.ProjectJsonPath);
                    WallpaperSettings.Write(profilePath, values);

                    if (IsRustItemCurrentlyActive(item))
                    {
                        var stRust = DetectStatus(false);
                        if (string.Equals(item.Type, "web", StringComparison.OrdinalIgnoreCase))
                        {
                            // If web_host was launched with --props already watching `profilePath`, it picks up the new JSON within 500ms.
                            if (_rustSceneLastItem != null && File.Exists(profilePath))
                                return "动效已保存，已实时应用到当前网页壁纸。";
                        }
                        var kind = ResolveRustWallpaperKind(item);
                        string rustErr;
                        return ApplyRustWallpaperLocked(stRust, item, kind, out rustErr)
                            ? "动效已保存，已实时应用到当前壁纸。"
                            : ("已保存，实时应用失败：" + (string.IsNullOrEmpty(rustErr) ? "请重新选择这张壁纸。" : rustErr));
                    }

                    var st = DetectStatus(false);
                    if (!st.IsRunning || !IsSelected(st,item)) return "已保存，下次选择这张壁纸时生效。";
                    if (st.IsRenderer && NeedsCefCommandLinePatch(st))
                    {
                        bool paused = wasManuallyPaused || pausedByMonitor;
                        if (!SendCommand("quit")) ForceKillManagedRendererProcesses(st);
                        st.IsRunning = false;
                        Thread.Sleep(180);
                        if (EnsureRunning(st))
                        {
                            Thread.Sleep(240);
                            RestoreProfile(st, item.ProjectJsonPath);
                            if (string.Equals(item.Type, "web", StringComparison.OrdinalIgnoreCase))
                                ScheduleDelayedWebProfileRestore(st.InstallDir, item.ProjectJsonPath, item.FolderPath);
                            bool resumedPause = paused && RunWeControlCommand(st, "-control pause");
                            playbackRequested = !wasManuallyPaused;
                            pausedByMonitor = resumedPause && !wasManuallyPaused;
                            return "动效已保存，渲染器已自动重启以启用网页渲染权限。";
                        }
                    }
                    return RunWeControlCommand(st, command) ? "动效已保存，已向当前壁纸发送设置。" : "已保存，实时应用失败，请重新选择这张壁纸。";
                }
            });
        }

        internal static Task<string> SaveEngineAsync(string expectedDir, Map changes, bool restart)
        {
            return Task.Run(delegate
            {
                lock (commandLock)
                {
                    var st = DetectStatus(false);
                    if (!st.IsRenderer)
                        throw new InvalidOperationException("渲染引擎已改变，请刷新壁纸库。");
                    string targetDir = !string.IsNullOrEmpty(expectedDir) && CanWriteDirectorySafe(expectedDir)
                        ? expectedDir
                        : (!string.IsNullOrEmpty(st.InstallDir) && CanWriteDirectorySafe(st.InstallDir)
                            ? st.InstallDir
                            : ResolveManagedRendererDir());
                    if (st.IsRunning && !restart) throw new InvalidOperationException("引擎已启动，请重新打开设置。");
                    var config = Path.Combine(targetDir, "config.json");
                    var root = File.Exists(config) ? WallpaperSettings.Read(config) : InitialConfig(new WeInstallStatus { InstallDir = targetDir }, null);
                    var user = WallpaperSettings.EngineUser(root);
                    foreach (var kv in changes)
                        if (WallpaperSettings.EngineDefaults.ContainsKey(kv.Key)) user[kv.Key] = kv.Value;

                    if (_rustSceneRunner.IsRunning || (st.ExePath ?? "").EndsWith("deskpilot-wallpaper.exe", StringComparison.OrdinalIgnoreCase))
                    {
                        bool wasRustRunning = _rustSceneRunner.IsRunning || st.IsRunning;
                        WallpaperSettings.Write(config, root);
                        if (wasRustRunning)
                        {
                            var targetItem = ResolveCurrentRustItem(st);
                            if (targetItem != null)
                            {
                                var kind = ResolveRustWallpaperKind(targetItem);
                                string applyErr;
                                if (ApplyRustWallpaperLocked(st, targetItem, kind, out applyErr))
                                    return "引擎设置已保存，自研纯 Rust 内核已按新参数重启生效。";
                                return "引擎设置已保存，但重启自研内核失败：" + (string.IsNullOrEmpty(applyErr) ? "请重新选择当前壁纸。" : applyErr);
                            }
                            return "引擎设置已保存，请在壁纸库中重新点击当前壁纸应用。";
                        }
                        return "引擎设置已保存，下次启动壁纸时生效。";
                    }

                    WallpaperSettings.EnsureCefCommandLine(user);
                    bool wasRunning = st.IsRunning;
                    bool paused = wasManuallyPaused || pausedByMonitor;
                    if (wasRunning && !SendCommand("quit")) throw new IOException("无法关闭当前渲染器，配置未改动。");
                    st.IsRunning = false;
                    try
                    {
                        WallpaperSettings.Write(config,root);
                        if (wasRunning && !EnsureRunning(st))
                        {
                            if (File.Exists(config + ".deskpilot.bak"))
                                File.Copy(config + ".deskpilot.bak", config, true);
                            throw new IOException("重启失败，已尝试恢复原配置。");
                        }
                    }
                    catch
                    {
                        if (wasRunning) EnsureRunning(st);
                        throw;
                    }
                    if (wasRunning)
                    {
                        RestoreLastProfile(st);
                        bool resumedPause = paused && RunWeControlCommand(st,"-control pause");
                        playbackRequested = !wasManuallyPaused;
                        pausedByMonitor = resumedPause && !wasManuallyPaused;
                    }
                    return wasRunning ? "引擎设置已保存，渲染器已重启。" : "已保存，下次启动渲染器时生效。";
                }
            });
        }
        private static bool wasManuallyPaused;

        private static Map InitialConfig(WeInstallStatus st, string initialFile)
        {
            var root = new Map();
            root["?installdirectory"] = st.InstallDir.Replace('\\','/');
            var account = WallpaperSettings.Child(root,Environment.UserName);
            account["version"] = 4;
            var general = WallpaperSettings.Child(account,"general");
            var user = new Map { {"hasshownwelcomedialog",true}, {"autostart",false}, {"fps",60}, {"safemode",false} };
            WallpaperSettings.EnsureCefCommandLine(user);
            general["user"] = user;
            general["browser"] = new { showmonitorselectiononstart = false };
            general["wallpaperconfig"] = new { selectedwallpapers = new { Monitor0 = new {
                file = initialFile ?? "projects/myprojects/A Lonely Winter/scene.pkg" } } };
            return root;
        }
    }
}
