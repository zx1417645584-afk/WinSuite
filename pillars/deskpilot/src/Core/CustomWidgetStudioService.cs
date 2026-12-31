using System;
using System.Collections.Generic;
using System.IO;
using System.IO.Compression;
using System.Linq;
using System.Net.Http;
using System.Net.Http.Headers;
using System.Text;
using System.Text.Json;
using System.Threading;
using System.Threading.Tasks;
using System.Web.Script.Serialization;
using System.Windows;

namespace DeskPilot
{
    public sealed class QuickJsWidgetRuntime : IDisposable
    {
        private IntPtr _handle;
        private bool _disposed;
        private readonly object _sync = new object();
        private bool _scriptLoaded;
        private string _loadedSourceHash;

        public QuickJsWidgetRuntime(uint maxMemoryBytes = 6u << 20)
        {
            _handle = NativeCoreInterop.CreateQuickJsSandbox(maxMemoryBytes, 512u << 10);
        }

        public bool IsReady => !_disposed && _handle != IntPtr.Zero;

        public bool EnsureLoaded(string logicJs, out string error)
        {
            error = "";
            if (_disposed || _handle == IntPtr.Zero)
            {
                error = "QuickJS 运行时未初始化";
                return false;
            }
            string src = string.IsNullOrWhiteSpace(logicJs) ? "function render(ctx){return {};}" : logicJs;
            string hash = src.GetHashCode().ToString("X8") + "_" + src.Length;
            lock (_sync)
            {
                if (_scriptLoaded && _loadedSourceHash == hash)
                    return true;

                // Harden sandbox: delete global eval before loading widget code
                const string hardenPrelude =
                    "(function(){ try { delete globalThis.eval; } catch(e){} })();\n";
                if (!NativeCoreInterop.TryEvalQuickJs(_handle, hardenPrelude + src, 80, out _, out error))
                {
                    _scriptLoaded = false;
                    return false;
                }
                _scriptLoaded = true;
                _loadedSourceHash = hash;
                return true;
            }
        }

        public bool InvokeRender(string logicJs, string contextJson, out string stateJson, out string error)
        {
            stateJson = "{}";
            error = "";
            if (!EnsureLoaded(logicJs, out error)) return false;
            string safeCtx = string.IsNullOrWhiteSpace(contextJson) ? "{}" : contextJson;
            string call = string.Format(
                "(function(){{ var __c = {0}; if (typeof render === 'function') return render(__c); if (typeof onTick === 'function') return onTick(__c); return {{}}; }})()",
                safeCtx);
            lock (_sync)
            {
                if (_disposed || _handle == IntPtr.Zero) { error = "Sandbox disposed"; return false; }
                bool ok = NativeCoreInterop.TryEvalQuickJs(_handle, call, 80, out string raw, out error);
                if (!ok) return false;
                stateJson = string.IsNullOrWhiteSpace(raw) || raw == "null" ? "{}" : raw;
                return true;
            }
        }

        public bool InvokeAction(string logicJs, string action, string payload, string contextJson, out string resultJson, out string error)
        {
            resultJson = "{}";
            error = "";
            if (!EnsureLoaded(logicJs, out error)) return false;
            string safeCtx = string.IsNullOrWhiteSpace(contextJson) ? "{}" : contextJson;
            string actLit = JsonSerializer.Serialize(action ?? "");
            string payLit = JsonSerializer.Serialize(payload ?? "");
            string call = string.Format(
                "(function(){{ var __c = {0}; if (typeof onAction === 'function') return onAction({1}, {2}, __c); if (typeof render === 'function') return {{ state: render(__c) }}; return {{}}; }})()",
                safeCtx, actLit, payLit);
            lock (_sync)
            {
                if (_disposed || _handle == IntPtr.Zero) { error = "Sandbox disposed"; return false; }
                bool ok = NativeCoreInterop.TryEvalQuickJs(_handle, call, 80, out string raw, out error);
                if (!ok) return false;
                resultJson = string.IsNullOrWhiteSpace(raw) || raw == "null" ? "{}" : raw;
                return true;
            }
        }

        public void RunGc()
        {
            lock (_sync)
            {
                if (!_disposed && _handle != IntPtr.Zero)
                    NativeCoreInterop.RunQuickJsGc(_handle);
            }
        }

