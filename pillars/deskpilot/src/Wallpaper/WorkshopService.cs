using System;
using System.Collections;
using System.Collections.Generic;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.IO.Compression;
using System.Linq;
using System.Net;
using System.Net.Http;
using System.Security.Cryptography;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;
using System.Threading.Tasks;
using System.Web.Script.Serialization;
using System.Windows;
using System.Windows.Media;
using System.Windows.Media.Imaging;

namespace DeskPilot
{
    public class WorkshopItem
    {
        public string Id { get; set; }
        public string Title { get; set; }
        public string ShortDescription { get; set; }
        public string PreviewUrl { get; set; }
        public string ThumbnailUrl { get; set; }
        public string WallpaperType { get; set; }
        public string Resolution { get; set; }
        public List<string> Tags { get; set; }
        public long FileSizeBytes { get; set; }
        public long Subscriptions { get; set; }
        public long Favorited { get; set; }
        public double StarRating { get; set; }
        public string WebUrl { get; set; }

        public WorkshopItem()
        {
            Tags = new List<string>();
        }
    }

    public class WorkshopPageResult
    {
        public List<WorkshopItem> Items { get; set; }
        public int CurrentPage { get; set; }
        public int TotalPages { get; set; }
        public int TotalCount { get; set; }
        public string Error { get; set; }

        public WorkshopPageResult()
        {
            Items = new List<WorkshopItem>();
            CurrentPage = 1;
            TotalPages = 1;
        }
    }

    public class WorkshopConfig
    {
        public string SteamUsername { get; set; }
        public string EncryptedPassword { get; set; }
        public bool RememberPassword { get; set; }
        public bool LoginVerified { get; set; }
        public string SteamCmdPath { get; set; }
        public string DownloadDir { get; set; }

        public WorkshopConfig()
        {
            SteamUsername = "";
            EncryptedPassword = "";
            RememberPassword = true;
            SteamCmdPath = "";
            DownloadDir = "";
        }
    }

    public class WorkshopProgress
    {
        public string Stage { get; set; }
        public int Percent { get; set; } // -1 = indeterminate
        public long DownloadedBytes { get; set; }
        public long TotalBytes { get; set; }
        public bool WaitingMobileConfirm { get; set; }
    }

    public class WorkshopPreviewFrame
    {
        public BitmapSource Image { get; set; }
        public int DelayMs { get; set; }
    }

    public class WorkshopPreviewMedia
    {
        public List<WorkshopPreviewFrame> Frames { get; set; }
        public bool IsAnimated { get; set; }
        public int PixelWidth { get; set; }
        public int PixelHeight { get; set; }
        public long RawBytes { get; set; }

        public WorkshopPreviewMedia()
        {
            Frames = new List<WorkshopPreviewFrame>();
        }
    }

    public class WorkshopRunResult
    {
        public bool Success { get; set; }
        public string Message { get; set; }
        public string OutputPath { get; set; }
        public bool NeedsLogin { get; set; }
        public bool NeedsGuardCode { get; set; }
        public bool Cancelled { get; set; }
    }

    internal static partial class WorkshopService
    {
        internal const string WallpaperEngineAppId = "431960";
        internal const string OfficialSteamCmdZipUrl = "https://steamcdn-a.akamaihd.net/client/installer/steamcmd.zip";

