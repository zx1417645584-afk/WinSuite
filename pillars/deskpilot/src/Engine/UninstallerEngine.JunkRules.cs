using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Text.RegularExpressions;
using Microsoft.Win32;

namespace DeskPilot
{
    public static partial class UninstallerEngine
    {
        /// <summary>
        /// Builds the curated, high-impact system & application cache cleanup rules.
        /// All paths are resolved dynamically from OS environment variables / Registry (zero hardcoded drive letters).
        /// Strictly targets reproducible caches/temp files and NEVER touches user documents, chat databases, passwords, or bookmarks.
        /// </summary>
        public static List<JunkCategoryInfo> BuildSystemJunkCategories()
        {
            string localApp = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData) ?? "";
            string roamingApp = Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData) ?? "";
            string programData = Environment.GetFolderPath(Environment.SpecialFolder.CommonApplicationData) ?? "";
            string winDir = Environment.GetFolderPath(Environment.SpecialFolder.Windows) ?? "";
            string docsDir = Environment.GetFolderPath(Environment.SpecialFolder.MyDocuments) ?? "";
            string systemDriveRoot = !string.IsNullOrEmpty(winDir) ? (Path.GetPathRoot(winDir) ?? "") : "";

            var cats = new List<JunkCategoryInfo>
            {
                // ==================== 1. 系统大头缓存 ====================
                new JunkCategoryInfo
                {
                    Id = "user_temp",
                    Group = "system",
                    Name = "当前用户临时文件 (%TEMP%)",
                    Description = "软件安装与日常运行产生的临时文件，正在占用的文件会自动跳过。",
                    RiskBadge = "安全推荐",
                    Directories = DistinctNonEmpty(new[] { Path.GetTempPath() }),
                    Selected = true
                },
                new JunkCategoryInfo
                {
                    Id = "win_temp",
                    Group = "system",
                    Name = "Windows 系统临时目录",
                    Description = "Windows\\Temp 下的系统更新与安装程序残留缓存。",
                    RiskBadge = "需管理员",
                    RequiresAdmin = true,
                    Directories = DistinctNonEmpty(new[] { SafeCombine(winDir, "Temp") }),
                    Selected = true
                },
                new JunkCategoryInfo
                {
                    Id = "windows_update_cache",
                    Group = "system",
                    Name = "Windows 更新与传递优化缓存",
                    Description = "系统补丁下载缓存 (SoftwareDistribution\\Download) 与 P2P 传递优化缓存，常占数 GB，清理后不影响已装更新。",
                    RiskBadge = "需管理员",
                    RequiresAdmin = true,
                    Directories = DistinctNonEmpty(new[]
                    {
                        SafeCombine(winDir, @"SoftwareDistribution\Download"),
                        SafeCombine(winDir, @"ServiceProfiles\NetworkService\AppData\Local\Microsoft\Windows\DeliveryOptimization\Cache")
                    }),
                    Selected = true
                },
                new JunkCategoryInfo
                {
                    Id = "wer_and_dumps",
                    Group = "system",
                    Name = "系统崩溃转储与错误报告 (CrashDumps / WER)",
                    Description = "软件闪退或蓝屏生成的 .dmp 转储与错误归档日志，单次崩溃即可产生数百 MB。",
                    RiskBadge = "安全推荐",
                    RequiresAdmin = true,
                    Directories = DistinctNonEmpty(new[]
                    {
                        SafeCombine(localApp, "CrashDumps"),
                        SafeCombine(localApp, @"Microsoft\Windows\WER\ReportArchive"),
                        SafeCombine(localApp, @"Microsoft\Windows\WER\ReportQueue"),
                        SafeCombine(programData, @"Microsoft\Windows\WER\ReportArchive"),
                        SafeCombine(programData, @"Microsoft\Windows\WER\ReportQueue"),
                        SafeCombine(winDir, "Minidump")
                    }),
                    Selected = true
                },
                new JunkCategoryInfo
                {
                    Id = "explorer_thumb_cache",
                    Group = "system",
                    Name = "资源管理器缩略图缓存",
                    Description = "仅清理 thumbcache_*.db 预览图缓存，清理后打开文件夹会自动按需重建。",
                    RiskBadge = "安全推荐",
                    Directories = DistinctNonEmpty(new[] { SafeCombine(localApp, @"Microsoft\Windows\Explorer") }),
                    FilePatterns = new List<string> { "thumbcache_*.db" },
                    Selected = true
                },
                new JunkCategoryInfo
                {
                    Id = "windows_inet_logs",
                    Group = "system",
                    Name = "系统诊断日志与 INet 临时缓存",
                    Description = "清理 CBS/DISM 诊断日志（仅 *.log/*.cab）及旧版 Windows 网络缓存。",
                    RiskBadge = "需管理员",
                    RequiresAdmin = true,
                    Directories = DistinctNonEmpty(new[]
                    {
                        SafeCombine(winDir, @"Logs\CBS"),
                        SafeCombine(winDir, @"Logs\DISM"),
                        SafeCombine(localApp, @"Microsoft\Windows\INetCache")
                    }),
                    FilePatterns = new List<string> { "*.log", "*.cab", "*.tmp", "*.dat", "*.etl" },
                    Selected = false
                },

                // ==================== 2. 显卡与渲染大头缓存 ====================
                new JunkCategoryInfo
                {
                    Id = "gpu_shader_cache",
                    Group = "gpu",
                    Name = "显卡与 DirectX 着色器缓存 (NVIDIA / AMD / Intel)",
                    Description = "游戏与 GPU 渲染编译产生的着色器缓存（常占 500MB~5GB），清理后运行游戏自动重建，可顺带解决部分画面卡顿。",
                    RiskBadge = "安全推荐",
                    Directories = DistinctNonEmpty(new[]
                    {
                        SafeCombine(localApp, "D3DSCache"),
                        SafeCombine(localApp, @"NVIDIA\DXCache"),
                        SafeCombine(localApp, @"NVIDIA\GLCache"),
                        SafeCombine(localApp, @"NVIDIA Corporation\NV_Cache"),
                        SafeCombine(programData, @"NVIDIA Corporation\NV_Cache"),
                        SafeCombine(localApp, @"AMD\DxCache"),
                        SafeCombine(localApp, @"AMD\GLCache"),
                        SafeCombine(localApp, @"AMD\VkCache"),
                        SafeCombine(localApp, @"Intel\ShaderCache")
                    }),
                    Selected = true
                },
                new JunkCategoryInfo
                {
                    Id = "gpu_installer_cache",
                    Group = "gpu",
                    Name = "显卡驱动安装包解压残留",
                    Description = "NVIDIA / AMD 驱动升级后留下的历史安装包与解压目录（动辄 2~10GB），不影响当前已安装驱动。",
                    RiskBadge = "大头可选",
                    RequiresAdmin = true,
                    Directories = DistinctNonEmpty(new[]
                    {
                        SafeCombine(programData, @"NVIDIA Corporation\Downloader"),
                        SafeCombine(systemDriveRoot, @"NVIDIA\DisplayDriver"),
                        SafeCombine(systemDriveRoot, @"AMD\Chipset_Software")
                    }),
                    Selected = false
                },

                // ==================== 3. 浏览器与常用软件大头缓存 ====================
                new JunkCategoryInfo
                {
                    Id = "browser_cache",
                    Group = "browser",
                    Name = "多浏览器全配置缓存 (Chrome / Edge / Brave / Firefox)",
                    Description = "覆盖所有用户配置文件的网页图片/脚本/GPU 缓存，绝不删除书签、密码、登录状态、扩展或历史记录。",
                    RiskBadge = "安全推荐",
                    Directories = DiscoverBrowserCacheDirs(localApp),
                    Selected = true
                },
                new JunkCategoryInfo
                {
                    Id = "im_media_cache",
                    Group = "app",
                    Name = "社交与办公软件纯缓存 (微信 / QQ / 钉钉 / 飞书 / Discord)",
                    Description = "仅清理各软件的 Cache / Code Cache / Temp 临时缓存，严格跳过聊天记录数据库与你接收保存的文件。",
                    RiskBadge = "安全推荐",
                    Directories = DiscoverImCacheDirs(localApp, roamingApp, docsDir),
                    Selected = true
                },
                new JunkCategoryInfo
                {
                    Id = "game_launcher_cache",
                    Group = "app",
                    Name = "游戏平台网页与下载缓存 (Steam / Epic / 战网)",
                    Description = "清理商店网页缓存与启动器日志，绝不触碰已下载游戏本体与存档。",
                    RiskBadge = "安全推荐",
                    Directories = DiscoverGameLauncherCacheDirs(localApp, programData),
                    Selected = true
                },

                // ==================== 4. 开发工具与谨慎项 ====================
                new JunkCategoryInfo
                {
                    Id = "dev_pkg_cache",
                    Group = "app",
                    Name = "开发工具包与编辑器缓存 (npm / pip / uv / NuGet / Electron)",
                    Description = "开发者高频大头缓存（npm-cache / pip / uv / NuGet / node-gyp / Electron 打包缓存 / VS Code 缓存），清理后下次安装依赖需重新下载，默认不勾选。",
                    RiskBadge = "大头可选",
                    Directories = DistinctNonEmpty(new[]
                    {
                        SafeCombine(localApp, "npm-cache"),
                        SafeCombine(roamingApp, "npm-cache"),
                        SafeCombine(localApp, @"pip\cache"),
                        SafeCombine(localApp, @"uv\cache"),
                        SafeCombine(localApp, @"NuGet\v3-cache"),
                        SafeCombine(localApp, @"NuGet\plugins-cache"),
                        SafeCombine(localApp, @"node-gyp\Cache"),
                        SafeCombine(localApp, @"electron\Cache"),
                        SafeCombine(localApp, @"electron-builder\Cache"),
                        SafeCombine(localApp, @"Yarn\Cache"),
                        SafeCombine(roamingApp, @"Code\Cache\Cache_Data"),
                        SafeCombine(roamingApp, @"Code\CachedData"),
                        SafeCombine(roamingApp, @"Code\Code Cache"),
                        SafeCombine(roamingApp, @"Code\GPUCache")
                    }),
                    Selected = false
                },
                new JunkCategoryInfo
                {
                    Id = "recycle_bin",
                    Group = "recycle",
                    Name = "Windows 回收站",
                    Description = "回收站中待永久清空的已删文件（默认不勾选，确认不需要还原再勾）。",
                    RiskBadge = "谨慎确认",
                    Selected = false
                }
            };