        public void Dispose()
        {
            lock (_sync)
            {
                if (_disposed) return;
                _disposed = true;
                if (_handle != IntPtr.Zero)
                {
                    NativeCoreInterop.DestroyQuickJsSandbox(_handle);
                    _handle = IntPtr.Zero;
                }
            }
        }
    }

    public sealed class AiWidgetGenerationResult
    {
        public bool Success { get; set; }
        public bool SelfRepaired { get; set; }
        public string Error { get; set; }
        public string ManifestJson { get; set; }
        public string LogicJs { get; set; }
        public CustomWidgetManifest ParsedManifest { get; set; }
        public string SampleStateJson { get; set; }
    }

    /// <summary>
    /// Manages user-created AI Liquid Glass declarative tools/widgets:
    /// - Zero forced built-in preset templates (only user-generated / imported tools)
    /// - Local persistence under data/custom-widgets/&lt;id&gt;/
    /// - .dpwidget (zip) import/export with Zip-Slip path protection
    /// - DeepSeek / OpenAI-compatible AI generation (75s timeout) + validation + 1 automatic AI self-repair retry
    /// - Strictly gated context &amp; HTTPS allowlist bridge
    /// </summary>
    public static class CustomWidgetStudioService
    {
        private static readonly HttpClient WidgetHttp = new HttpClient { Timeout = TimeSpan.FromSeconds(5) };
        private static readonly HttpClient AiGenHttp = new HttpClient { Timeout = TimeSpan.FromSeconds(75) };
        private static readonly HashSet<string> RetiredLegacyTemplateIds = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            "tpl_focus_pulse",
            "tpl_system_radar",
            "tpl_year_milestone",
            "tpl_habit_tracker",
            "tpl_zen_quote"
        };
        private static readonly JsonSerializerOptions JsonOpts = new JsonSerializerOptions
        {
            PropertyNameCaseInsensitive = true,
            WriteIndented = true
        };

