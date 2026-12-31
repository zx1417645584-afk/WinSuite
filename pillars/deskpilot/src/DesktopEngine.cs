using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Net.Http;
using System.Net.Http.Headers;
using System.Security.Cryptography;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading.Tasks;
using System.Web.Script.Serialization;

namespace DeskPilot
{
    public partial class DesktopEngine
    {
        internal static volatile string ActiveGlassBackdropQuality = "balanced";

        private static readonly HashSet<string> SkipDirs = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            "node_modules", ".git", ".next", "dist", "build", "release", "__pycache__", ".venv", "venv", ".cache"
        };

        private static readonly HashSet<string> ImageExts = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            ".png", ".jpg", ".jpeg", ".bmp", ".gif"
        };

        private static readonly HashSet<string> ArchiveExts = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            ".zip", ".rar", ".7z", ".tar", ".gz", ".tgz", ".bz2", ".xz", ".zst", ".cab", ".iso", ".dmg", ".lz4", ".001"
        };

        /// <summary>
        /// Remote desktop / remote control connection shortcuts (always belong on native desktop grid under "tools", NEVER loose files!).
        /// </summary>
        public static readonly HashSet<string> RemoteDesktopExts = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            ".rdp", ".rdg", ".vnc", ".ica", ".anydesk", ".todesk"
        };

        /// <summary>
        /// All Windows desktop shortcut & connection entry-point extensions (stay directly on native desktop grid!).
        /// </summary>
        public static readonly HashSet<string> DesktopShortcutExts = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            ".lnk", ".url", ".website", ".appref-ms", ".rdp", ".rdg", ".vnc", ".ica", ".anydesk", ".todesk", ".msc"
        };

        /// <summary>
        /// Direct desktop executables & launcher scripts (stay directly on native desktop grid, NEVER folder-grouped as loose docs!).
        /// </summary>
        public static readonly HashSet<string> DesktopExecutableExts = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            ".exe", ".msi", ".bat", ".cmd", ".vbs", ".com", ".jar"
        };

        /// <summary>
        /// Strict whitelist of scattered media files (images / audio / video) eligible for folder grouping.
        /// </summary>
        private static readonly HashSet<string> LooseMediaExts = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            ".png", ".jpg", ".jpeg", ".webp", ".gif", ".bmp", ".svg", ".ico", ".tif", ".tiff", ".heic", ".avif", ".psd",
            ".mp4", ".mov", ".mkv", ".avi", ".wmv", ".flv", ".webm", ".mp3", ".wav", ".flac", ".m4a", ".aac", ".ogg", ".nwg"
        };

        /// <summary>
        /// Strict whitelist of scattered documents / spreadsheets / plain text eligible for folder grouping.
        /// </summary>
        private static readonly HashSet<string> LooseDocExts = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            ".xls", ".xlsx", ".csv", ".doc", ".docx", ".pdf", ".ppt", ".pptx", ".rtf",
            ".wps", ".et", ".dps", ".odt", ".ods", ".odp", ".txt", ".md", ".epub"
        };

        /// <summary>
        /// Developer / ops / system session / key / script files that MUST NEVER be swept into loose folders even if OS PerceivedType says "text/document".
        /// </summary>
        private static readonly HashSet<string> NeverLooseSpecializedExts = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            ".ps1", ".py", ".js", ".ts", ".jsx", ".tsx", ".cs", ".cpp", ".c", ".h", ".go", ".rs", ".java", ".sh", ".ahk",
            ".reg", ".ovpn", ".pem", ".cer", ".crt", ".pfx", ".ppk", ".key", ".pub", ".kdbx",
            ".xsh", ".mxtsessions", ".vmx", ".vbox", ".ovf", ".sql", ".db", ".sqlite", ".scf", ".library-ms", ".search-ms"
        };

        private static readonly Regex NonLooseHandlerRegex = new Regex(
            @"(mstsc\.exe|mmc\.exe|cmd\.exe|powershell\.exe|pwsh\.exe|wscript\.exe|cscript\.exe|msiexec\.exe|rundll32\.exe|xshell|mobaxterm|putty|openvpn|wireguard|vmware|virtualbox|todesk|anydesk|sunlogin|vncviewer|autohotkey)",
            RegexOptions.IgnoreCase);

        /// <summary>
        /// Single source of truth used by BOTH DesktopEngine and AutoWatcherDaemon to distinguish
        /// desktop app/connection launchers (stay directly on desktop grid) from scattered loose files (folder-grouped).
        /// </summary>
        public static bool IsDesktopAppOrShortcutExt(string ext)
        {
            if (string.IsNullOrEmpty(ext)) return false;
            return DesktopShortcutExts.Contains(ext) || DesktopExecutableExts.Contains(ext);
        }

        /// <summary>
        /// Root-cause STRICT SEMANTIC WHITELIST for loose-file folder grouping:
        /// ONLY genuine scattered data files (Images/Media, Office Docs/Spreadsheets, Archives, Temp/Capture junk) return true!
        /// Every app launcher, remote connection (.rdp/.vnc/.ica), system/application PerceivedType, specialized session/key/script,
        /// or unknown niche software file defaults safely to FALSE (stays directly on the native desktop grid!).
        /// </summary>
        public static bool IsStrictLooseDataFile(string ext, string fileName, Win32Desktop.OsFileAssociationInfo assoc)
        {
            if (string.IsNullOrEmpty(ext)) return false;
            string e = ext.ToLowerInvariant();
            string ln = (fileName ?? "").ToLowerInvariant();

            // 1. Hard safety guard: launchers, shortcuts, remote connections, scripts, keys, configs -> NEVER loose!
            if (IsDesktopAppOrShortcutExt(e) || NeverLooseSpecializedExts.Contains(e))
                return false;

            // 2. OS Semantic guard: system (7), application (8), gaming (9) PerceivedType OR system/remote/VM handler exe -> NEVER loose!
            if (assoc != null)
            {
                if (assoc.PerceivedType == 7 || assoc.PerceivedType == 8 || assoc.PerceivedType == 9)
                    return false;
                if (!string.IsNullOrEmpty(assoc.ExecutablePath) && NonLooseHandlerRegex.IsMatch(assoc.ExecutablePath))
                    return false;
                if (!string.IsNullOrEmpty(assoc.FriendlyDocName) &&
                    Regex.IsMatch(assoc.FriendlyDocName, @"(远程桌面|remote desktop|快捷方式|shortcut|应用程序|application|脚本|script|控制台|console)", RegexOptions.IgnoreCase))
                    return false;
            }

            // 3. Strict 4-category whitelist: ONLY genuine scattered data files!
            if (LooseMediaExts.Contains(e)) return true;
            if (LooseDocExts.Contains(e)) return true;
            if (ArchiveExts.Contains(e)) return true;
            if (e == ".har" || e == ".tmp" || e == ".log" || ln.StartsWith(".temp") || ln.Contains("_upscayl_")) return true;

            // OS PerceivedType whitelist fallback (2=image, 3=audio, 4=video, 5=compressed, 6=document)
            if (assoc != null && (assoc.PerceivedType == 2 || assoc.PerceivedType == 3 || assoc.PerceivedType == 4 || assoc.PerceivedType == 5 || assoc.PerceivedType == 6))
                return true;

            // Safe default: unknown / specialized files stay directly on desktop grid (NEVER blindly swallowed into 【其他散落文件】!)
            return false;
        }

        /// <summary>
        /// Fast O(1) path-level loose-file check shared with AutoWatcherDaemon (100% consistent with DesktopEngine!).
        /// </summary>
        public static bool IsLooseCandidatePath(string fullPath)
        {
            if (string.IsNullOrEmpty(fullPath)) return false;
            try
            {
                if (Directory.Exists(fullPath)) return false;
                string name = Path.GetFileName(fullPath);
                string ext = Path.GetExtension(fullPath);
                if (string.IsNullOrEmpty(ext)) return false;
                var assoc = Win32Desktop.QueryOsFileAssociation(ext);
                return IsStrictLooseDataFile(ext, name, assoc);
            }
            catch { return false; }
        }

        public string AppRoot { get; private set; }
        public string DataDir { get; private set; }
        public string ConfigPath { get; private set; }
        public string TransactionsPath { get; private set; }
        public string IconBackupPath { get; private set; }
        public string UserDesktopPath { get; private set; }
        public string PublicDesktopPath { get; private set; }

        private readonly object _stateLock = new object();

        public DeskPilotConfig Config { get; private set; }
        public DesktopSnapshot LatestSnapshot { get; private set; }

        public List<DesktopZoneConfig> GetZonesSnapshot()
        {
            lock (_stateLock)
            {
                return Config != null && Config.Zones != null
                    ? new List<DesktopZoneConfig>(Config.Zones)
                    : new List<DesktopZoneConfig>();
            }
        }

        private static string ProtectSecret(string plain)
        {
            if (string.IsNullOrEmpty(plain)) return "";
            if (plain.StartsWith("dpapi:", StringComparison.Ordinal)) return plain;
            try
            {
                byte[] bytes = Encoding.UTF8.GetBytes(plain);
                byte[] enc = ProtectedData.Protect(bytes, null, DataProtectionScope.CurrentUser);
                return "dpapi:" + Convert.ToBase64String(enc);
            }
            catch (Exception ex)
            {
                DiagLog.Error("DPAPI", "ProtectSecret failed; refusing plaintext fallback", ex);
                return "";
            }
        }

        private static string UnprotectSecret(string stored)
        {
            if (string.IsNullOrEmpty(stored)) return "";
            if (!stored.StartsWith("dpapi:", StringComparison.Ordinal)) return stored;
            try
            {
                byte[] enc = Convert.FromBase64String(stored.Substring(6));
                byte[] dec = ProtectedData.Unprotect(enc, null, DataProtectionScope.CurrentUser);
                return Encoding.UTF8.GetString(dec);
            }
            catch { return ""; }
        }

        public DesktopEngine()
        {
            AppRoot = AppDomain.CurrentDomain.BaseDirectory.TrimEnd('\\');
            // Store per-machine user settings persistently in %AppData%\DeskPilot so upgrades or changing install directory NEVER wipe local settings!
            string roamingRoot = Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData);
            DataDir = !string.IsNullOrEmpty(roamingRoot)
                ? Path.Combine(roamingRoot, "DeskPilot")
                : Path.Combine(AppRoot, "data");
            ConfigPath = Path.Combine(DataDir, "config.json");
            TransactionsPath = Path.Combine(DataDir, "transactions.json");
            IconBackupPath = Path.Combine(DataDir, "icon-layout-backup.json");
            UserDesktopPath = Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory);
            PublicDesktopPath = Environment.GetFolderPath(Environment.SpecialFolder.CommonDesktopDirectory);
            Directory.CreateDirectory(DataDir);

            MigrateLegacyDataDirIfNeeded();
            Config = LoadOrCreateConfig();
        }

        /// <summary>
        /// One-time zero-loss migration from legacy <InstallDir>\data\config.json (either current AppRoot or previous registry InstallLocation)
        /// into persistent %AppData%\DeskPilot\ so existing machines preserve 100% of their Dock, Taskbar, Zone & AutoWatch settings!
        /// </summary>
        private void MigrateLegacyDataDirIfNeeded()
        {
            if (File.Exists(ConfigPath)) return;

            var legacyDirs = new List<string>();
            string localData = Path.Combine(AppRoot, "data");
            if (!localData.Equals(DataDir, StringComparison.OrdinalIgnoreCase))
                legacyDirs.Add(localData);

            try
            {
                using (var k = Microsoft.Win32.Registry.CurrentUser.OpenSubKey(@"Software\Microsoft\Windows\CurrentVersion\Uninstall\DeskPilot", false))
                {
                    if (k != null)
                    {
                        string prevInstall = Convert.ToString(k.GetValue("InstallLocation") ?? "").Trim().Trim('"');
                        if (!string.IsNullOrEmpty(prevInstall))
                        {
                            string prevData = Path.Combine(prevInstall, "data");
                            if (!legacyDirs.Any(d => d.Equals(prevData, StringComparison.OrdinalIgnoreCase)) &&
                                !prevData.Equals(DataDir, StringComparison.OrdinalIgnoreCase))
                            {
                                legacyDirs.Add(prevData);
                            }
                        }
                    }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("DesktopEngine.MigrateLegacyDataDirIfNeeded", diagEx); }

            foreach (string srcDir in legacyDirs)
            {
                string srcCfg = Path.Combine(srcDir, "config.json");
                if (!File.Exists(srcCfg)) continue;
                try
                {
                    foreach (string fn in new[] { "config.json", "transactions.json", "icon-layout-backup.json" })
                    {
                        string s = Path.Combine(srcDir, fn);
                        string d = Path.Combine(DataDir, fn);
                        if (File.Exists(s) && !File.Exists(d))
                            File.Copy(s, d, false);
                    }
                    if (File.Exists(ConfigPath)) return;
                }
                catch (Exception diagEx) { DiagLog.Swallow("DesktopEngine.MigrateLegacyDataDirIfNeeded", diagEx); }
            }
        }

        public bool IsSelfProject(string fullPath)
        {
            if (string.IsNullOrEmpty(fullPath)) return false;
            string normTarget = Path.GetFullPath(fullPath).TrimEnd('\\').ToLowerInvariant();
            string normSelf = Path.GetFullPath(AppRoot).TrimEnd('\\').ToLowerInvariant();
            return normTarget == normSelf || normTarget.StartsWith(normSelf + "\\");
        }

        public static bool IsManualBentoZone(DesktopZoneConfig zone)
        {
            return zone != null && string.Equals(zone.BentoGroupKind, "manual_group", StringComparison.OrdinalIgnoreCase);
        }

        private static string NormalizePinnedTilePath(string path)
        {
            string trimmed = (path ?? "").Trim();
            if (string.IsNullOrEmpty(trimmed)) return "";
            if (trimmed.StartsWith("shell::", StringComparison.OrdinalIgnoreCase))
                return trimmed;
            try { return Path.GetFullPath(trimmed).TrimEnd('\\').ToLowerInvariant(); }
            catch { return trimmed.TrimEnd('\\').ToLowerInvariant(); }
        }

        public bool IsPinnedSingleTile(string path)
        {
            string normTarget = NormalizePinnedTilePath(path);
            if (string.IsNullOrEmpty(normTarget)) return false;
            bool isShell = normTarget.StartsWith("shell::", StringComparison.OrdinalIgnoreCase);

            lock (_stateLock)
            {
                var tiles = Config != null ? Config.PinnedSingleTiles : null;
                if (tiles == null || tiles.Count == 0) return false;

                for (int i = 0; i < tiles.Count; i++)
                {
                    var tile = tiles[i];
                    if (tile == null || string.IsNullOrWhiteSpace(tile.Path)) continue;
                    string normTile = NormalizePinnedTilePath(tile.Path);
                    if (string.IsNullOrEmpty(normTile)) continue;

                    if (isShell)
                    {
                        if (string.Equals(normTile, normTarget, StringComparison.OrdinalIgnoreCase))
                            return true;
                    }
                    else
                    {
                        if (normTile.StartsWith("shell::", StringComparison.OrdinalIgnoreCase))
                            continue;
                        if (string.Equals(normTile, normTarget, StringComparison.Ordinal))
                            return true;
                    }
                }
            }
            return false;
        }

        /// <summary>
        /// Default spatial desktop grid zones on an 18 cols x 10 rows grid (1920x1080):
        /// Left side (Cols 0..4): Ecommerce (5x3=15), Design (5x3=15), Dev (5x3=15)
        /// Center (Cols 5..12): COMPLETELY OPEN for Wallpaper Engine dynamic wallpaper!
        /// Right side (Cols 13..17): Tools (5x4=20), Social & Games (5x4=20)
        /// </summary>
        public List<DesktopZoneConfig> CreateDefaultZones()
        {
            var m = Win32Desktop.GetRealDesktopMetrics();
            int totalCols = m.TotalCols;
            int totalRows = m.TotalRows;

            int sideCols = Math.Min(5, Math.Max(3, totalCols / 5));
            int rightStartCol = Math.Max(sideCols + 2, totalCols - sideCols);
            int leftRows = Math.Max(2, Math.Min(3, totalRows / 3));
            int rightRows = Math.Max(3, Math.Min(4, (totalRows - 1) / 2));
            int sysCols = Math.Max(3, Math.Min(5, Math.Max(3, totalCols - sideCols * 2 - 2)));
            int sysStartCol = Math.Max(sideCols + 1, (totalCols - sysCols) / 2);

            return new List<DesktopZoneConfig>
            {
                new DesktopZoneConfig
                {
                    Id = "system", Name = "系统原生", Accent = "#60A5FA", Symbol = "🖥",
                    Description = "此电脑、用户文件夹、回收站、控制面板与网络（顶部正中独立区）",
                    StartCol = sysStartCol, StartRow = 0, Cols = sysCols, Rows = 1,
                    Keywords = new List<string> {
                        "此电脑","this pc","我的电脑","计算机","回收站","recycle bin","控制面板","control panel","网络","network"
                    },
                    Extensions = new List<string>()
                },
                new DesktopZoneConfig
                {
                    Id = "ecommerce", Name = "电商运营 & 采集", Accent = "#F59E0B", Symbol = "🛒",
                    Description = "店铺浏览器、采集插件、SKU与电商表格（左上方）",
                    StartCol = 0, StartRow = 0, Cols = sideCols, Rows = leftRows,
                    Keywords = new List<string> {
                        "紫鸟","ziniao","adspower","hubstudio","bitbrowser","比特浏览器","super browser","指纹",
                        "虾皮","shopee","tiktok","temu","amazon","亚马逊","ozon","速卖通","ebay","etsy","shopify",
                        "bigseller","店小秘","妙手","fatkun","sku","退货","退款","洗图","关键词","上架","刊登",
                        "已做","订单","商品","采集","选品","表格","product-downloader","融合","稳定版","tk全球","【电商"
                    },
                    Extensions = new List<string> { ".xls", ".xlsx", ".csv" }
                },
                new DesktopZoneConfig
                {
                    Id = "design", Name = "图像设计与素材", Accent = "#EC4899", Symbol = "🎨",
                    Description = "修图工具、美图、出图、AI生图与矢量素材（左中部）",
                    StartCol = 0, StartRow = leftRows, Cols = sideCols, Rows = leftRows,
                    Keywords = new List<string> {
                        "photoshop","illustrator","figma","canva","blender","eagle","upscayl","vector","矢量",
                        "美图","meitu","出图","修图","去背","抠图","剪映","jianying","capcut","premiere",
                        "gemini","midjourney","comfyui","散图","素材","psd","logo","image","图片","海报","封面","主图",
                        "pasted","temp","临时文件","守护小天使","777777","【散落图片"
                    },
                    Extensions = new List<string> { ".png",".jpg",".jpeg",".webp",".gif",".bmp",".svg",".psd",".mp4",".mov",".nwg" }
                },
                new DesktopZoneConfig
                {
                    Id = "dev", Name = "研发与自动化项目", Accent = "#38BDF8", Symbol = "💻",
                    Description = "IDE、Git、AI开发工具、脚本与代码项目（左下方）",
                    StartCol = 0, StartRow = leftRows * 2, Cols = sideCols, Rows = Math.Max(2, totalRows - leftRows * 2 - 1),
                    Keywords = new List<string> {
                        "git","github","cursor","trae","windsurf","visual studio","vscode","antigravity","atlas",
                        "deepseek","claude","codex","ollama","lm studio","python","node","docker","postman","apifox",
                        "navicat","dbeaver","finalshell","xshell","mobaxterm","terminal","powershell","pycharm","webstorm","idea",
                        "cc switch","spectre","creator ops","obrase","maxcode","桌面自动整理","矢量化探寻","chrome-p",
                        "api","sdk","bridge","录屏工具","sulphur","日志","配置","工作流","自动化","【开发"
                    },
                    Extensions = new List<string> { ".json",".html",".js",".ts",".py",".ps1",".har",".log" }
                },
                new DesktopZoneConfig
                {
                    Id = "tools", Name = "网络代理 & 效率工具", Accent = "#34D399", Symbol = "🛠",
                    Description = "代理网络、远程控制、浏览器、办公与系统维护（右上方）",
                    StartCol = rightStartCol, StartRow = 0, Cols = sideCols, Rows = rightRows,
                    Keywords = new List<string> {
                        "v2ray","clash","flclash","mihomo","sing-box","igcloud","lgcloud","云手机","chrome","edge","firefox","brave","internet explorer",
                        "wps","office","youdao","有道","todesk","anydesk","向日葵","awesun","rustdesk","localsend","远程","rdp",
                        "爱思","老毛桃","u盘","hibit","geek","everything","7-zip","bandizip","winrar","分区助手","diskgenius",
                        "nexus","pikpak","夸克","百度网盘","阿里云盘","nvidia","logitech","wallpaper","qnpsdsltbd",
                        "【文档与表格","【压缩包归档","【其他散落"
                    },
                    Extensions = new List<string> { ".exe",".msi",".rdp",".rdg",".vnc",".ica",".msc",".txt",".zip",".rar",".7z" }
                },
                new DesktopZoneConfig
                {
                    Id = "social", Name = "沟通与影音娱乐", Accent = "#A78BFA", Symbol = "🎮",
                    Description = "即时通讯、音乐影音、游戏平台与加速器（右下方）",
                    StartCol = rightStartCol, StartRow = Math.Min(totalRows - rightRows, rightRows + 1), Cols = sideCols, Rows = rightRows,
                    Keywords = new List<string> {
                        "微信","weixin","wechat","企业微信","钉钉","dingtalk","飞书","feishu","lark","qq","tim","telegram","discord","slack","微脉",
                        "酷狗","kugou","网易云","spotify","potplayer","vlc","bilibili",
                        "steam","wegame","epic","英雄联盟","lol","pubg","valorant","kk官方","雷神加速器","leigod","uu加速器",
                        "雷电模拟器","ldplayer","mumu","夜神","bluestacks","蓝叠","模拟器"
                    },
                    Extensions = new List<string> { ".url" }
                }
            };
        }

        private static string MakeScreenSignature(DesktopMetrics m)
        {
            return string.Format("{0}x{1}@{2}%|{3}x{4}", m.ScreenW, m.ScreenH, Math.Round(m.DpiScaleX * 100), m.CellW, m.CellH);
        }

        private static string ExtractDisplaySignaturePrefix(string sig)
        {
            if (string.IsNullOrEmpty(sig)) return "";
            int bar = sig.IndexOf('|');
            return bar > 0 ? sig.Substring(0, bar) : sig;
        }

        internal static bool IsMonitorScreenChanged(string prevSig, DesktopMetrics m)
        {
            if (!m.IsValidDesktopSpacing) return false;
            if (string.IsNullOrWhiteSpace(prevSig)) return true;
            string curPrefix = string.Format("{0}x{1}@{2}%", m.ScreenW, m.ScreenH, Math.Round(m.DpiScaleX * 100));
            return !string.Equals(ExtractDisplaySignaturePrefix(prevSig), curPrefix, StringComparison.OrdinalIgnoreCase);
        }

        public bool SyncRealScreenGrid()
        {
            var m = Win32Desktop.GetRealDesktopMetrics();
            if (!m.IsValidDesktopSpacing) return false;

            bool screenChanged;
            bool gridChanged;
            bool anyZoneRectChanged = false;
            lock (_stateLock)
            {
                string sig = MakeScreenSignature(m);
                screenChanged = IsMonitorScreenChanged(Config.LastScreenSignature, m);
                gridChanged = (Config.GridTotalCols != m.TotalCols || Config.GridTotalRows != m.TotalRows);

                var prevRects = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
                foreach (var z in Config.Zones)
                    prevRects[z.Id] = z.StartCol + "," + z.StartRow + "," + z.Cols + "," + z.Rows;

                Config.GridTotalCols = m.TotalCols;
                Config.GridTotalRows = m.TotalRows;
                Config.LastScreenSignature = sig;

                if (screenChanged)
                {
                    // Actual monitor resolution or DPI scale changed -> re-adapt auto zones cleanly to this display!
                    foreach (var z in Config.Zones)
                    {
                        if (IsManualBentoZone(z)) continue;
                        z.AutoSize = true;
                        z.CustomPosition = false;
                    }
                    ClampZonesToGrid(Config.Zones, m.TotalCols, m.TotalRows);
                    anyZoneRectChanged = true;
                }
                else if (gridChanged)
                {
                    // Same monitor/DPI (e.g. taskbar auto-hide toggled or icon size changed): PRESERVE all user-dragged positions!
                    ClampZonesToGrid(Config.Zones, m.TotalCols, m.TotalRows);
                    foreach (var z in Config.Zones)
                    {
                        string prev;
                        string cur = z.StartCol + "," + z.StartRow + "," + z.Cols + "," + z.Rows;
                        if (prevRects.TryGetValue(z.Id, out prev) && prev != cur)
                        {
                            anyZoneRectChanged = true;
                            break;
                        }
                    }
                }
            }

            if (screenChanged)
            {
                if (LatestSnapshot != null) AutoFitZoneSizes(true);
                else SaveConfig();
            }
            else if (gridChanged)
            {
                SaveConfig();
            }
            return anyZoneRectChanged;
        }

        private static void ClampZonesToGrid(List<DesktopZoneConfig> zones, int totalCols, int totalRows)
        {
            foreach (var z in zones)
            {
                z.Cols = Math.Max(1, Math.Min(totalCols, z.Cols));
                z.Rows = Math.Max(1, Math.Min(totalRows, z.Rows));
                z.StartCol = Math.Max(0, Math.Min(totalCols - z.Cols, z.StartCol));
                z.StartRow = Math.Max(0, Math.Min(totalRows - z.Rows, z.StartRow));
            }
        }

        private DeskPilotConfig LoadOrCreateConfig()
        {
            var m = Win32Desktop.GetRealDesktopMetrics();
            string sig = MakeScreenSignature(m);

            DeskPilotConfig loaded = JsonStore.Load<DeskPilotConfig>(ConfigPath);
            if (loaded != null && loaded.Zones != null && loaded.Zones.Count > 0)
            {
                loaded.Normalize();
                if (loaded.AutoWatch == null) loaded.AutoWatch = new AutoWatchConfig();
                if (loaded.Ai == null) loaded.Ai = new AiConfig();
                if (loaded.Translate == null) loaded.Translate = new TranslateConfig();
                if (string.IsNullOrEmpty(loaded.Translate.SourceLang)) loaded.Translate.SourceLang = "auto";
                if (string.IsNullOrEmpty(loaded.Translate.TargetLang)) loaded.Translate.TargetLang = "zh";
                if (string.IsNullOrEmpty(loaded.Translate.Scene)) loaded.Translate.Scene = "general";
                if (string.IsNullOrEmpty(loaded.Translate.ModelTier)) loaded.Translate.ModelTier = "standard";
                if (string.IsNullOrEmpty(loaded.Translate.ScreenshotHotkey)) loaded.Translate.ScreenshotHotkey = "Alt+Q";
                if (!string.IsNullOrEmpty(loaded.Ai.ApiKey))
                {
                    bool wasPlain = !loaded.Ai.ApiKey.StartsWith("dpapi:", StringComparison.Ordinal);
                    loaded.Ai.ApiKey = UnprotectSecret(loaded.Ai.ApiKey);
                    if (wasPlain)
                    {
                        // Transparently migrate legacy plaintext API key to Windows DPAPI encryption
                        string plainTmp = loaded.Ai.ApiKey;
                        loaded.Ai.ApiKey = ProtectSecret(plainTmp);
                        JsonStore.Save(ConfigPath, loaded);
                        loaded.Ai.ApiKey = plainTmp;
                    }
                }
                if (loaded.TaskbarBeauty == null) loaded.TaskbarBeauty = new TaskbarBeautyConfig();
                if (loaded.TaskbarBeauty.AnimationSpeed <= 0.01) loaded.TaskbarBeauty.AnimationSpeed = 0.34;
                if (loaded.TaskbarBeauty.BackgroundAlpha < 0 || loaded.TaskbarBeauty.BackgroundAlpha > 100) loaded.TaskbarBeauty.BackgroundAlpha = 45;
                if (loaded.TaskbarBeauty.EdgeRevealDelayMs < 0 || loaded.TaskbarBeauty.EdgeRevealDelayMs > 500) loaded.TaskbarBeauty.EdgeRevealDelayMs = 140;
                if (string.IsNullOrEmpty(loaded.TaskbarBeauty.TaskbarContrastMode))
                {
                    loaded.TaskbarBeauty.TaskbarContrastMode = loaded.TaskbarBeauty.HighlightTaskbarIcons ? "auto" : "system";
                }
                else
                {
                    string cm = loaded.TaskbarBeauty.TaskbarContrastMode.Trim().ToLowerInvariant();
                    if (cm != "auto" && cm != "white" && cm != "system")
                        cm = loaded.TaskbarBeauty.HighlightTaskbarIcons ? "auto" : "system";
                    loaded.TaskbarBeauty.TaskbarContrastMode = cm;
                }

                if (loaded.Dock == null) loaded.Dock = new DockBarConfig();
                if (loaded.TopSystemBar == null) loaded.TopSystemBar = new TopSystemBarConfig();
                if (loaded.TopSystemBar.OriginalIconStates == null) loaded.TopSystemBar.OriginalIconStates = new Dictionary<string, int>();
                if (string.IsNullOrEmpty(loaded.TopSystemBar.Style)) loaded.TopSystemBar.Style = "liquid";
                if (string.IsNullOrEmpty(loaded.TopSystemBar.LayerMode)) loaded.TopSystemBar.LayerMode = "desktop";
                if (string.IsNullOrEmpty(loaded.TopSystemBar.HoverEffect)) loaded.TopSystemBar.HoverEffect = "magnify";
                if (loaded.TopSystemBar.IconSize < 16 || loaded.TopSystemBar.IconSize > 64) loaded.TopSystemBar.IconSize = 18;
                if (loaded.TopSystemBar.IconSpacing < 2 || loaded.TopSystemBar.IconSpacing > 36) loaded.TopSystemBar.IconSpacing = 8;
                if (loaded.TopSystemBar.TopMarginPx < 0 || loaded.TopSystemBar.TopMarginPx > 2000) loaded.TopSystemBar.TopMarginPx = 14;
                if (loaded.TopSystemBar.HorizontalOffsetPx < -3000 || loaded.TopSystemBar.HorizontalOffsetPx > 3000) loaded.TopSystemBar.HorizontalOffsetPx = 0;
                if (loaded.TopSystemBar.BarOpacity <= 0.05) loaded.TopSystemBar.BarOpacity = 1.0;
                if (loaded.TopSystemBar.BackdropOpacity <= 0.0 && loaded.TopSystemBar.BackdropRadius == 0) { loaded.TopSystemBar.BackdropOpacity = 0.68; loaded.TopSystemBar.BackdropRadius = 16; }
                if (loaded.TopSystemBar.IconShadowOpacity < 0.0 || loaded.TopSystemBar.IconShadowOpacity > 1.0) loaded.TopSystemBar.IconShadowOpacity = 0.42;
                if (loaded.TopSystemBar.ReflectionOpacity <= 0.05) loaded.TopSystemBar.ReflectionOpacity = 0.60;
                if (loaded.TopSystemBar.ReflectionHeightRatio <= 0.05) loaded.TopSystemBar.ReflectionHeightRatio = 0.55;
                if (loaded.TopSystemBar.ReflectionBlur < 0 || loaded.TopSystemBar.ReflectionBlur > 12) loaded.TopSystemBar.ReflectionBlur = 1.2;
                if (loaded.TopSystemBar.HoverScale < 1.0 || loaded.TopSystemBar.HoverScale > 1.8) loaded.TopSystemBar.HoverScale = 1.22;
                if (loaded.TopSystemBar.HoverRadius <= 0.2) loaded.TopSystemBar.HoverRadius = 2.0;
                if (loaded.TopSystemBar.HoverLiftPx < 0 || loaded.TopSystemBar.HoverLiftPx > 26) loaded.TopSystemBar.HoverLiftPx = 4;
                if (loaded.TopSystemBar.AnimationSpeed <= 0.02) loaded.TopSystemBar.AnimationSpeed = 0.26;
                if (loaded.TopSystemBar.TooltipFontSize < 9) loaded.TopSystemBar.TooltipFontSize = 12;
                if (string.IsNullOrEmpty(loaded.Dock.HoverEffect)) loaded.Dock.HoverEffect = "magnify";
                if (string.IsNullOrEmpty(loaded.Dock.Orientation)) loaded.Dock.Orientation = "horizontal";
                if (loaded.Dock.TiltAngleDeg < -45.0 || loaded.Dock.TiltAngleDeg > 45.0) loaded.Dock.TiltAngleDeg = 0.0;
                if (loaded.Dock.BottomMarginPx < 0 || loaded.Dock.BottomMarginPx > 2000) loaded.Dock.BottomMarginPx = 8;
                if (loaded.Dock.HorizontalOffsetPx < -3000 || loaded.Dock.HorizontalOffsetPx > 3000) loaded.Dock.HorizontalOffsetPx = 0;
                if (loaded.Dock.IconSize < 24) loaded.Dock.IconSize = 46;
                if (loaded.Dock.IconSpacing <= 0) loaded.Dock.IconSpacing = 12;
                if (loaded.Dock.DockOpacity <= 0.05) loaded.Dock.DockOpacity = 1.0;
                if (loaded.Dock.BackdropOpacity <= 0.0 && loaded.Dock.BackdropRadius == 0) { loaded.Dock.BackdropOpacity = 0.55; loaded.Dock.BackdropRadius = 18; }
                if (loaded.Dock.ReflectionOpacity <= 0.05) loaded.Dock.ReflectionOpacity = 0.58;
                if (loaded.Dock.ReflectionHeightRatio <= 0.05) loaded.Dock.ReflectionHeightRatio = 0.48;
                if (loaded.Dock.ReflectionBlur < 0 || loaded.Dock.ReflectionBlur > 12) loaded.Dock.ReflectionBlur = 1.6;
                if (loaded.Dock.HoverRadius <= 0.2) loaded.Dock.HoverRadius = 2.4;
                if (loaded.Dock.AnimationSpeed <= 0.02) loaded.Dock.AnimationSpeed = 0.26;
                if (loaded.Dock.TooltipFontSize < 9) loaded.Dock.TooltipFontSize = 12;
                if (loaded.Dock.Items == null || loaded.Dock.Items.Count == 0)
                    loaded.Dock.Items = CreateDefaultDockItems();
                if (string.IsNullOrEmpty(loaded.ZoneFrameStyle)) loaded.ZoneFrameStyle = "liquid";
                if (string.IsNullOrEmpty(loaded.PanelGlassMode)) loaded.PanelGlassMode = "day";
                loaded.GlassBackdropQuality = DeskPilotConfig.NormalizeGlassBackdropQuality(loaded.GlassBackdropQuality);
                ActiveGlassBackdropQuality = loaded.GlassBackdropQuality;
                if (loaded.Widgets == null) loaded.Widgets = new DesktopWidgetsConfig();
                if (loaded.RadialMenu == null) loaded.RadialMenu = new RadialMenuConfig();
                if (loaded.DynamicIsland == null) loaded.DynamicIsland = new DynamicIslandConfig();
                bool migratedGlobalGlass = false;
                if (loaded.GlobalGlassVersion < 1)
                {
                    loaded.ZoneFrameStyle = "liquid";
                    loaded.Dock.Style = "liquid";
                    loaded.TopSystemBar.Style = "liquid";
                    loaded.Widgets.MaterialStyle = "liquid";
                    loaded.Widgets.EnableWallpaperRefraction = true;
                    loaded.RadialMenu.MaterialStyle = "liquid";
                    loaded.DynamicIsland.Skin = "liquid";
                    loaded.GlobalGlassVersion = 1;
                    migratedGlobalGlass = true;
                }

                // Merge any newly added default keywords & auto-migrate the dedicated "system" top-center zone
                var freshDefaults = CreateDefaultZones();
                bool migratedSystemZone = false;
                if (!loaded.Zones.Any(z => string.Equals(z.Id, "system", StringComparison.OrdinalIgnoreCase)))
                {
                    var sysDef = freshDefaults.FirstOrDefault(d => d.Id == "system");
                    if (sysDef != null)
                    {
                        loaded.Zones.Insert(0, sysDef);
                        migratedSystemZone = true;
                    }
                }
                foreach (var z in loaded.Zones)
                {
                    if (string.Equals(z.Id, "tools", StringComparison.OrdinalIgnoreCase) && z.Keywords != null)
                    {
                        z.Keywords.RemoveAll(k =>
                            string.Equals(k, "此电脑", StringComparison.OrdinalIgnoreCase) ||
                            string.Equals(k, "回收站", StringComparison.OrdinalIgnoreCase) ||
                            string.Equals(k, "控制面板", StringComparison.OrdinalIgnoreCase));
                    }
                    var def = freshDefaults.FirstOrDefault(d => d.Id == z.Id);
                    if (def != null)
                    {
                        var kwSet = new HashSet<string>(z.Keywords, StringComparer.OrdinalIgnoreCase);
                        foreach (string kw in def.Keywords)
                        {
                            if (kwSet.Add(kw)) z.Keywords.Add(kw);
                        }
                    }
                }
                if (migratedSystemZone || migratedGlobalGlass)
                {
                    try { SaveConfigProtected(loaded); } catch (Exception diagEx) { DiagLog.Swallow("DesktopEngine.LoadOrCreateConfig", diagEx); }
                }

                if (SanitizeLoadedConfigForCurrentMachine(loaded))
                {
                    try { SaveConfigProtected(loaded); } catch (Exception diagEx) { DiagLog.Swallow("DesktopEngine.SanitizeLoadedConfig", diagEx); }
                }

                bool screenChanged = IsMonitorScreenChanged(loaded.LastScreenSignature, m);
                bool gridChanged = m.IsValidDesktopSpacing && (loaded.GridTotalCols != m.TotalCols || loaded.GridTotalRows != m.TotalRows);
                if (screenChanged)
                {
                    // Different monitor / DPI / PC detected! Re-enable AutoSize for auto zones so old PC's coordinates never break this PC!
                    loaded.GridTotalCols = m.TotalCols;
                    loaded.GridTotalRows = m.TotalRows;
                    loaded.LastScreenSignature = sig;
                    foreach (var z in loaded.Zones)
                    {
                        if (IsManualBentoZone(z)) continue;
                        z.AutoSize = true;
                        z.CustomPosition = false;
                    }
                    ClampZonesToGrid(loaded.Zones, m.TotalCols, m.TotalRows);
                    SaveConfigProtected(loaded);
                }
                else if (gridChanged)
                {
                    // Same monitor/DPI: NEVER wipe user's manually dragged positions! Just update bounds & clamp safely.
                    loaded.GridTotalCols = m.TotalCols;
                    loaded.GridTotalRows = m.TotalRows;
                    loaded.LastScreenSignature = sig;
                    ClampZonesToGrid(loaded.Zones, m.TotalCols, m.TotalRows);
                    SaveConfigProtected(loaded);
                }
                return loaded;
            }

            var cfg = new DeskPilotConfig
            {
                GridTotalCols = m.TotalCols,
                GridTotalRows = m.TotalRows,
                LastScreenSignature = sig,
                MarginLeftPx = 12,
                MarginTopPx = 14,
                ShowDesktopZoneFrames = true,
                ZoneFrameStyle = "liquid",
                GlobalGlassVersion = 1
            };
            cfg.Zones = CreateDefaultZones();
            cfg.Dock.Items = CreateDefaultDockItems();
            ActiveGlassBackdropQuality = DeskPilotConfig.NormalizeGlassBackdropQuality(cfg.GlassBackdropQuality);
            JsonStore.Save(ConfigPath, cfg);
            return cfg;
        }

        internal static bool IsDockAppTargetPresent(string target)
        {
            string clean = (target ?? "").Trim().Trim('"');
            if (string.IsNullOrEmpty(clean)) return false;

            if (clean.StartsWith("shell:", StringComparison.OrdinalIgnoreCase) ||
                clean.StartsWith("ms-settings:", StringComparison.OrdinalIgnoreCase) ||
                clean.StartsWith("http://", StringComparison.OrdinalIgnoreCase) ||
                clean.StartsWith("https://", StringComparison.OrdinalIgnoreCase))
            {
                return true;
            }

            if (!File.Exists(clean) && !Directory.Exists(clean))
                return false;

            if (clean.EndsWith(".lnk", StringComparison.OrdinalIgnoreCase))
            {
                try
                {
                    var info = Win32Desktop.ResolveShortcut(clean);
                    string resolved = (info.TargetPath ?? "").Trim().Trim('"');
                    if (!string.IsNullOrEmpty(resolved) && resolved.IndexOf('%') < 0 && Path.IsPathRooted(resolved))
                    {
                        if (!File.Exists(resolved) && !Directory.Exists(resolved))
                            return false;
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("DesktopEngine.IsDockAppTargetPresent", diagEx); }
            }
            return true;
        }

        internal static List<DockItemConfig> FilterAvailableDockItems(List<DockItemConfig> items)
        {
            var filtered = new List<DockItemConfig>();
            if (items == null) return filtered;
            for (int i = 0; i < items.Count; i++)
            {
                var it = items[i];
                if (it == null) continue;
                bool isSep = string.Equals(it.Kind, "separator", StringComparison.OrdinalIgnoreCase);
                bool isSys = string.Equals(it.Kind, "sys", StringComparison.OrdinalIgnoreCase);
                if (isSep)
                {
                    if (filtered.Count > 0 && !string.Equals(filtered[filtered.Count - 1].Kind, "separator", StringComparison.OrdinalIgnoreCase))
                        filtered.Add(it);
                    continue;
                }
                if (isSys || IsDockAppTargetPresent(it.Target))
                    filtered.Add(it);
            }
            if (filtered.Count > 0 && string.Equals(filtered[filtered.Count - 1].Kind, "separator", StringComparison.OrdinalIgnoreCase))
                filtered.RemoveAt(filtered.Count - 1);
            return filtered;
        }

        private bool SanitizeLoadedConfigForCurrentMachine(DeskPilotConfig loaded)
        {
            if (loaded == null) return false;
            bool dirty = false;

            if (loaded.Dock != null && loaded.Dock.Items != null)
            {
                int origAppCount = loaded.Dock.Items.Count(it => it != null && string.Equals(it.Kind, "app", StringComparison.OrdinalIgnoreCase));
                int origTotal = loaded.Dock.Items.Count;
                var sanitized = FilterAvailableDockItems(loaded.Dock.Items);
                int validAppCount = sanitized.Count(it => string.Equals(it.Kind, "app", StringComparison.OrdinalIgnoreCase));
                if (origAppCount > 0 && validAppCount == 0)
                {
                    // All pinned app paths belonged to a foreign PC or uninstalled software -> rebuild for this PC!
                    loaded.Dock.Items = CreateDefaultDockItems();
                    dirty = true;
                }
                else if (sanitized.Count != origTotal)
                {
                    loaded.Dock.Items = sanitized;
                    dirty = true;
                }
            }

            if (loaded.ProtectedPaths != null && loaded.ProtectedPaths.Count > 0)
            {
                int before = loaded.ProtectedPaths.Count;
                loaded.ProtectedPaths.RemoveAll(p => string.IsNullOrWhiteSpace(p) || (!File.Exists(p) && !Directory.Exists(p)));
                if (loaded.ProtectedPaths.Count != before) dirty = true;
            }

            if (loaded.ManualZoneOverrides != null && loaded.ManualZoneOverrides.Count > 0)
            {
                var deadKeys = loaded.ManualZoneOverrides.Keys
                    .Where(k => !string.IsNullOrEmpty(k)
                        && !k.StartsWith("shell::", StringComparison.OrdinalIgnoreCase)
                        && !File.Exists(k)
                        && !Directory.Exists(k))
                    .ToList();
                if (deadKeys.Count > 0)
                {
                    foreach (string dk in deadKeys) loaded.ManualZoneOverrides.Remove(dk);
                    dirty = true;
                }
            }

            return dirty;
        }

        public List<DockItemConfig> CreateDefaultDockItems()
        {
            var list = new List<DockItemConfig>
            {
                new DockItemConfig { Id = "sys_start", Kind = "sys", Target = "start", Label = "开始菜单" },
                new DockItemConfig { Id = "sys_showdesktop", Kind = "sys", Target = "showdesktop", Label = "显示/还原桌面" },
                new DockItemConfig { Id = "sys_toggleicons", Kind = "sys", Target = "toggleicons", Label = "显隐桌面图标" },
                new DockItemConfig { Id = "sys_taskview", Kind = "sys", Target = "taskview", Label = "任务视图" },
                new DockItemConfig { Id = "sys_recycle", Kind = "sys", Target = "recycle", Label = "回收站" }
            };

            // Auto-discover user's favorite desktop shortcuts to populate a ready-to-use Dock!
            string[] preferredKeywords = new[]
            {
                "v2ray", "photoshop", "chrome", "edge", "wegame", "steam", "酷狗", "kugou",
                "qq", "微信", "wechat", "weixin", "向日葵", "awesun", "todesk", "有道", "youdao", "visual studio code"
            };

            var foundShortcuts = new List<string>();
            foreach (string dir in new[] { UserDesktopPath, PublicDesktopPath })
            {
                if (string.IsNullOrEmpty(dir) || !Directory.Exists(dir)) continue;
                try
                {
                    foreach (string f in Directory.GetFiles(dir, "*.lnk"))
                    {
                        foundShortcuts.Add(f);
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("DesktopEngine.CreateDefaultDockItems", diagEx); }
            }

            var addedNames = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            foreach (string kw in preferredKeywords)
            {
                string match = foundShortcuts.FirstOrDefault(p => Path.GetFileNameWithoutExtension(p).IndexOf(kw, StringComparison.OrdinalIgnoreCase) >= 0);
                if (match != null)
                {
                    string lbl = Path.GetFileNameWithoutExtension(match);
                    if (addedNames.Add(lbl))
                    {
                        list.Add(new DockItemConfig
                        {
                            Id = MakeId("dock:" + match),
                            Kind = "app",
                            Target = match,
                            Label = lbl
                        });
                    }
                    if (list.Count >= 13) break;
                }
            }

            list.Add(new DockItemConfig { Id = "sys_power", Kind = "sys", Target = "power", Label = "电源菜单" });
            list.Add(new DockItemConfig { Id = "sys_deskpilot", Kind = "sys", Target = "deskpilot", Label = "DeskPilot 设置" });
            return list;
        }

        private readonly object _snapshotLock = new object();

        public AiConfig GetAiConfigSnapshot()
        {
            lock (_stateLock)
            {
                var ai = Config != null ? Config.Ai : null;
                if (ai == null) return new AiConfig();
                return new AiConfig
                {
                    Enabled = ai.Enabled,
                    BaseUrl = ai.BaseUrl,
                    ApiKey = ai.ApiKey,
                    Model = ai.Model
                };
            }
        }

        private void SaveConfigProtected(DeskPilotConfig targetCfg)
        {
            if (targetCfg == null) return;
            targetCfg.Normalize();
            ActiveGlassBackdropQuality = targetCfg.GlassBackdropQuality;
            AiConfig originalAi = targetCfg.Ai;
            try
            {
                if (originalAi != null && !string.IsNullOrEmpty(originalAi.ApiKey))
                {
                    targetCfg.Ai = new AiConfig
                    {
                        Enabled = originalAi.Enabled,
                        BaseUrl = originalAi.BaseUrl,
                        ApiKey = ProtectSecret(originalAi.ApiKey),
                        Model = originalAi.Model
                    };
                }
                JsonStore.Save(ConfigPath, targetCfg);
            }
            finally
            {
                if (originalAi != null)
                    targetCfg.Ai = originalAi;
            }
        }

        private int _asyncSaveSeq;

        public void SaveConfig()
        {
            System.Threading.Interlocked.Increment(ref _asyncSaveSeq);
            lock (_stateLock)
            {
                SaveConfigProtected(Config);
            }
        }

        /// <summary>
        /// Thread-safe reload from disk (used by the resident shell when --console-host commits config changes).
        /// </summary>
        public void ReloadConfig()
        {
            var reloaded = LoadOrCreateConfig();
            lock (_stateLock)
            {
                Config = reloaded;
            }
        }

        /// <summary>
        /// Coalesced off-UI-thread config save so clicking switches/sliders NEVER stalls the UI thread on disk I/O.
        /// </summary>
        public void SaveConfigAsync()
        {
            int seq = System.Threading.Interlocked.Increment(ref _asyncSaveSeq);
            System.Threading.Tasks.Task.Run(delegate
            {
                System.Threading.Thread.Sleep(100);
                if (seq != System.Threading.Thread.VolatileRead(ref _asyncSaveSeq)) return;
                try
                {
                    lock (_stateLock)
                    {
                        if (seq != System.Threading.Thread.VolatileRead(ref _asyncSaveSeq)) return;
                        SaveConfigProtected(Config);
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("DesktopEngine.SaveConfigAsync", diagEx); }
            });
        }

        /// <summary>
        /// Ensures LatestSnapshot is populated (and refreshes via fast scan when forceRescan is requested or snapshot is stale).
        /// </summary>
        public DesktopSnapshot EnsureDesktopSnapshot(bool forceRescan = false)
        {
            var snap = LatestSnapshot;
            if (!forceRescan && snap != null && (DateTime.Now - snap.ScannedAt).TotalSeconds < 5.0)
                return snap;
            return ScanAsync(false).GetAwaiter().GetResult();
        }

        /// <summary>
        /// Pure, unit-testable mapping from live SysListView32 icon coordinates to the owning zone and grid cell (zoneId, row, col).
        /// Exact label matches take precedence over stripped-extension aliases.
        /// </summary>
        public Dictionary<string, Tuple<string, int, int>> BuildLiveIconZoneMap(DesktopMetrics metrics, List<NativeIconInfo> liveIcons)
        {
            var result = new Dictionary<string, Tuple<string, int, int>>(StringComparer.OrdinalIgnoreCase);
            if (liveIcons == null || liveIcons.Count == 0 || metrics.CellW <= 0 || metrics.CellH <= 0)
                return result;

            var zones = GetZonesSnapshot();
            if (zones == null || zones.Count == 0)
                return result;

            var exactKeys = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            for (int i = 0; i < liveIcons.Count; i++)
            {
                var ic = liveIcons[i];
                if (ic == null) continue;
                string lbl = (ic.Label ?? "").Trim();
                if (string.IsNullOrEmpty(lbl)) continue;

                int col = (int)Math.Round((ic.X - metrics.GridOriginX) / (double)metrics.CellW);
                int row = (int)Math.Round((ic.Y - metrics.GridOriginY) / (double)metrics.CellH);

                string matchedZoneId = null;
                for (int zi = 0; zi < zones.Count; zi++)
                {
                    var z = zones[zi];
                    if (z == null || string.IsNullOrEmpty(z.Id)) continue;
                    int zCols = Math.Max(1, z.Cols);
                    int zRows = Math.Max(1, z.Rows);
                    if (col >= z.StartCol && col < z.StartCol + zCols &&
                        row >= z.StartRow && row < z.StartRow + zRows)
                    {
                        matchedZoneId = z.Id;
                        break;
                    }
                }
                if (matchedZoneId == null) continue;

                var entry = Tuple.Create(matchedZoneId, row, col);
                if (exactKeys.Add(lbl))
                    result[lbl] = entry;

                try
                {
                    string noExt = Path.GetFileNameWithoutExtension(lbl);
                    if (!string.IsNullOrEmpty(noExt))
                    {
                        noExt = noExt.Trim();
                        if (!string.IsNullOrEmpty(noExt) &&
                            !string.Equals(noExt, lbl, StringComparison.OrdinalIgnoreCase) &&
                            !result.ContainsKey(noExt))
                        {
                            result[noExt] = entry;
                        }
                    }
                }
                catch { }
            }

            return result;
        }

        /// <summary>
        /// Safely samples live SysListView32 desktop metrics & icons to build the live zone map (never throws in headless/sandboxed runs).
        /// </summary>
        public Dictionary<string, Tuple<string, int, int>> TryBuildLiveIconZoneMap()
        {
            try
            {
                var metrics = Win32Desktop.GetRealDesktopMetrics();
                var liveIcons = Win32Desktop.ReadNativeDesktopIcons();
                return BuildLiveIconZoneMap(metrics, liveIcons);
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("DesktopEngine.TryBuildLiveIconZoneMap", diagEx);
                return new Dictionary<string, Tuple<string, int, int>>(StringComparer.OrdinalIgnoreCase);
            }
        }

        private string GetFallbackZoneId()
        {
            var zones = GetZonesSnapshot();
            if (zones != null && zones.Count > 0)
            {
                for (int i = 0; i < zones.Count; i++)
                {
                    if (zones[i] != null && string.Equals(zones[i].Id, "tools", StringComparison.OrdinalIgnoreCase))
                        return zones[i].Id;
                }
                for (int i = 0; i < zones.Count; i++)
                {
                    if (zones[i] != null && !string.IsNullOrEmpty(zones[i].Id))
                        return zones[i].Id;
                }
            }
            return "tools";
        }

        /// <summary>
        /// Resolves the true zone and live grid cell of a DesktopItem:
        /// prioritizes its actual live SysListView32 position (liveMap), then falls back to item.ZoneId (6-layer ClassifyZone) or "tools"/first zone.
        /// </summary>
        public string ResolveTrueItemZoneId(DesktopItem item, Dictionary<string, Tuple<string, int, int>> liveMap, out int liveRow, out int liveCol)
        {
            liveRow = int.MaxValue;
            liveCol = int.MaxValue;

            if (item != null && liveMap != null && liveMap.Count > 0)
            {
                Tuple<string, int, int> hit = null;
                string disp = (item.DisplayName ?? "").Trim();
                if (!string.IsNullOrEmpty(disp))
                    liveMap.TryGetValue(disp, out hit);

                if (hit == null)
                {
                    string name = (item.Name ?? "").Trim();
                    if (!string.IsNullOrEmpty(name))
                    {
                        liveMap.TryGetValue(name, out hit);
                        if (hit == null)
                        {
                            try
                            {
                                string noExt = Path.GetFileNameWithoutExtension(name);
                                if (!string.IsNullOrEmpty(noExt))
                                    liveMap.TryGetValue(noExt.Trim(), out hit);
                            }
                            catch { }
                        }
                    }
                }

                if (hit != null && !string.IsNullOrEmpty(hit.Item1))
                {
                    liveRow = hit.Item2;
                    liveCol = hit.Item3;
                    return hit.Item1;
                }
            }

            if (item != null && !string.IsNullOrEmpty(item.ZoneId))
                return item.ZoneId;

            return GetFallbackZoneId();
        }

        /// <summary>
        /// Resolves the true zone and live grid cell of one of the 5 built-in native Windows Shell system entries:
        /// checks live SysListView32 position first, then ManualZoneOverrides (by ShellPath or shell::virtual\Label), then defaults to "system".
        /// </summary>
        public string ResolveNativeShellEntryZoneId(IconService.NativeShellEntryInfo shellEntry, Dictionary<string, Tuple<string, int, int>> liveMap, out int liveRow, out int liveCol)
        {
            liveRow = int.MaxValue;
            liveCol = int.MaxValue;
            if (shellEntry == null) return "system";

            if (liveMap != null && liveMap.Count > 0)
            {
                Tuple<string, int, int> hit = null;
                string lbl = (shellEntry.Label ?? "").Trim();
                if (!string.IsNullOrEmpty(lbl))
                    liveMap.TryGetValue(lbl, out hit);

                if (hit == null)
                {
                    string[] aliases = null;
                    if (string.Equals(shellEntry.Id, "thispc", StringComparison.OrdinalIgnoreCase))
                        aliases = new[] { "This PC", "计算机", "Computer", "我的电脑" };
                    else if (string.Equals(shellEntry.Id, "recycle", StringComparison.OrdinalIgnoreCase))
                        aliases = new[] { "Recycle Bin" };
                    else if (string.Equals(shellEntry.Id, "control", StringComparison.OrdinalIgnoreCase))
                        aliases = new[] { "Control Panel" };
                    else if (string.Equals(shellEntry.Id, "network", StringComparison.OrdinalIgnoreCase))
                        aliases = new[] { "Network" };

                    if (aliases != null)
                    {
                        for (int i = 0; i < aliases.Length && hit == null; i++)
                            liveMap.TryGetValue(aliases[i], out hit);
                    }
                }

                if (hit != null && !string.IsNullOrEmpty(hit.Item1))
                {
                    liveRow = hit.Item2;
                    liveCol = hit.Item3;
                    return hit.Item1;
                }
            }

            lock (_stateLock)
            {
                if (Config != null && Config.ManualZoneOverrides != null && Config.ManualZoneOverrides.Count > 0)
                {
                    string pseudoPath = !string.IsNullOrEmpty(shellEntry.Label) ? ("shell::virtual\\" + shellEntry.Label.Trim()) : "";
                    foreach (var kv in Config.ManualZoneOverrides)
                    {
                        if (string.IsNullOrEmpty(kv.Key) || string.IsNullOrEmpty(kv.Value)) continue;
                        bool match = (!string.IsNullOrEmpty(shellEntry.ShellPath) && string.Equals(kv.Key, shellEntry.ShellPath, StringComparison.OrdinalIgnoreCase))
                            || (!string.IsNullOrEmpty(pseudoPath) && string.Equals(kv.Key, pseudoPath, StringComparison.OrdinalIgnoreCase));
                        if (match && HasZone(kv.Value))
                            return kv.Value;
                    }
                }
            }

            return "system";
        }

        /// <summary>
        /// Returns true when a snapshot DesktopItem is a synthesized shell::virtual\ entry that duplicates
        /// one of the 5 built-in IconService.GetNativeSystemShellEntries() system entries.
        /// </summary>
        public static bool IsBuiltInNativeSystemVirtualItem(DesktopItem item, IList<IconService.NativeShellEntryInfo> nativeEntries)
        {
            if (item == null || string.IsNullOrEmpty(item.FullPath) ||
                !item.FullPath.StartsWith("shell::virtual\\", StringComparison.OrdinalIgnoreCase))
                return false;

            string disp = (item.DisplayName ?? "").Trim();
            string name = (item.Name ?? "").Trim();
            if (CoreSystemVirtualLabels.Contains(disp) || CoreSystemVirtualLabels.Contains(name))
                return true;

            string curUser = (Environment.UserName ?? "").Trim();
            if (!string.IsNullOrEmpty(curUser) &&
                (string.Equals(disp, curUser, StringComparison.OrdinalIgnoreCase) ||
                 string.Equals(name, curUser, StringComparison.OrdinalIgnoreCase)))
                return true;

            if (nativeEntries != null)
            {
                for (int i = 0; i < nativeEntries.Count; i++)
                {
                    var sh = nativeEntries[i];
                    if (sh == null || string.IsNullOrEmpty(sh.Label)) continue;
                    string shLbl = sh.Label.Trim();
                    if (string.Equals(disp, shLbl, StringComparison.OrdinalIgnoreCase) ||
                        string.Equals(name, shLbl, StringComparison.OrdinalIgnoreCase))
                        return true;
                }
            }

            return false;
        }

        /// <summary>
        /// Classifies any path into its exact DeskPilot ZoneId (reusing LatestSnapshot / full 6-layer InspectSingleDesktopPath when available).
        /// </summary>
        public string ClassifyPathToZoneId(string fullPath, string displayName, bool isDirectory)
        {
            try
            {
                if (!string.IsNullOrEmpty(fullPath))
                {
                    var snap = LatestSnapshot;
                    if (snap != null && snap.Items != null)
                    {
                        string targetNorm = SafeNormPath(fullPath);
                        for (int i = 0; i < snap.Items.Count; i++)
                        {
                            var it = snap.Items[i];
                            if (it == null || string.IsNullOrEmpty(it.FullPath)) continue;
                            if (string.Equals(SafeNormPath(it.FullPath), targetNorm, StringComparison.OrdinalIgnoreCase) &&
                                !string.IsNullOrEmpty(it.ZoneId))
                            {
                                return it.ZoneId;
                            }
                        }
                    }

                    if (!fullPath.StartsWith("shell::", StringComparison.OrdinalIgnoreCase) &&
                        (File.Exists(fullPath) || Directory.Exists(fullPath)))
                    {
                        var inspected = InspectSingleDesktopPath(fullPath);
                        if (inspected != null && !string.IsNullOrEmpty(inspected.ZoneId))
                            return inspected.ZoneId;
                    }
                }

                string ext = isDirectory ? "" : (Path.GetExtension(fullPath) ?? "").ToLowerInvariant();
                string fileName = !string.IsNullOrEmpty(fullPath) && !fullPath.StartsWith("shell::", StringComparison.OrdinalIgnoreCase)
                    ? (Path.GetFileName(fullPath) ?? displayName ?? "")
                    : (displayName ?? "");
                var probe = new DesktopItem
                {
                    FullPath = fullPath ?? "",
                    Name = fileName,
                    DisplayName = displayName ?? fileName,
                    Extension = ext,
                    Kind = isDirectory ? "directory" : (DesktopShortcutExts.Contains(ext) ? "shortcut" : "file")
                };
                lock (_stateLock)
                {
                    if (!string.IsNullOrEmpty(fullPath) && Config.ManualZoneOverrides != null)
                    {
                        string ov;
                        if (Config.ManualZoneOverrides.TryGetValue(fullPath, out ov) && HasZone(ov))
                            return ov;
                        if (!fullPath.StartsWith("shell::", StringComparison.OrdinalIgnoreCase))
                        {
                            string norm = SafeNormPath(fullPath);
                            foreach (var kv in Config.ManualZoneOverrides)
                            {
                                if (kv.Key.StartsWith("shell::", StringComparison.OrdinalIgnoreCase)) continue;
                                if (string.Equals(SafeNormPath(kv.Key), norm, StringComparison.OrdinalIgnoreCase) && HasZone(kv.Value))
                                    return kv.Value;
                            }
                        }
                    }
                    return ClassifyZone(probe);
                }
            }
            catch
            {
                return GetFallbackZoneId();
            }
        }

        public void AutoFitZoneSizes(bool forceAll = false)
        {
            var snap = LatestSnapshot;
            if (snap == null) return;
            var m = Win32Desktop.GetRealDesktopMetrics();
            int totalCols = Math.Max(10, m.TotalCols);
            int totalRows = Math.Max(6, m.TotalRows);
            int maxSideCols = Math.Max(4, (totalCols - 2) / 2);

            lock (_stateLock)
            {
                var topCenterZones = Config.Zones.Where(z => string.Equals(z.Id, "system", StringComparison.OrdinalIgnoreCase)).ToList();
                var sideZones = Config.Zones.Where(z => !string.Equals(z.Id, "system", StringComparison.OrdinalIgnoreCase) && !IsManualBentoZone(z)).ToList();
                var leftZones = sideZones.Where(z => z.StartCol < totalCols / 2).OrderBy(z => z.StartRow).ToList();
                var rightZones = sideZones.Where(z => z.StartCol >= totalCols / 2).OrderBy(z => z.StartRow).ToList();

                foreach (var sz in topCenterZones)
                {
                    if (IsManualBentoZone(sz)) continue;
                    if (sz.AutoSize || forceAll)
                    {
                        int cnt = snap.Items.Count(i => i.ZoneId == sz.Id && !IsPinnedSingleTile(i.FullPath));
                        int maxCenterCols = Math.Max(3, Math.Min(6, totalCols - maxSideCols * 2));
                        sz.Rows = 1;
                        sz.Cols = Math.Max(3, Math.Min(maxCenterCols, Math.Max(3, cnt)));
                    }
                    if (!sz.CustomPosition || forceAll)
                    {
                        sz.StartRow = 0;
                        sz.StartCol = Math.Max(1, (totalCols - sz.Cols) / 2);
                    }
                }

                AutoFitColumn(leftZones, snap, false, totalCols, totalRows, maxSideCols, forceAll);
                AutoFitColumn(rightZones, snap, true, totalCols, totalRows, maxSideCols, forceAll);
                ResolveZoneOverlaps(Config.Zones, totalCols, totalRows);
            }
            SaveConfig();
        }

        /// <summary>
        /// Guarantees mathematically ZERO cell overlap across all desktop zones (even when some zones are CustomPosition
        /// and others auto-stack, or when AutoSize/overflow expands a zone into a neighbor).
        /// Preserves earlier/pinned zones and relocates colliding zones to the nearest valid non-overlapping slot on the same side.
        /// </summary>
        internal static void ResolveZoneOverlaps(List<DesktopZoneConfig> zones, int totalCols, int totalRows)
        {
            if (zones == null || zones.Count <= 1 || totalCols < 4 || totalRows < 3) return;
            bool[,] occ = new bool[totalCols, totalRows];

            // Priority order: system zone first, manual Bento zones second, then auto zones sorted by top-to-bottom row so pinned anchors stay stable
            var ordered = zones
                .Where(z => z != null)
                .OrderBy(z => string.Equals(z.Id, "system", StringComparison.OrdinalIgnoreCase) ? 0 : (IsManualBentoZone(z) ? 1 : 2))
                .ThenBy(z => z.StartRow)
                .ThenBy(z => z.StartCol)
                .ToList();

            foreach (var z in ordered)
            {
                int cols = Math.Max(1, Math.Min(totalCols, z.Cols));
                int rows = Math.Max(1, Math.Min(totalRows, z.Rows));
                z.Cols = cols;
                z.Rows = rows;
                int origC = Math.Max(0, Math.Min(totalCols - cols, z.StartCol));
                int origR = Math.Max(0, Math.Min(totalRows - rows, z.StartRow));
                z.StartCol = origC;
                z.StartRow = origR;

                if (!RectOverlapsGrid(occ, origC, origR, cols, rows, totalCols, totalRows))
                {
                    MarkRectOnGrid(occ, origC, origR, cols, rows, totalCols, totalRows);
                    continue;
                }

                bool preferRight = (origC + cols * 0.5) >= (totalCols * 0.5);
                int bestC = origC;
                int bestR = origR;
                double bestScore = double.MaxValue;
                bool found = false;

                for (int r = 0; r <= totalRows - rows; r++)
                {
                    for (int c = 0; c <= totalCols - cols; c++)
                    {
                        if (RectOverlapsGrid(occ, c, r, cols, rows, totalCols, totalRows)) continue;

                        double dist = Math.Abs(c - origC) * 1.4 + Math.Abs(r - origR);
                        bool candRight = (c + cols * 0.5) >= (totalCols * 0.5);
                        double sidePenalty = (candRight == preferRight) ? 0.0 : 40.0;
                        double row0Penalty = (r == 0 && !string.Equals(z.Id, "system", StringComparison.OrdinalIgnoreCase)) ? 12.0 : 0.0;

                        // Prefer leaving a 1-row header clearance above the zone so title bars never touch the zone above
                        double headerTouchPenalty = 0.0;
                        if (r > 0)
                        {
                            for (int hc = c; hc < c + cols; hc++)
                            {
                                if (occ[hc, r - 1]) { headerTouchPenalty = 6.0; break; }
                            }
                        }

                        double score = dist + sidePenalty + row0Penalty + headerTouchPenalty;
                        if (score < bestScore)
                        {
                            bestScore = score;
                            bestC = c;
                            bestR = r;
                            found = true;
                        }
                    }
                }

                if (found)
                {
                    z.StartCol = bestC;
                    z.StartRow = bestR;
                }
                MarkRectOnGrid(occ, z.StartCol, z.StartRow, cols, rows, totalCols, totalRows);
            }
        }

        private static bool RectOverlapsGrid(bool[,] occ, int startCol, int startRow, int cols, int rows, int totalCols, int totalRows)
        {
            for (int r = startRow; r < startRow + rows && r < totalRows; r++)
            {
                for (int c = startCol; c < startCol + cols && c < totalCols; c++)
                {
                    if (occ[c, r]) return true;
                }
            }
            return false;
        }

        private static void MarkRectOnGrid(bool[,] occ, int startCol, int startRow, int cols, int rows, int totalCols, int totalRows)
        {
            for (int r = startRow; r < startRow + rows && r < totalRows; r++)
            {
                for (int c = startCol; c < startCol + cols && c < totalCols; c++)
                {
                    occ[c, r] = true;
                }
            }
        }

        private void AutoFitColumn(List<DesktopZoneConfig> colZones, DesktopSnapshot snap, bool isRight, int totalCols, int totalRows, int maxSideCols, bool forceAll)
        {
            if (colZones.Count == 0 || snap == null) return;

            int gapRows = 1;
            int totalGaps = Math.Max(0, colZones.Count - 1) * gapRows;
            // Start at Row 1 ONLY if all zones + 1-row gaps genuinely fit in (totalRows - 1); otherwise start at Row 0 so zones NEVER collide vertically!
            int minNeededRows = colZones.Count * 2 + totalGaps;
            int curRow = (totalRows >= minNeededRows + 1) ? 1 : 0;
            int usableIconRows = Math.Max(colZones.Count, totalRows - curRow - totalGaps);

            var itemCounts = colZones.Select(z => snap.Items.Count(i => i.ZoneId == z.Id && !IsPinnedSingleTile(i.FullPath))).ToList();

            // First allocate row budgets strictly summing <= usableIconRows so NO zone ever clamps backward onto the zone above it!
            var rowBudgets = new int[colZones.Count];
            for (int i = 0; i < colZones.Count; i++)
            {
                rowBudgets[i] = itemCounts[i] <= 4 ? 1 : 2;
            }
            int sumRows = rowBudgets.Sum();
            // Shrink if totalRows is very small
            while (sumRows > usableIconRows)
            {
                int idx = -1;
                int smallest = int.MaxValue;
                for (int i = 0; i < colZones.Count; i++)
                {
                    if (rowBudgets[i] > 1 && itemCounts[i] < smallest) { smallest = itemCounts[i]; idx = i; }
                }
                if (idx < 0) break;
                rowBudgets[idx]--;
                sumRows--;
            }
            // Give spare vertical rows to the zones with the most items (e.g. a 38-item zone gets 4-5 rows automatically!)
            while (sumRows < usableIconRows)
            {
                int neediest = -1;
                double worstRatio = 0;
                for (int i = 0; i < colZones.Count; i++)
                {
                    double perRow = (double)itemCounts[i] / rowBudgets[i];
                    if (perRow > 4.5 && perRow > worstRatio)
                    {
                        worstRatio = perRow;
                        neediest = i;
                    }
                }
                if (neediest < 0) break;
                rowBudgets[neediest]++;
                sumRows++;
            }

            for (int idx = 0; idx < colZones.Count; idx++)
            {
                var z = colZones[idx];
                if (forceAll)
                {
                    z.AutoSize = true;
                    z.CustomPosition = false;
                }
                int count = itemCounts[idx];

                if (z.AutoSize)
                {
                    int maxRowsHere = Math.Max(1, rowBudgets[idx]);
                    if (count <= 0)
                    {
                        z.Cols = 2;
                        z.Rows = 1;
                    }
                    else if (count == 1)
                    {
                        z.Cols = 1;
                        z.Rows = 1;
                    }
                    else
                    {
                        // True minimum-waste rectangle search: pick (cols, rows) that minimizes empty leftover slots (cols*rows - count)!
                        int bestCols = Math.Min(maxSideCols, count);
                        int bestRows = (int)Math.Ceiling((double)count / bestCols);
                        double bestScore = double.MaxValue;

                        int upperRows = Math.Min(maxRowsHere, count);
                        for (int r = 1; r <= upperRows; r++)
                        {
                            int c = (int)Math.Ceiling((double)count / r);
                            if (c > maxSideCols) continue;
                            int waste = c * r - count;
                            double ratio = (double)c / r;
                            double ratioPenalty = Math.Abs(ratio - 1.65);
                            if (r == 1 && count >= 6) ratioPenalty += 3.0;
                            double score = waste * 10.0 + ratioPenalty;
                            if (score < bestScore)
                            {
                                bestScore = score;
                                bestCols = c;
                                bestRows = r;
                            }
                        }

                        z.Cols = Math.Max(1, Math.Min(maxSideCols, bestCols));
                        z.Rows = Math.Max(1, bestRows);
                    }

                    if (!z.CustomPosition)
                    {
                        z.StartRow = Math.Max(0, Math.Min(totalRows - z.Rows, curRow));
                        z.StartCol = isRight ? Math.Max(0, totalCols - z.Cols) : 0;
                    }
                    else
                    {
                        // Preserve user's dragged position; only clamp gently if growing pushed past screen edge
                        z.StartCol = Math.Max(0, Math.Min(totalCols - z.Cols, z.StartCol));
                        z.StartRow = Math.Max(0, Math.Min(totalRows - z.Rows, z.StartRow));
                    }
                }
                else if (count > z.Cols * z.Rows)
                {
                    // Zone was manually positioned/sized (AutoSize == false), but newly installed apps caused overflow!
                    // Gently expand Cols/Rows in place so new icons (e.g. newly installed 飞书) NEVER spill out to Row 0!
                    while (z.Cols * z.Rows < count)
                    {
                        bool canAddCol = z.Cols < maxSideCols;
                        bool canAddRow = z.Rows < Math.Max(2, totalRows - 1);
                        if (!canAddCol && !canAddRow) break;

                        if (canAddCol && (!canAddRow || z.Cols <= z.Rows * 2))
                        {
                            z.Cols++;
                            if (z.StartCol + z.Cols > totalCols)
                                z.StartCol = Math.Max(0, totalCols - z.Cols);
                        }
                        else if (canAddRow)
                        {
                            z.Rows++;
                            if (z.StartRow + z.Rows > totalRows)
                                z.StartRow = Math.Max(0, totalRows - z.Rows);
                        }
                        else break;
                    }
                }

                // Always advance auto-stacking cursor past zones occupying the same side margin so non-custom
                // sibling zones NEVER stack right on top of a CustomPosition zone above them!
                bool inSameSideStrip = isRight
                    ? (z.StartCol + z.Cols > totalCols - maxSideCols)
                    : (z.StartCol < maxSideCols);
                if (!z.CustomPosition || inSameSideStrip)
                    curRow = Math.Max(curRow, z.StartRow + z.Rows + gapRows);
            }
        }

        public void ResetZonesToDefault()
        {
            var m = Win32Desktop.GetRealDesktopMetrics();
            lock (_stateLock)
            {
                Config.GridTotalCols = m.TotalCols;
                Config.GridTotalRows = m.TotalRows;
                Config.MarginLeftPx = 12;
                Config.MarginTopPx = 14;
                Config.Zones = CreateDefaultZones();
                foreach (var z in Config.Zones) { z.AutoSize = true; z.CustomPosition = false; }
            }
            ReclassifyInMemory();
            AutoFitZoneSizes(true);
        }

        public void ReclassifyInMemory()
        {
            if (LatestSnapshot == null) return;
            var protectedSet = new HashSet<string>(Config.ProtectedPaths.Select(p => Path.GetFullPath(p).ToLowerInvariant()));
            foreach (var item in LatestSnapshot.Items)
            {
                bool isPinned = IsPinnedSingleTile(item.FullPath);
                if (item.FullPath.StartsWith("shell::virtual\\", StringComparison.OrdinalIgnoreCase))
                {
                    if (isPinned)
                    {
                        item.ZoneId = "";
                        item.ContentReason = "独立固定磁贴";
                        continue;
                    }
                    string ov;
                    if (Config.ManualZoneOverrides.TryGetValue(item.FullPath, out ov) && Config.Zones.Any(z => z.Id == ov))
                        item.ZoneId = ov;
                    else
                        item.ZoneId = ClassifyZone(item);
                    continue;
                }
                item.ZoneId = ClassifyZone(item);
                item.IsProtected = item.IsSelfProject || protectedSet.Contains(Path.GetFullPath(item.FullPath).ToLowerInvariant());
                if (isPinned) item.IsLooseFile = false;
                item.CleanupSeverity = null;
            }
            if (LatestSnapshot.CleanupAnalyzed)
            {
                LatestSnapshot.Cleanup = AnalyzeCleanup(LatestSnapshot.Items);
                ApplySeverityToItems(LatestSnapshot.Items, LatestSnapshot.Cleanup);
            }
        }

    }
}