        private static readonly string ConfigPath = Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData),
            "DeskPilot", "WallpaperProfiles", "workshop.json");

        private static readonly string DefaultSteamCmdDir = Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData),
            "DeskPilot", "SteamCMD");

        private static readonly string DefaultDownloadDir = Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData),
            "DeskPilot", "WorkshopDownloads");

        private static readonly HttpClient Http = CreateHttpClient();
        private static readonly SemaphoreSlim ImageThrottle = new SemaphoreSlim(6, 6);
        private static readonly byte[] DpapiEntropy = Encoding.UTF8.GetBytes("DeskPilot.Workshop.SteamAuth.v1");

        private static HttpClient CreateHttpClient()
        {
            // .NET 8 SocketsHttpHandler uses OS TLS 1.2/1.3 and connection pooling natively.
            var handler = new HttpClientHandler
            {
                AutomaticDecompression = DecompressionMethods.GZip | DecompressionMethods.Deflate,
                UseProxy = true
            };
            var client = new HttpClient(handler);
            client.Timeout = TimeSpan.FromSeconds(22);
            client.DefaultRequestHeaders.TryAddWithoutValidation("User-Agent",
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36");
            client.DefaultRequestHeaders.TryAddWithoutValidation("Accept-Language", "zh-CN,zh;q=0.9,en;q=0.8");
            return client;
        }

        internal static string ProtectSecret(string plain)
        {
            if (string.IsNullOrEmpty(plain)) return "";
            try
            {
                byte[] raw = Encoding.UTF8.GetBytes(plain);
                byte[] enc = ProtectedData.Protect(raw, DpapiEntropy, DataProtectionScope.CurrentUser);
                return Convert.ToBase64String(enc);
            }
            catch { return ""; }
        }

        internal static string UnprotectSecret(string encrypted)
        {
            if (string.IsNullOrWhiteSpace(encrypted)) return "";
            try
            {
                byte[] enc = Convert.FromBase64String(encrypted.Trim());
                byte[] raw = ProtectedData.Unprotect(enc, DpapiEntropy, DataProtectionScope.CurrentUser);
                return Encoding.UTF8.GetString(raw);
            }
            catch { return ""; }
        }

        internal static WorkshopConfig LoadConfig()
        {
            var cfg = new WorkshopConfig();
            try
            {
                if (File.Exists(ConfigPath))
                {
                    var map = WallpaperSettings.Read(ConfigPath);
                    cfg.SteamUsername = WallpaperSettings.Text(map, "steamUsername").Trim();
                    cfg.EncryptedPassword = WallpaperSettings.Text(map, "encryptedPassword").Trim();
                    cfg.RememberPassword = !map.ContainsKey("rememberPassword") || Convert.ToBoolean(map["rememberPassword"]);
                    cfg.LoginVerified = map.ContainsKey("loginVerified") && Convert.ToBoolean(map["loginVerified"]);
                    cfg.SteamCmdPath = WallpaperSettings.Text(map, "steamCmdPath").Trim();
                    cfg.DownloadDir = WallpaperSettings.Text(map, "downloadDir").Trim();
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("WorkshopService.LoadConfig", diagEx); }
            if (string.IsNullOrWhiteSpace(cfg.DownloadDir))
                cfg.DownloadDir = DefaultDownloadDir;
            if (!cfg.LoginVerified && !string.IsNullOrWhiteSpace(cfg.SteamUsername))
            {
                string exe = ResolveSteamCmdPath(cfg);
                if (HasCachedSteamToken(exe, cfg.SteamUsername))
                    cfg.LoginVerified = true;
            }
            return cfg;
        }

        internal static bool HasCachedSteamToken(WorkshopConfig cfg)
        {
            if (cfg == null || string.IsNullOrWhiteSpace(cfg.SteamUsername)) return false;
            return HasCachedSteamToken(ResolveSteamCmdPath(cfg), cfg.SteamUsername);
        }

        internal static bool HasCachedSteamToken(string steamCmdExe, string username)
        {
            if (string.IsNullOrWhiteSpace(steamCmdExe) || string.IsNullOrWhiteSpace(username)) return false;
            try
            {
                string cmdDir = Path.GetDirectoryName(steamCmdExe);
                if (string.IsNullOrEmpty(cmdDir)) return false;
                string vdfPath = Path.Combine(cmdDir, @"config\config.vdf");
                if (!File.Exists(vdfPath)) return false;
                string raw = File.ReadAllText(vdfPath, Encoding.UTF8);
                return HasCachedTokenInVdf(raw, username.Trim());
            }
            catch { return false; }
        }

        internal static bool HasCachedTokenInVdf(string vdfContent, string username)
        {
            if (string.IsNullOrWhiteSpace(vdfContent) || string.IsNullOrWhiteSpace(username)) return false;
            var cacheMatch = Regex.Match(vdfContent, @"""ConnectCache""\s*\{([\s\S]*?)\}", RegexOptions.IgnoreCase);
            if (!cacheMatch.Success) return false;
            if (!Regex.IsMatch(cacheMatch.Groups[1].Value, @"""[^""]{2,}""\s+""[^""]{16,}"""))
                return false;

            string escapedUser = Regex.Escape(username.Trim());
            if (Regex.IsMatch(vdfContent, @"""Accounts""\s*\{[\s\S]*?""" + escapedUser + @"""\s*\{", RegexOptions.IgnoreCase))
                return true;
            return false;
        }

        internal static bool IsIsolatedSteamCmdPath(string steamCmdExe)
        {
            if (string.IsNullOrWhiteSpace(steamCmdExe)) return false;
            try
            {
                string full = Path.GetFullPath(steamCmdExe).TrimEnd('\\');
                string defaultDir = Path.GetFullPath(DefaultSteamCmdDir).TrimEnd('\\');
                string appRuntime = Path.GetFullPath(Path.Combine(AppDomain.CurrentDomain.BaseDirectory, @"DeskPilotRuntime\SteamCMD")).TrimEnd('\\');
                string appLocal = Path.GetFullPath(Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "SteamCMD")).TrimEnd('\\');
                return full.StartsWith(defaultDir + "\\", StringComparison.OrdinalIgnoreCase)
                    || full.StartsWith(appRuntime + "\\", StringComparison.OrdinalIgnoreCase)
                    || full.StartsWith(appLocal + "\\", StringComparison.OrdinalIgnoreCase);
            }
            catch { return false; }
        }

        internal static void SignOutIsolatedAccount(WorkshopConfig cfg)
        {
            if (cfg == null) cfg = LoadConfig();
            string exe = ResolveSteamCmdPath(cfg);
            if (IsIsolatedSteamCmdPath(exe))
            {
                try
                {
                    string cmdDir = Path.GetDirectoryName(exe);
                    string vdfPath = Path.Combine(cmdDir, @"config\config.vdf");
                    if (File.Exists(vdfPath)) File.Delete(vdfPath);
                    foreach (string ssfn in Directory.GetFiles(cmdDir, "ssfn*"))
                    {
                        try { File.Delete(ssfn); } catch (Exception diagEx) { DiagLog.Swallow("WorkshopService.SignOutIsolatedAccount", diagEx); }
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("WorkshopService.SignOutIsolatedAccount", diagEx); }
            }
            cfg.SteamUsername = "";
            cfg.EncryptedPassword = "";
            cfg.LoginVerified = false;
            SaveConfig(cfg);
        }

        internal static void SaveConfig(WorkshopConfig cfg)
        {
            if (cfg == null) return;
            if (string.IsNullOrWhiteSpace(cfg.DownloadDir))
                cfg.DownloadDir = DefaultDownloadDir;
            var map = new Dictionary<string, object>
            {
                { "steamUsername", (cfg.SteamUsername ?? "").Trim() },
                { "encryptedPassword", cfg.RememberPassword ? (cfg.EncryptedPassword ?? "").Trim() : "" },
                { "rememberPassword", cfg.RememberPassword },
                { "loginVerified", cfg.LoginVerified },
                { "steamCmdPath", (cfg.SteamCmdPath ?? "").Trim() },
                { "downloadDir", cfg.DownloadDir.Trim() }
            };
            WallpaperSettings.Write(ConfigPath, map);
        }

        internal static string ResolveSteamCmdPath(WorkshopConfig cfg)
        {
            if (cfg != null && !string.IsNullOrWhiteSpace(cfg.SteamCmdPath) && File.Exists(cfg.SteamCmdPath))
                return cfg.SteamCmdPath;

            // Strictly isolated to DeskPilot's own sandbox directories so we NEVER share or overwrite
            // a host machine's existing Steam client or global C:\steamcmd / PATH installation.
            var candidates = new List<string>
            {
                Path.Combine(DefaultSteamCmdDir, "steamcmd.exe"),
                Path.Combine(AppDomain.CurrentDomain.BaseDirectory, @"DeskPilotRuntime\SteamCMD\steamcmd.exe"),
                Path.Combine(AppDomain.CurrentDomain.BaseDirectory, @"SteamCMD\steamcmd.exe")
            };
            foreach (string c in candidates)
            {
                try { if (!string.IsNullOrEmpty(c) && File.Exists(c)) return c; }
                catch (Exception diagEx) { DiagLog.Swallow("WorkshopService.ResolveSteamCmdPath", diagEx); }
            }

            return null;
        }

        internal static string GetDownloadRootDir()
        {
            return GetDownloadRootDir(LoadConfig());
        }

        internal static string GetDownloadRootDir(WorkshopConfig cfg)
        {
            string dir = (cfg != null && !string.IsNullOrWhiteSpace(cfg.DownloadDir))
                ? cfg.DownloadDir.Trim()
                : DefaultDownloadDir;
            return dir;
        }

        internal static string GetWorkshopContentDir(WorkshopConfig cfg)
        {
            return GetDownloadRootDir(cfg);
        }

        internal static string ExtractWorkshopId(string input)
        {
            if (string.IsNullOrWhiteSpace(input)) return null;
            string s = input.Trim();
            if (Regex.IsMatch(s, @"^\d{6,14}$")) return s;
            var m = Regex.Match(s, @"[?&]id=(\d{6,14})", RegexOptions.IgnoreCase);
            if (m.Success) return m.Groups[1].Value;
            m = Regex.Match(s, @"filedetails/(\d{6,14})", RegexOptions.IgnoreCase);
            if (m.Success) return m.Groups[1].Value;
            return null;
        }

        internal static string BuildBrowseUrl(string query, string sort, string typeTag, string resolutionTag, int page)
        {
            if (page < 1) page = 1;
            string browseSort = string.IsNullOrWhiteSpace(sort) ? "trend" : sort.Trim();
            var sb = new StringBuilder();
            sb.Append("https://steamcommunity.com/workshop/browse/?appid=").Append(WallpaperEngineAppId);
            sb.Append("&browsesort=").Append(Uri.EscapeDataString(browseSort));
            sb.Append("&section=readytouseitems");
            sb.Append("&actualsort=").Append(Uri.EscapeDataString(browseSort));
            sb.Append("&p=").Append(page);
            if (browseSort == "trend") sb.Append("&days=7");
            if (!string.IsNullOrWhiteSpace(query))
                sb.Append("&searchtext=").Append(Uri.EscapeDataString(query.Trim()));
            if (!string.IsNullOrWhiteSpace(typeTag) && !typeTag.Equals("all", StringComparison.OrdinalIgnoreCase))
                sb.Append("&requiredtags%5B%5D=").Append(Uri.EscapeDataString(typeTag.Trim()));
            if (!string.IsNullOrWhiteSpace(resolutionTag) && !resolutionTag.Equals("all", StringComparison.OrdinalIgnoreCase))
                sb.Append("&requiredtags%5B%5D=").Append(Uri.EscapeDataString(resolutionTag.Trim()));
            return sb.ToString();
        }

        internal static Task<WorkshopPageResult> BrowseAsync(string query, string sort, string typeTag, string resolutionTag, int page, CancellationToken ct)
        {
            return Task.Run(async delegate
            {
                var result = new WorkshopPageResult { CurrentPage = Math.Max(1, page) };
                try
                {
                    string url = BuildBrowseUrl(query, sort, typeTag, resolutionTag, page);
                    using (var req = new HttpRequestMessage(HttpMethod.Get, url))
                    using (var resp = await Http.SendAsync(req, ct).ConfigureAwait(false))
                    {
                        if (!resp.IsSuccessStatusCode)
                        {
                            result.Error = string.Format("Steam 创意工坊返回 HTTP {0}，请检查网络连接或系统代理。", (int)resp.StatusCode);
                            return result;
                        }
                        string html = await resp.Content.ReadAsStringAsync().ConfigureAwait(false);
                        return ParseBrowseHtml(html, page);
                    }
                }
                catch (OperationCanceledException)
                {
                    throw;
                }
                catch (Exception ex)
                {
                    result.Error = "连接 Steam 创意工坊失败：" + ex.Message + "（国内网络通常需先开启代理/加速工具）";
                    return result;
                }
            }, ct);
        }

        internal static WorkshopPageResult ParseBrowseHtml(string html, int requestedPage)
        {
            var result = new WorkshopPageResult { CurrentPage = Math.Max(1, requestedPage) };
            if (string.IsNullOrEmpty(html))
            {
                result.Error = "创意工坊返回内容为空。";
                return result;
            }

            var match = Regex.Match(html, @"<script[^>]*id=""valve-ssr-data""[^>]*>([\s\S]*?)</script>", RegexOptions.IgnoreCase);
            if (!match.Success)
            {
                result.Error = "未能从 Steam 页面解析到工坊数据（可能网络被拦截或页面结构变更）。";
                return result;
            }

            try
            {
                var ser = new JavaScriptSerializer { MaxJsonLength = 32 * 1024 * 1024 };
                var root = ser.DeserializeObject(match.Groups[1].Value) as IDictionary<string, object>;
                if (root == null)
                {
                    result.Error = "工坊数据格式异常。";
                    return result;
                }

                var rc = root.ContainsKey("renderContext") ? root["renderContext"] as IDictionary<string, object> : null;
                object qdObj = rc != null && rc.ContainsKey("queryData") ? rc["queryData"] : null;
                IDictionary<string, object> qd = qdObj as IDictionary<string, object>;
                if (qd == null && qdObj is string)
                    qd = ser.DeserializeObject((string)qdObj) as IDictionary<string, object>;

                var queries = qd != null && qd.ContainsKey("queries") ? qd["queries"] as IEnumerable : null;
                if (queries == null)
                {
                    result.Error = "未找到工坊列表数据。";
                    return result;
                }

                foreach (object qObj in queries)
                {
                    var q = qObj as IDictionary<string, object>;
                    if (q == null || !q.ContainsKey("state")) continue;
                    var state = q["state"] as IDictionary<string, object>;
                    if (state == null || !state.ContainsKey("data")) continue;
                    var data = state["data"] as IDictionary<string, object>;
                    if (data == null || !data.ContainsKey("results")) continue;

                    result.CurrentPage = Math.Max(1, ReadInt(data, "current_page", requestedPage));
                    result.TotalPages = Math.Max(1, ReadInt(data, "total_pages", 1));
                    result.TotalCount = Math.Max(0, ReadInt(data, "total_count", 0));

                    var list = data["results"] as IEnumerable;
                    if (list == null) break;

                    foreach (object itemObj in list)
                    {
                        var map = itemObj as IDictionary<string, object>;
                        if (map == null) continue;
                        string id = ReadStr(map, "publishedfileid");
                        if (string.IsNullOrEmpty(id)) continue;

                        string preview = ReadStr(map, "preview_url");
                        string thumb = preview;
                        if (!string.IsNullOrEmpty(preview) && preview.IndexOf('?') < 0)
                            thumb = preview + "?imw=320&imh=180&ima=fit&impolicy=Letterbox&imcolor=%23000000&letterbox=false";

                        var tags = new List<string>();
                        string wpType = "scene";
                        string resolution = "";
                        if (map.ContainsKey("tags") && map["tags"] is IEnumerable)
                        {
                            foreach (object tObj in (IEnumerable)map["tags"])
                            {
                                var tm = tObj as IDictionary<string, object>;
                                if (tm == null) continue;
                                string t = ReadStr(tm, "tag");
                                if (string.IsNullOrEmpty(t)) t = ReadStr(tm, "display_name");
                                if (string.IsNullOrEmpty(t)) continue;
                                tags.Add(t);
                                string tl = t.ToLowerInvariant();
                                if (tl == "scene") wpType = "scene";
                                else if (tl == "video") wpType = "video";
                                else if (tl == "web") wpType = "web";
                                else if (tl == "application") wpType = "application";
                                else if (string.IsNullOrEmpty(resolution) && (tl.Contains(" x ") || tl.Contains("4k") || tl.Contains("1080") || tl.Contains("1440") || tl.Contains("ultrawide")))
                                    resolution = t;
                            }
                        }

                        string title = ReadStr(map, "title");
                        if (string.IsNullOrEmpty(title)) title = "Workshop #" + id;

                        result.Items.Add(new WorkshopItem
                        {
                            Id = id,
                            Title = title,
                            ShortDescription = ReadStr(map, "short_description"),
                            PreviewUrl = preview,
                            ThumbnailUrl = thumb,
                            WallpaperType = wpType,
                            Resolution = resolution,
                            Tags = tags,
                            FileSizeBytes = ReadLong(map, "file_size", 0),
                            Subscriptions = ReadLong(map, "subscriptions", 0),
                            Favorited = ReadLong(map, "favorited", 0),
                            StarRating = ReadDouble(map, "star_rating", 0),
                            WebUrl = "https://steamcommunity.com/sharedfiles/filedetails/?id=" + id
                        });
                    }
                    break;
                }
            }
            catch (Exception ex)
            {
                result.Error = "解析工坊数据失败：" + ex.Message;
            }
            return result;
        }

        internal static string FormatBytes(long bytes)
        {
            if (bytes <= 0) return "";
            if (bytes < 1024) return bytes + " B";
            double kb = bytes / 1024.0;
            if (kb < 1024) return string.Format("{0:0.#} KB", kb);
            double mb = kb / 1024.0;
            if (mb < 1024) return string.Format("{0:0.#} MB", mb);
            return string.Format("{0:0.##} GB", mb / 1024.0);
        }

        internal static string FormatCount(long n)
        {
            if (n <= 0) return "0";
            if (n >= 10000) return string.Format("{0:0.#}万", n / 10000.0);
            return n.ToString(CultureInfo.InvariantCulture);
        }

        private static string ReadStr(IDictionary<string, object> d, string key)
        {
            object v;
            if (d == null || !d.TryGetValue(key, out v) || v == null) return "";
            return Convert.ToString(v, CultureInfo.InvariantCulture).Trim();
        }

        private static int ReadInt(IDictionary<string, object> d, string key, int fallback)
        {
            int n;
            return int.TryParse(ReadStr(d, key), NumberStyles.Integer, CultureInfo.InvariantCulture, out n) ? n : fallback;
        }

        private static long ReadLong(IDictionary<string, object> d, string key, long fallback)
        {
            long n;
            return long.TryParse(ReadStr(d, key), NumberStyles.Integer, CultureInfo.InvariantCulture, out n) ? n : fallback;
        }

        private static double ReadDouble(IDictionary<string, object> d, string key, double fallback)
        {
            double n;
            return double.TryParse(ReadStr(d, key), NumberStyles.Float, CultureInfo.InvariantCulture, out n) ? n : fallback;
        }
    }
}