            return cats;
        }

        private static string SafeCombine(string root, string sub)
        {
            if (string.IsNullOrWhiteSpace(root)) return "";
            try { return Path.Combine(root, sub); }
            catch { return ""; }
        }

        private static List<string> DistinctNonEmpty(IEnumerable<string> paths)
        {
            var res = new List<string>();
            var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            if (paths == null) return res;
            foreach (string p in paths)
            {
                if (string.IsNullOrWhiteSpace(p)) continue;
                string norm = p.TrimEnd('\\');
                if (norm.Length <= 2) continue;
                if (seen.Add(norm)) res.Add(norm);
            }
            return res;
        }

        private static List<string> DiscoverBrowserCacheDirs(string localApp)
        {
            var dirs = new List<string>();
            if (string.IsNullOrWhiteSpace(localApp)) return dirs;

            string[] chromiumRoots = new[]
            {
                SafeCombine(localApp, @"Google\Chrome\User Data"),
                SafeCombine(localApp, @"Microsoft\Edge\User Data"),
                SafeCombine(localApp, @"BraveSoftware\Brave-Browser\User Data")
            };

            string[] profileCacheSubs = new[]
            {
                @"Cache\Cache_Data",
                "Code Cache",
                "GPUCache",
                @"Service Worker\CacheStorage"
            };

            foreach (string udRoot in chromiumRoots)
            {
                if (string.IsNullOrEmpty(udRoot) || !Directory.Exists(udRoot)) continue;
                var profiles = new List<string> { SafeCombine(udRoot, "Default") };
                try
                {
                    foreach (string sub in Directory.EnumerateDirectories(udRoot, "Profile *"))
                        profiles.Add(sub);
                }
                catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.DiscoverBrowserCacheDirs", diagEx); }

                foreach (string prof in profiles)
                {
                    foreach (string cs in profileCacheSubs)
                    {
                        string full = SafeCombine(prof, cs);
                        if (!string.IsNullOrEmpty(full) && Directory.Exists(full))
                            dirs.Add(full);
                    }
                }
            }

            // Firefox profiles cache2
            string ffRoot = SafeCombine(localApp, @"Mozilla\Firefox\Profiles");
            if (!string.IsNullOrEmpty(ffRoot) && Directory.Exists(ffRoot))
            {
                try
                {
                    foreach (string prof in Directory.EnumerateDirectories(ffRoot))
                    {
                        string c2 = SafeCombine(prof, "cache2");
                        if (Directory.Exists(c2)) dirs.Add(c2);
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.DiscoverBrowserCacheDirs", diagEx); }
            }

            return DistinctNonEmpty(dirs);
        }

        private static List<string> DiscoverImCacheDirs(string localApp, string roamingApp, string docsDir)
        {
            var dirs = new List<string>
            {
                // QQ / NTQQ pure temp & cache
                SafeCombine(roamingApp, @"Tencent\QQ\Temp"),
                SafeCombine(localApp, @"Tencent\QQ\Temp"),
                // WeChat Web/MiniProgram runtime cache
                SafeCombine(roamingApp, @"Tencent\WeChat\All Users\CefResources"),
                // DingTalk / Feishu / Lark / Discord pure Chromium caches
                SafeCombine(roamingApp, @"DingTalk\Cache"),
                SafeCombine(roamingApp, @"DingTalk\Code Cache"),
                SafeCombine(roamingApp, @"DingTalk\GPUCache"),
                SafeCombine(roamingApp, @"LarkShell\Cache"),
                SafeCombine(roamingApp, @"LarkShell\Code Cache"),
                SafeCombine(localApp, @"LarkShell\Cache"),
                SafeCombine(roamingApp, @"discord\Cache\Cache_Data"),
                SafeCombine(roamingApp, @"discord\Code Cache"),
                SafeCombine(roamingApp, @"discord\GPUCache")
            };

            // Discover WeChat Files root (Registry FileSavePath -> Documents\WeChat Files fallback)
            string wechatRoot = ResolveWeChatFilesRoot(docsDir);
            if (!string.IsNullOrEmpty(wechatRoot) && Directory.Exists(wechatRoot))
            {
                try
                {
                    foreach (string acctDir in Directory.EnumerateDirectories(wechatRoot))
                    {
                        string leaf = Path.GetFileName(acctDir) ?? "";
                        if (leaf.Equals("All Users", StringComparison.OrdinalIgnoreCase) ||
                            leaf.Equals("Applet", StringComparison.OrdinalIgnoreCase))
                            continue;

                        // Strictly ONLY Cache directories — NEVER touch Msg, FileStorage\File, or FileStorage\Image!
                        string[] safeWeChatCaches = new[]
                        {
                            SafeCombine(acctDir, @"FileStorage\Cache"),
                            SafeCombine(acctDir, @"FileStorage\Sns\Cache"),
                            SafeCombine(acctDir, @"FileStorage\General\Data\Cache")
                        };
                        foreach (string wc in safeWeChatCaches)
                        {
                            if (Directory.Exists(wc)) dirs.Add(wc);
                        }
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.DiscoverImCacheDirs", diagEx); }
            }

            return DistinctNonEmpty(dirs);
        }

        private static string ResolveWeChatFilesRoot(string docsDir)
        {
            try
            {
                using (var k = Registry.CurrentUser.OpenSubKey(@"Software\Tencent\WeChat", false))
                {
                    if (k != null)
                    {
                        string saved = Convert.ToString(k.GetValue("FileSavePath") ?? "").Trim();
                        if (!string.IsNullOrEmpty(saved) && !saved.Equals("MyDocument:", StringComparison.OrdinalIgnoreCase))
                        {
                            string candidate = Path.Combine(saved, "WeChat Files");
                            if (Directory.Exists(candidate)) return candidate;
                            if (Directory.Exists(saved)) return saved;
                        }
                    }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.ResolveWeChatFilesRoot", diagEx); }

            return SafeCombine(docsDir, "WeChat Files");
        }

        private static List<string> DiscoverGameLauncherCacheDirs(string localApp, string programData)
        {
            var dirs = new List<string>
            {
                SafeCombine(localApp, @"Steam\htmlcache\Cache"),
                SafeCombine(localApp, @"Steam\htmlcache\Code Cache"),
                SafeCombine(localApp, @"Steam\htmlcache\GPUCache"),
                SafeCombine(localApp, @"EpicGamesLauncher\Saved\Logs"),
                SafeCombine(programData, @"Battle.net\Agent\data\cache"),
                SafeCombine(localApp, @"Battle.net\Cache")
            };

            string epicSaved = SafeCombine(localApp, @"EpicGamesLauncher\Saved");
            if (!string.IsNullOrEmpty(epicSaved) && Directory.Exists(epicSaved))
            {
                try
                {
                    foreach (string wc in Directory.EnumerateDirectories(epicSaved, "webcache*"))
                        dirs.Add(wc);
                }
                catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.DiscoverGameLauncherCacheDirs", diagEx); }
            }

            return DistinctNonEmpty(dirs);
        }

        internal static bool MatchesAnyFilePattern(string fileName, List<string> patterns)
        {
            if (patterns == null || patterns.Count == 0) return true;
            if (string.IsNullOrEmpty(fileName)) return false;

            for (int i = 0; i < patterns.Count; i++)
            {
                string pat = patterns[i];
                if (string.IsNullOrEmpty(pat) || pat == "*" || pat == "*.*") return true;
                if (WildcardMatch(fileName, pat)) return true;
            }
            return false;
        }

        private static bool WildcardMatch(string text, string pattern)
        {
            string regexPattern = "^" + Regex.Escape(pattern).Replace(@"\*", ".*").Replace(@"\?", ".") + "$";
            return Regex.IsMatch(text, regexPattern, RegexOptions.IgnoreCase);
        }
    }
}