        public static string GetCustomWidgetsRoot(string dataDir)
        {
            string baseDir = string.IsNullOrEmpty(dataDir)
                ? Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "data")
                : dataDir;
            return Path.Combine(baseDir, "custom-widgets");
        }

        public static List<CustomWidgetPackage> LoadAllPackages(string dataDir)
        {
            var loaded = new List<Tuple<DateTime, CustomWidgetPackage>>();
            string root = GetCustomWidgetsRoot(dataDir);
            if (Directory.Exists(root))
            {
                foreach (string dir in Directory.GetDirectories(root))
                {
                    var pkg = LoadPackageFromDir(dir, false);
                    if (pkg != null && pkg.Manifest != null && !string.IsNullOrEmpty(pkg.Manifest.Id))
                    {
                        if (RetiredLegacyTemplateIds.Contains(pkg.Manifest.Id))
                            continue;
                        DateTime stamp = DateTime.MinValue;
                        try
                        {
                            string manPath = Path.Combine(dir, "manifest.json");
                            stamp = File.Exists(manPath) ? File.GetLastWriteTimeUtc(manPath) : Directory.GetLastWriteTimeUtc(dir);
                        }
                        catch (Exception diagEx) { DiagLog.Swallow("CustomWidgetStudioService.ReadStamp", diagEx); }
                        loaded.Add(Tuple.Create(stamp, pkg));
                    }
                }
            }

            return loaded
                .OrderByDescending(x => x.Item1)
                .Select(x => x.Item2)
                .ToList();
        }

        private static CustomWidgetPackage LoadPackageFromDir(string dir, bool isBuiltin)
        {
            try
            {
                string manPath = Path.Combine(dir, "manifest.json");
                string jsPath = Path.Combine(dir, "logic.js");
                string metaPath = Path.Combine(dir, "meta.json");
                if (!File.Exists(manPath)) return null;

                string manJson = File.ReadAllText(manPath, Encoding.UTF8);
                var manifest = CustomWidgetProtocol.ParseManifest(manJson, out _);
                if (manifest == null) return null;

                string logicJs = File.Exists(jsPath) ? File.ReadAllText(jsPath, Encoding.UTF8) : "function render(ctx){return {};}";
                CustomWidgetUserMeta meta = null;
                if (File.Exists(metaPath))
                {
                    try { meta = JsonSerializer.Deserialize<CustomWidgetUserMeta>(File.ReadAllText(metaPath, Encoding.UTF8), JsonOpts); }
                    catch (Exception diagEx) { DiagLog.Swallow("CustomWidgetStudioService.DeserializeMeta", diagEx); }
                }

                return new CustomWidgetPackage
                {
                    Manifest = manifest,
                    ManifestJson = manJson,
                    LogicJs = logicJs,
                    Meta = meta ?? new CustomWidgetUserMeta(),
                    IsBuiltin = isBuiltin,
                    FolderPath = dir
                };
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("CustomWidgetStudioService.LoadPackageFromDir", diagEx);
                return null;
            }
        }

        public static void SavePackage(string dataDir, CustomWidgetPackage pkg)
        {
            if (pkg == null || pkg.Manifest == null || string.IsNullOrEmpty(pkg.Manifest.Id)) return;
            string dir = Path.Combine(GetCustomWidgetsRoot(dataDir), pkg.Manifest.Id);
            Directory.CreateDirectory(dir);
            pkg.FolderPath = dir;

            string manJson = string.IsNullOrWhiteSpace(pkg.ManifestJson)
                ? CustomWidgetProtocol.SerializeManifest(pkg.Manifest)
                : pkg.ManifestJson;
            File.WriteAllText(Path.Combine(dir, "manifest.json"), manJson, Encoding.UTF8);
            File.WriteAllText(Path.Combine(dir, "logic.js"), pkg.LogicJs ?? "function render(ctx){return {};}", Encoding.UTF8);
            SaveMetaOnly(dataDir, pkg);
        }

        public static void SaveMetaOnly(string dataDir, CustomWidgetPackage pkg)
        {
            if (pkg == null || pkg.Manifest == null || string.IsNullOrEmpty(pkg.Manifest.Id)) return;
            string dir = Path.Combine(GetCustomWidgetsRoot(dataDir), pkg.Manifest.Id);
            Directory.CreateDirectory(dir);
            pkg.FolderPath = dir;
            if (!File.Exists(Path.Combine(dir, "manifest.json")))
            {
                string manJson = string.IsNullOrWhiteSpace(pkg.ManifestJson)
                    ? CustomWidgetProtocol.SerializeManifest(pkg.Manifest)
                    : pkg.ManifestJson;
                File.WriteAllText(Path.Combine(dir, "manifest.json"), manJson, Encoding.UTF8);
            }
            if (!File.Exists(Path.Combine(dir, "logic.js")))
            {
                File.WriteAllText(Path.Combine(dir, "logic.js"), pkg.LogicJs ?? "function render(ctx){return {};}", Encoding.UTF8);
            }
            File.WriteAllText(Path.Combine(dir, "meta.json"), JsonSerializer.Serialize(pkg.Meta ?? new CustomWidgetUserMeta(), JsonOpts), Encoding.UTF8);
        }

        public static void DeleteCustomPackage(string dataDir, string widgetId)
        {
            if (string.IsNullOrWhiteSpace(widgetId)) return;
            string dir = Path.Combine(GetCustomWidgetsRoot(dataDir), widgetId.Trim());
            if (Directory.Exists(dir))
                Directory.Delete(dir, true);
        }

        public static void ExportDpwidget(CustomWidgetPackage pkg, string destinationZipPath)
        {
            if (pkg == null || pkg.Manifest == null) throw new ArgumentNullException(nameof(pkg));
            string dir = Path.GetDirectoryName(destinationZipPath);
            if (!string.IsNullOrEmpty(dir)) Directory.CreateDirectory(dir);
            if (File.Exists(destinationZipPath)) File.Delete(destinationZipPath);

            using var archive = ZipFile.Open(destinationZipPath, ZipArchiveMode.Create);
            var manEntry = archive.CreateEntry("manifest.json", CompressionLevel.Optimal);
            using (var w = new StreamWriter(manEntry.Open(), Encoding.UTF8))
            {
                w.Write(string.IsNullOrWhiteSpace(pkg.ManifestJson)
                    ? CustomWidgetProtocol.SerializeManifest(pkg.Manifest)
                    : pkg.ManifestJson);
            }
            var jsEntry = archive.CreateEntry("logic.js", CompressionLevel.Optimal);
            using (var w = new StreamWriter(jsEntry.Open(), Encoding.UTF8))
            {
                w.Write(pkg.LogicJs ?? "function render(ctx){return {};}");
            }
        }

        public static CustomWidgetPackage ImportDpwidget(string zipPath, out List<string> validationErrors)
        {
            validationErrors = new List<string>();
            if (string.IsNullOrWhiteSpace(zipPath) || !File.Exists(zipPath))
            {
                validationErrors.Add("找不到指定的 .dpwidget 文件");
                return null;
            }

            string manifestJson = null;
            string logicJs = null;

            using (var archive = ZipFile.OpenRead(zipPath))
            {
                if (archive.Entries.Count > 32)
                {
                    validationErrors.Add(".dpwidget 包内文件过多，已拒绝加载");
                    return null;
                }
                foreach (var entry in archive.Entries)
                {
                    string norm = (entry.FullName ?? "").Replace('\\', '/').TrimStart('/');
                    if (norm.Contains("..", StringComparison.Ordinal))
                    {
                        validationErrors.Add("检测到不安全路径：" + entry.FullName);
                        return null;
                    }
                    if (entry.Length > 512 * 1024)
                    {
                        validationErrors.Add("包内单文件过大（上限 512 KB）：" + entry.FullName);
                        return null;
                    }
                    if (string.Equals(Path.GetFileName(norm), "manifest.json", StringComparison.OrdinalIgnoreCase))
                    {
                        using var r = new StreamReader(entry.Open(), Encoding.UTF8);
                        manifestJson = r.ReadToEnd();
                    }
                    else if (string.Equals(Path.GetFileName(norm), "logic.js", StringComparison.OrdinalIgnoreCase))
                    {
                        using var r = new StreamReader(entry.Open(), Encoding.UTF8);
                        logicJs = r.ReadToEnd();
                    }
                }
            }

            if (!ValidateAndDryRun(manifestJson, logicJs, out CustomWidgetManifest parsed, out _, out validationErrors))
                return null;

            // Security default: newly imported packages always start with ALL runtime permission grants OFF
            return new CustomWidgetPackage
            {
                Manifest = parsed,
                ManifestJson = CustomWidgetProtocol.SerializeManifest(parsed),
                LogicJs = string.IsNullOrWhiteSpace(logicJs) ? "function render(ctx){return {};}" : logicJs,
                Meta = new CustomWidgetUserMeta
                {
                    Enabled = false,
                    GrantNetwork = false,
                    GrantSystemStats = false,
                    GrantClipboardRead = false
                }
            };
        }

        public static bool ValidateAndDryRun(
            string manifestJson,
            string logicJs,
            out CustomWidgetManifest parsed,
            out string sampleStateJson,
            out List<string> errors)
        {
            sampleStateJson = "{}";
            errors = new List<string>();
            parsed = CustomWidgetProtocol.ParseManifest(manifestJson, out string parseErr);
            if (parsed == null)
            {
                errors.Add(parseErr);
                return false;
            }
            if (!CustomWidgetProtocol.ValidateManifest(parsed, out errors))
                return false;

            string safeJs = string.IsNullOrWhiteSpace(logicJs) ? "function render(ctx){return {};}" : logicJs;
            if (NativeCoreInterop.IsQuickJsAvailable())
            {
                using var sb = new QuickJsWidgetRuntime();
                string mockCtx = BuildContextJson(parsed, new CustomWidgetUserMeta
                {
                    GrantSystemStats = parsed.Permissions != null && parsed.Permissions.SystemStats,
                    GrantClipboardRead = false,
                    GrantNetwork = false,
                    StorageJson = "{}"
                }, null);
                if (!sb.InvokeRender(safeJs, mockCtx, out sampleStateJson, out string jsErr))
                {
                    errors.Add("QuickJS 沙箱试运行失败：" + jsErr);
                    return false;
                }
            }
            return true;
        }

        public static string BuildContextJson(CustomWidgetManifest manifest, CustomWidgetUserMeta meta, Dictionary<string, string> httpPayloads)
        {
            DateTime now = DateTime.Now;
            var root = new Dictionary<string, object>();
            root["now"] = new Dictionary<string, object>
            {
                { "iso", now.ToString("yyyy-MM-ddTHH:mm:ss") },
                { "unix", DateTimeOffset.Now.ToUnixTimeSeconds() },
                { "year", now.Year },
                { "month", now.Month },
                { "day", now.Day },
                { "hour", now.Hour },
                { "minute", now.Minute },
                { "second", now.Second },
                { "weekday", (int)now.DayOfWeek }
            };
            root["widget"] = new Dictionary<string, object>
            {
                { "id", manifest != null ? (manifest.Id ?? "") : "" },
                { "name", manifest != null ? (manifest.Name ?? "") : "" }
            };

            object storageObj = null;
            if (meta != null && !string.IsNullOrWhiteSpace(meta.StorageJson))
            {
                try { storageObj = JsonSerializer.Deserialize<Dictionary<string, object>>(meta.StorageJson); }
                catch { storageObj = null; }
            }
            root["storage"] = storageObj ?? new Dictionary<string, object>();

            bool allowStats = manifest != null && manifest.Permissions != null && manifest.Permissions.SystemStats
                && meta != null && meta.GrantSystemStats;
            if (allowStats)
            {
                var snap = DesktopTelemetryAndClockBus.SampleNow();
                root["system"] = new Dictionary<string, object>
                {
                    { "cpu", snap.CpuPercent },
                    { "gpu", snap.GpuPercent },
                    { "mem", snap.MemPercent },
                    { "netDownKbps", Math.Round(snap.DownKbps, 1) },
                    { "netUpKbps", Math.Round(snap.UpKbps, 1) }
                };
            }

            bool allowClip = manifest != null && manifest.Permissions != null && manifest.Permissions.ClipboardRead
                && meta != null && meta.GrantClipboardRead;
            if (allowClip)
            {
                string clipText = "";
                try
                {
                    if (Application.Current != null && Application.Current.Dispatcher.CheckAccess() && Clipboard.ContainsText())
                    {
                        string raw = Clipboard.GetText() ?? "";
                        if (!ClipboardHistoryService.IsSensitiveText(raw))
                            clipText = raw.Length > 240 ? raw.Substring(0, 240) : raw;
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("CustomWidgetStudioService.ReadClipboardContext", diagEx); }
                root["clipboard"] = clipText;
            }

            if (httpPayloads != null && httpPayloads.Count > 0)
                root["http"] = httpPayloads;

            return JsonSerializer.Serialize(root);
        }

        public static async Task<string> FetchAllowedHttpsAsync(CustomWidgetManifest manifest, CustomWidgetUserMeta meta, string url, CancellationToken ct)
        {
            if (manifest == null || manifest.Permissions == null || !manifest.Permissions.Network || meta == null || !meta.GrantNetwork)
                return null;
            if (!Uri.TryCreate(url, UriKind.Absolute, out Uri uri) || uri.Scheme != Uri.UriSchemeHttps)
                return null;

            string host = uri.Host.ToLowerInvariant();
            if (!CustomWidgetProtocol.IsSafePublicDomain(host)) return null;
            bool domainAllowed = manifest.Permissions.AllowedDomains != null &&
                manifest.Permissions.AllowedDomains.Any(d => string.Equals(d.Trim(), host, StringComparison.OrdinalIgnoreCase));
            if (!domainAllowed) return null;

            try
            {
                using var resp = await WidgetHttp.GetAsync(uri, HttpCompletionOption.ResponseHeadersRead, ct).ConfigureAwait(false);
                if (!resp.IsSuccessStatusCode) return null;
                string txt = await resp.Content.ReadAsStringAsync().ConfigureAwait(false);
                return txt != null && txt.Length > 65536 ? txt.Substring(0, 65536) : txt;
            }
            catch { return null; }
        }

        public static async Task<AiWidgetGenerationResult> GenerateWidgetWithAiAsync(
            AiConfig ai,
            string userPrompt,
            CancellationToken ct,
            Action<string> onProgress = null)
        {
            bool isLocalEndpoint = ai != null
                && !string.IsNullOrWhiteSpace(ai.BaseUrl)
                && (ai.BaseUrl.IndexOf("localhost", StringComparison.OrdinalIgnoreCase) >= 0
                    || ai.BaseUrl.IndexOf("127.0.0.1", StringComparison.OrdinalIgnoreCase) >= 0);

            if (ai == null || (string.IsNullOrWhiteSpace(ai.ApiKey) && !isLocalEndpoint))
            {
                return new AiWidgetGenerationResult
                {
                    Success = false,
                    Error = "尚未配置 DeepSeek / AI API Key（请点击上方「⚙ 配置密钥」，或使用「复制 Prompt 给网页 AI」免 Key 导入）"
                };
            }
            if (string.IsNullOrWhiteSpace(userPrompt))
            {
                return new AiWidgetGenerationResult { Success = false, Error = "请输入一句话工具需求描述" };
            }

            onProgress?.Invoke("正在连接 AI 生成工具界面与脚本...");
            string sysPrompt = CustomWidgetProtocol.BuildAiSystemPrompt();
            var call1 = await CallAiChatAsync(ai, sysPrompt, "需求：" + userPrompt.Trim(), ct).ConfigureAwait(false);
            if (!call1.Success)
            {
                return new AiWidgetGenerationResult { Success = false, Error = call1.Error };
            }

            onProgress?.Invoke("AI 已返回，正在执行协议校验与 QuickJS 沙箱试运行...");
            if (TryValidateRawBundle(call1.Content, out string m1, out string j1, out CustomWidgetManifest p1, out string s1, out string err1))
            {
                return new AiWidgetGenerationResult
                {
                    Success = true,
                    ManifestJson = m1,
                    LogicJs = j1,
                    ParsedManifest = p1,
                    SampleStateJson = s1
                };
            }

            // Automatic 1-shot AI self-repair pass with exact validation/sandbox error details
            onProgress?.Invoke("初次校验发现小问题，正在让 AI 自动修复...");
            string repairPrompt =
                "你刚才生成的组件未通过校验，错误信息如下：\n" + err1 +
                "\n\n请修复以上错误，严格重新输出两个独立代码块（第一个 ```json 放完整 manifest，第二个 ```js 放完整 logic.js），不要输出多余解释。\n原输出：\n" + call1.Content;
            var call2 = await CallAiChatAsync(ai, sysPrompt, repairPrompt, ct).ConfigureAwait(false);
            string err2 = "";
            if (call2.Success &&
                TryValidateRawBundle(call2.Content, out string m2, out string j2, out CustomWidgetManifest p2, out string s2, out err2))
            {
                return new AiWidgetGenerationResult
                {
                    Success = true,
                    SelfRepaired = true,
                    ManifestJson = m2,
                    LogicJs = j2,
                    ParsedManifest = p2,
                    SampleStateJson = s2
                };
            }

            return new AiWidgetGenerationResult
            {
                Success = false,
                Error = !call2.Success
                    ? ("初次校验未通过且自动修复请求失败：" + call2.Error)
                    : ("AI 生成及自动修复后仍未通过校验：" + (string.IsNullOrEmpty(err2) ? err1 : err2))
            };
        }

        private static bool TryValidateRawBundle(
            string raw,
            out string manifestJson,
            out string logicJs,
            out CustomWidgetManifest parsed,
            out string sampleStateJson,
            out string error)
        {
            parsed = null;
            sampleStateJson = "{}";
            if (!CustomWidgetProtocol.TryParseAiGeneratedBundle(raw, out manifestJson, out logicJs, out error))
                return false;

            var preParsed = CustomWidgetProtocol.ParseManifest(manifestJson, out string preErr);
            if (preParsed == null)
            {
                error = preErr;
                return false;
            }
            CustomWidgetProtocol.NormalizeAiManifest(preParsed);
            manifestJson = CustomWidgetProtocol.SerializeManifest(preParsed);

            if (!ValidateAndDryRun(manifestJson, logicJs, out parsed, out sampleStateJson, out List<string> errs))
            {
                error = string.Join("; ", errs);
                return false;
            }
            manifestJson = CustomWidgetProtocol.SerializeManifest(parsed);
            return true;
        }

        private sealed class AiHttpCallResult
        {
            public bool Success { get; set; }
            public string Content { get; set; }
            public string Error { get; set; }
        }

        private static async Task<AiHttpCallResult> CallAiChatAsync(AiConfig ai, string sysPrompt, string userPrompt, CancellationToken ct)
        {
            try
            {
                string model = DeepSeekTranslateService.ResolveModelName(ai, "standard");
                string endpoint = DeepSeekTranslateService.ResolveEndpoint(ai);
                var ser = new JavaScriptSerializer { MaxJsonLength = 4 * 1024 * 1024 };
                var payload = new Dictionary<string, object>
                {
                    { "model", model },
                    { "stream", false },
                    { "temperature", 0.25 },
                    { "max_tokens", 4096 },
                    { "messages", new object[]
                        {
                            new Dictionary<string, object> { { "role", "system" }, { "content", sysPrompt } },
                            new Dictionary<string, object> { { "role", "user" }, { "content", userPrompt } }
                        }
                    }
                };

                using var cts = CancellationTokenSource.CreateLinkedTokenSource(ct);
                cts.CancelAfter(TimeSpan.FromSeconds(60));
                using var req = new HttpRequestMessage(HttpMethod.Post, endpoint);
                if (!string.IsNullOrWhiteSpace(ai.ApiKey))
                    req.Headers.Authorization = new AuthenticationHeaderValue("Bearer", ai.ApiKey.Trim());
                req.Content = new StringContent(ser.Serialize(payload), Encoding.UTF8, "application/json");
                using var resp = await AiGenHttp.SendAsync(req, cts.Token).ConfigureAwait(false);
                string body = await resp.Content.ReadAsStringAsync().ConfigureAwait(false);
                if (!resp.IsSuccessStatusCode)
                {
                    string detail = TryExtractApiError(body);
                    int code = (int)resp.StatusCode;
                    string hint = code == 401
                        ? "API Key 无效或已过期（HTTP 401）"
                        : code == 402
                            ? "账户余额不足（HTTP 402）"
                            : code == 429
                                ? "请求过于频繁或配额受限（HTTP 429）"
                                : ("AI 接口返回 HTTP " + code);
                    return new AiHttpCallResult
                    {
                        Success = false,
                        Error = string.IsNullOrEmpty(detail) ? hint : (hint + "：" + detail)
                    };
                }

                using var doc = JsonDocument.Parse(body);
                if (doc.RootElement.TryGetProperty("choices", out JsonElement choices) && choices.GetArrayLength() > 0)
                {
                    var first = choices[0];
                    if (first.TryGetProperty("message", out JsonElement msg) && msg.TryGetProperty("content", out JsonElement content))
                    {
                        string text = content.GetString() ?? "";
                        if (!string.IsNullOrWhiteSpace(text))
                            return new AiHttpCallResult { Success = true, Content = text };
                    }
                }
                return new AiHttpCallResult { Success = false, Error = "AI 接口返回空内容，请重试" };
            }
            catch (OperationCanceledException)
            {
                return new AiHttpCallResult
                {
                    Success = false,
                    Error = ct.IsCancellationRequested ? "已取消生成" : "AI 响应超时（超过 60 秒），请检查网络或稍后重试"
                };
            }
            catch (Exception ex)
            {
                DiagLog.Swallow("CustomWidgetStudioService.CallAiChatAsync", ex);
                return new AiHttpCallResult
                {
                    Success = false,
                    Error = "请求 AI 接口失败：" + DiagLog.Sanitize(ex.Message)
                };
            }
        }

        private static string TryExtractApiError(string body)
        {
            if (string.IsNullOrWhiteSpace(body)) return "";
            try
            {
                using var doc = JsonDocument.Parse(body);
                if (doc.RootElement.TryGetProperty("error", out JsonElement errObj))
                {
                    if (errObj.ValueKind == JsonValueKind.Object && errObj.TryGetProperty("message", out JsonElement msgEl))
                        return DiagLog.Sanitize(msgEl.GetString() ?? "");
                    if (errObj.ValueKind == JsonValueKind.String)
                        return DiagLog.Sanitize(errObj.GetString() ?? "");
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("CustomWidgetStudioService.TryExtractApiError", diagEx); }
            string trimmed = body.Trim();
            return DiagLog.Sanitize(trimmed.Length > 140 ? trimmed.Substring(0, 140) : trimmed);
        }
    }
}
