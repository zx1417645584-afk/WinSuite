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
        private static string MakeId(string fullPath)
        {
            using (var md5 = MD5.Create())
            {
                byte[] hash = md5.ComputeHash(Encoding.UTF8.GetBytes(fullPath.ToLowerInvariant()));
                var sb = new StringBuilder();
                for (int i = 0; i < 6; i++) sb.Append(hash[i].ToString("x2"));
                return sb.ToString();
            }
        }

        private static string ClassifyFileType(string kind, string ext, string name, Win32Desktop.OsFileAssociationInfo assoc = null)
        {
            if (kind == "shortcut") return "shortcuts";
            if (kind == "directory") return "folders";
            string ln = name.ToLowerInvariant();
            if (ext == ".har" || ext == ".tmp" || ext == ".log" || ln.StartsWith(".temp") || ln.Contains("_upscayl_") || Regex.IsMatch(name, @"^新建文本文档(\s*\(\d+\))?\.txt$", RegexOptions.IgnoreCase))
                return "temp_debug";
            if (LooseMediaExts.Contains(ext) || (assoc != null && (assoc.PerceivedType == 2 || assoc.PerceivedType == 3 || assoc.PerceivedType == 4)))
                return "images_media";
            if (LooseDocExts.Contains(ext) || (assoc != null && assoc.PerceivedType == 6))
                return "documents";
            if (ArchiveExts.Contains(ext) || (assoc != null && assoc.PerceivedType == 5))
                return "archives";
            if (DesktopExecutableExts.Contains(ext) || (assoc != null && assoc.PerceivedType == 8))
                return "installers";
            return "other_files";
        }

        private static readonly HashSet<string> CodeProjectMarkers = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            ".git", ".git/", ".github", ".github/", ".gitignore", "package.json", "tsconfig.json", "pyproject.toml",
            "requirements.txt", "cargo.toml", "go.mod", "makefile", "dockerfile", "agents.md",
            "src", "src/", "client", "client/", "server", "server/", "electron", "electron/", "build.ps1", "pom.xml"
        };

        /// <summary>
        /// Content-first folder classification: inspects what files/projects ACTUALLY live inside a folder
        /// rather than relying solely on the folder's outer name!
        /// </summary>
        private string ClassifyFolderByContents(DesktopItem item)
        {
            // DeskPilot's own category folders always stay in their designated zones
            if (item.Name == "【电商表格与关键词】" && HasZone("ecommerce")) { item.ContentReason = "电商表格归档"; return "ecommerce"; }
            if (item.Name == "【散落图片与素材】" && HasZone("design")) { item.ContentReason = "图像素材归档"; return "design"; }
            if (item.Name == "【开发与抓包临时】" && HasZone("dev")) { item.ContentReason = "开发临时归档"; return "dev"; }
            if ((item.Name == "【压缩包归档】" || item.Name == "【文档与表格】" || item.Name == "【其他散落文件】") && HasZone("tools"))
            {
                item.ContentReason = "桌面文件归档";
                return "tools";
            }

            string lowerName = item.Name.ToLowerInvariant();
            string innerText = (item.Name + " " + string.Join(" ", item.SampleInnerNames)).ToLowerInvariant();

            int sampledTotal = Math.Max(1,
                item.InnerImageCount + item.InnerCodeCount + item.InnerSpreadsheetCount +
                item.InnerExeCount + item.InnerDocCount + item.InnerLogCount);

            bool hasEcommerceSignal = Regex.IsMatch(innerText,
                @"(shopee|虾皮|bigseller|fatkun|product-downloader|product-enrichment|tiktok|temu|amazon|ozon|sku|退货|退款|上架|商品|选品|刊登|订单|ziniao|紫鸟|adspower|hubstudio|clothing|tee\s*–|洗图|关键词)",
                RegexOptions.IgnoreCase);

            // 1. Standalone browser extension / Ecommerce plugin folder (manifest.json at root, NOT a full git/src code repo!)
            if (!item.HasCodeRepoMarker && (item.HasBrowserExtMarker || lowerName.Contains("crx") || lowerName.Contains("extension")) && hasEcommerceSignal && Config.Zones.Any(z => z.Id == "ecommerce"))
            {
                item.ContentReason = "电商采集/运营插件";
                return "ecommerce";
            }

            // 2. Real Software / Code Repository (contains .git / package.json / src / >= 5 source files)
            if ((item.HasCodeRepoMarker || item.InnerCodeCount >= 5 || (item.InnerCodeCount >= 3 && (double)item.InnerCodeCount / sampledTotal >= 0.20)) && Config.Zones.Any(z => z.Id == "dev"))
            {
                // Keep standalone ecommerce browser extensions in ecommerce if explicitly named for ecommerce and not a full repo
                if (!item.HasCodeRepoMarker && hasEcommerceSignal && (lowerName.Contains("fatkun") || lowerName.Contains("product-downloader") || lowerName.Contains("shopee") || lowerName.Contains("bigseller")))
                {
                    item.ContentReason = "电商插件目录";
                    return "ecommerce";
                }
                item.ContentReason = item.HasCodeRepoMarker
                    ? string.Format("代码仓库 ({0} 源码)", Math.Max(item.InnerCodeCount, item.FileCount))
                    : string.Format("源码工程 ({0} 代码文件)", item.InnerCodeCount);
                return "dev";
            }

            // 3. Ecommerce spreadsheets / finished product assets (e.g. 已做/, 表格/, 融合/, 稳定版/)
            if (item.InnerSpreadsheetCount >= 1 && (double)item.InnerSpreadsheetCount / sampledTotal >= 0.35 && Config.Zones.Any(z => z.Id == "ecommerce"))
            {
                item.ContentReason = string.Format("数据表格目录 ({0} 表格)", item.InnerSpreadsheetCount);
                return "ecommerce";
            }
            if (hasEcommerceSignal && item.InnerExeCount == 0 && !item.HasCodeRepoMarker && Config.Zones.Any(z => z.Id == "ecommerce"))
            {
                item.ContentReason = "电商业务/插件内容";
                return "ecommerce";
            }

            // 4. Image / Design / Video Material Folder (e.g. 77777777, 新建文件夹 full of PNGs, 散图, 矢量图, Gemini生成图, 2097, 去背)
            if (item.InnerImageCount >= 2 && (double)item.InnerImageCount / sampledTotal >= 0.45 && Config.Zones.Any(z => z.Id == "design"))
            {
                item.ContentReason = string.Format("图像/影音素材 ({0} 媒体)", item.InnerImageCount);
                return "design";
            }

            // 5. Portable Executable / Software Directory (contains .exe/.bat/.cmd)
            if (item.InnerExeCount >= 1)
            {
                if (Regex.IsMatch(innerText, @"(photoshop|upscayl|vector|meitu|美图|出图|剪映|eagle|psd)", RegexOptions.IgnoreCase) && Config.Zones.Any(z => z.Id == "design"))
                {
                    item.ContentReason = "图像工具目录";
                    return "design";
                }
                if (Regex.IsMatch(innerText, @"(steam|wegame|lol|pubg|wechat|qq|kugou)", RegexOptions.IgnoreCase) && Config.Zones.Any(z => z.Id == "social"))
                {
                    item.ContentReason = "娱乐/社交程序";
                    return "social";
                }
                if (Regex.IsMatch(innerText, @"(spectre|bridge|atlas|deepseek|python|node|git)", RegexOptions.IgnoreCase) && Config.Zones.Any(z => z.Id == "dev"))
                {
                    item.ContentReason = "开发/自动化工具";
                    return "dev";
                }
                if (Config.Zones.Any(z => z.Id == "tools"))
                {
                    item.ContentReason = string.Format("便携软件目录 ({0} 程序)", item.InnerExeCount);
                    return "tools";
                }
            }

            // 6. Logs / Network Captures / Configs / Scripts
            if (item.InnerLogCount >= 2 && (double)item.InnerLogCount / sampledTotal >= 0.45 && Config.Zones.Any(z => z.Id == "dev"))
            {
                item.ContentReason = string.Format("日志/配置目录 ({0} 项)", item.InnerLogCount);
                return "dev";
            }

            // 7. Single-image folder (e.g., 1 PNG/JPG inside)
            if (item.InnerImageCount >= 1 && item.FileCount <= 3 && item.InnerCodeCount == 0 && Config.Zones.Any(z => z.Id == "design"))
            {
                item.ContentReason = "图片素材目录";
                return "design";
            }

            return null; // Fall back to keyword matching
        }

        /// <summary>
        /// Universal multi-signal classifier inspired by open-source desktop organizers (DropIt / organize / DesktopOrganizer / PE FileVersionInfo):
        /// Layer 2: .url protocol schemes (steam://, epic://, vscode://, ecommerce domains)
        /// Layer 3: Windows PE FileVersionInfo (CompanyName / ProductName / FileDescription) + TargetPath ecosystem
        /// </summary>
        private string ClassifyByUrlAndPeMetadata(DesktopItem item)
        {
            // Layer 2: .url protocol scheme inspection
            if (!string.IsNullOrEmpty(item.UrlProtocolTarget))
            {
                string u = item.UrlProtocolTarget.ToLowerInvariant();
                if (u.StartsWith("steam://") || u.StartsWith("com.epicgames.launcher://") || u.StartsWith("uplay://") ||
                    u.StartsWith("battlenet://") || u.StartsWith("origin://") || u.StartsWith("riotclient://") || u.StartsWith("xbox://"))
                {
                    // Exception: Wallpaper Engine runs via Steam protocol but is a desktop customization tool!
                    if (item.Name.IndexOf("wallpaper", StringComparison.OrdinalIgnoreCase) >= 0)
                    {
                        item.ContentReason = "桌面美化工具 (Steam)";
                        return HasZone("tools") ? "tools" : null;
                    }
                    item.ContentReason = "游戏启动协议 (" + u.Split(':')[0] + "://)";
                    return HasZone("social") ? "social" : null;
                }
                if (u.StartsWith("vscode://") || u.StartsWith("cursor://") || u.StartsWith("github-windows://") || u.StartsWith("jetbrains://") ||
                    u.Contains("github.com") || u.Contains("gitlab.com") || u.Contains("localhost") || u.Contains("127.0.0.1"))
                {
                    item.ContentReason = "研发快捷链接";
                    return HasZone("dev") ? "dev" : null;
                }
                if (Regex.IsMatch(u, @"(shopee|tiktokshop|seller\.|amazon|temu|ozon|bigseller|aliexpress|shopify|dianxiaomi)", RegexOptions.IgnoreCase))
                {
                    item.ContentReason = "电商后台链接";
                    return HasZone("ecommerce") ? "ecommerce" : null;
                }
            }

            // Layer 3: Windows PE FileVersionInfo + Shortcut Target + OS Handler Association (OsTypeName / OsHandlerApp / OsHandlerExe)
            string metaBlob = string.Join(" ", new[]
            {
                item.PeCompany ?? "",
                item.PeProduct ?? "",
                item.PeDescription ?? "",
                item.ShortcutComment ?? "",
                item.ShortcutTarget ?? "",
                item.OsTypeName ?? "",
                item.OsHandlerApp ?? "",
                item.OsHandlerExe ?? ""
            }).Trim();

            if (string.IsNullOrWhiteSpace(metaBlob)) return null;

            string company = (item.PeCompany ?? "").ToLowerInvariant();
            string product = ((item.PeProduct ?? "") + " " + (item.OsHandlerApp ?? "") + " " + (item.OsTypeName ?? "")).ToLowerInvariant();
            string desc = (item.PeDescription ?? "").ToLowerInvariant();
            string target = ((item.ShortcutTarget ?? "") + " " + (item.OsHandlerExe ?? "")).ToLowerInvariant();
            string allMeta = metaBlob.ToLowerInvariant();
            string badge = !string.IsNullOrEmpty(item.OsTypeName) ? item.OsTypeName
                : (!string.IsNullOrEmpty(item.PeCompany) ? item.PeCompany
                : (!string.IsNullOrEmpty(item.PeProduct) ? item.PeProduct : item.PeDescription));
            if (badge.Length > 20) badge = badge.Substring(0, 20);

            // 3A. E-commerce / Fingerprint Browsers / Cross-Border ERP
            if (HasZone("ecommerce") && Regex.IsMatch(allMeta,
                @"(ziniao|紫鸟|superbrowser|adspower|hubstudio|bitbrowser|比特浏览器|morelogin|roxybrowser|bigseller|dianxiaomi|店小秘|miaoshou|妙手|qianniu|千牛|aliwangwang|阿里旺旺|fingerprint\s*browser|指纹浏览器|跨境电商|跨境浏览器)",
                RegexOptions.IgnoreCase))
            {
                item.ContentReason = string.IsNullOrEmpty(badge) ? "电商/指纹浏览器" : ("电商工具 · " + badge);
                return "ecommerce";
            }

            // 3B. Software Development / IDEs / Terminals / SSH / VMs / Databases / AI Dev
            if (HasZone("dev") && (
                Regex.IsMatch(company, @"(jetbrains|github|anysphere|codeium|docker|postman|apifox|navicat|dbeaver|python software|openjs|vmware|oracle.*virtualbox|hashicorp|atlassian|sublimetext|notepad\+\+|git for windows|anthropic|deepseek|ollama|netsarang|mobatek)", RegexOptions.IgnoreCase) ||
                Regex.IsMatch(target, @"(\\jetbrains\\|\\microsoft vs code\\|\\git\\|\\python|\\nodejs\\|\\docker\\|\\android studio\\|\\cursor\\|\\trae\\|\\windsurf\\|\\antigravity\\|xshell\.exe|mobaxterm|putty\.exe|vmware\.exe|virtualbox\.exe)", RegexOptions.IgnoreCase) ||
                Regex.IsMatch(product + " " + desc, @"(visual studio|code editor|integrated development|source code|git bash|terminal emulator|ssh client|database manager|api client|docker desktop|virtual machine|compiler|debugger|xshell|mobaxterm|开发工具|代码编辑器|终端|数据库|抓包|接口调试|虚拟机)", RegexOptions.IgnoreCase)))
            {
                item.ContentReason = string.IsNullOrEmpty(badge) ? "研发工具" : ("研发 · " + badge);
                return "dev";
            }

            // 3C. Creative Design / Photo / Video / 3D / CAD / Audio Production
            if (HasZone("design") && (
                Regex.IsMatch(company, @"(adobe|autodesk|corel|serif|blender|figma|canva|meitu|美图|wondershare|万兴|blackmagic|maxon|topaz|cyberlink|jianying|剪映|capcut|upscayl|vector magic|ogus|eagle|trimble)", RegexOptions.IgnoreCase) ||
                Regex.IsMatch(target, @"(\\adobe|\\autodesk|acad\.exe|\\jianyingpro|\\davinci|\\blender|\\figma|\\upscayl|\\eagle\\|\\vector magic\\|\\meitu\\|coreldrw\.exe|sketchup\.exe)", RegexOptions.IgnoreCase) ||
                Regex.IsMatch(product + " " + desc, @"(photoshop|illustrator|premiere|after effects|lightroom|indesign|autocad|sketchup|coreldraw|video editor|photo editor|image editor|image upscaler|vectoriz|screen recorder|3d model|cad |audio editor|obs studio|图像处理|修图|视频剪辑|素材管理|矢量|录屏|绘图|美图|出图)", RegexOptions.IgnoreCase)))
            {
                item.ContentReason = string.IsNullOrEmpty(badge) ? "设计/创作软件" : ("设计 · " + badge);
                return "design";
            }

            // 3D. Games / Social Chat / Music / Entertainment
            if (HasZone("social") && (
                Regex.IsMatch(company, @"(valve|riot games|epic games|blizzard|activision|ubisoft|electronic arts|mihoyo|hoyoverse|kuro games|telegram|discord|slack|spotify|kugou|酷狗|netease cloud|bilibili|videolan|daum|leigod|雷神|xunyou|迅游|uu加速器|feishu|lark|飞书|dingtalk|钉钉)", RegexOptions.IgnoreCase) ||
                Regex.IsMatch(target, @"(\\steam\\|\\steamapps\\|\\epic games\\|\\wegame|\\riot games\\|\\battle\.net\\|\\tencent\\(qq|weixin|wechat)|\\telegram|\\discord|\\kugou|\\lol|\\games\\|\\feishu\\|\\lark\\|\\dingtalk\\)", RegexOptions.IgnoreCase) ||
                Regex.IsMatch(product + " " + desc, @"(steam|wegame|game launcher|anti-cheat|music player|media player|instant messag|chat client|wechat|weixin|tencent qq|telegram|feishu|lark|飞书|钉钉|企业微信|游戏平台|加速器|音乐播放器|即时通讯|聊天|对战平台)", RegexOptions.IgnoreCase)))
            {
                // Avoid misclassifying Tencent's non-chat system utilities if any, and keep Wallpaper Engine in tools
                if (allMeta.Contains("wallpaper")) return null;
                item.ContentReason = string.IsNullOrEmpty(badge) ? "沟通/娱乐" : ("影音娱乐 · " + badge);
                return "social";
            }

            // 3E. System / Network Proxy / Remote Desktop / VPN / Browsers / Office / Cloud Drives / Drivers
            if (HasZone("tools") && (
                Regex.IsMatch(company, @"(google|mozilla|brave|opera|kingsoft|金山|wps|oray|向日葵|todesk|anydesk|teamviewer|rustdesk|aomei|傲梅|diskgenius|voidtools|igor pavlov|bandisoft|rarlab|nvidia|logitech|razer|corsair|intel|amd|youdao|有道|baidu|quark|pikpak|winstep|i4|爱思|hibit|openvpn|wireguard)", RegexOptions.IgnoreCase) ||
                Regex.IsMatch(target, @"(mstsc\.exe|mmc\.exe|openvpn|wireguard|todesk|anydesk|sunlogin|vncviewer)", RegexOptions.IgnoreCase) ||
                Regex.IsMatch(product + " " + desc, @"(web browser|remote desktop|remote control|proxy|vpn|v2ray|clash|office|word processor|pdf reader|dictionary|file transfer|localsend|partition|uninstaller|system cleaner|archiver|cloud drive|graphics driver|远程桌面|远程控制|浏览器|办公|词典|代理|网盘|分区|卸载|压缩|驱动|壁纸|管理控制台)", RegexOptions.IgnoreCase)))
            {
                item.ContentReason = string.IsNullOrEmpty(badge) ? "系统/效率工具" : ("效率 · " + badge);
                return "tools";
            }

            return null;
        }

        private bool HasZone(string zoneId)
        {
            return Config.Zones.Any(z => z != null && z.Id == zoneId);
        }

        private bool HasAutoRuleZone(string zoneId)
        {
            return Config.Zones.Any(z => z != null && z.Id == zoneId && !IsManualBentoZone(z));
        }

        private static readonly HashSet<string> CoreSystemVirtualLabels = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            "此电脑", "This PC", "计算机", "Computer", "我的电脑",
            "回收站", "Recycle Bin", "控制面板", "Control Panel", "网络", "Network"
        };

        internal string ClassifyZone(DesktopItem item)
        {
            if (item == null) return "";
            item.ContentReason = null;

            // Pinned single Bento tiles are immune to auto-classification (and ManualZoneOverrides)
            if (IsPinnedSingleTile(item.FullPath))
            {
                item.ContentReason = "独立固定磁贴";
                return "";
            }

            bool isVirtualShell = !string.IsNullOrEmpty(item.FullPath) && item.FullPath.StartsWith("shell::", StringComparison.OrdinalIgnoreCase);

            // Layer 1: Explicit user override always wins (works for BOTH real files AND virtual icons!)
            if (isVirtualShell)
            {
                string ov;
                if (Config.ManualZoneOverrides.TryGetValue(item.FullPath, out ov) && HasZone(ov))
                {
                    item.ContentReason = "手动指定分区";
                    return ov;
                }
                string curUser = Environment.UserName ?? "";
                if (CoreSystemVirtualLabels.Contains(item.DisplayName) ||
                    (!string.IsNullOrEmpty(curUser) && item.DisplayName.Equals(curUser, StringComparison.OrdinalIgnoreCase)))
                {
                    item.ContentReason = "Windows 系统原生入口";
                    if (HasZone("system")) return "system";
                    return HasZone("tools") ? "tools" : Config.Zones[0].Id;
                }
                // Non-core virtual/namespace app icons (e.g. 紫鸟, Spectre, 飞书, Internet Explorer) FALL THROUGH to full keyword classification!
            }
            else
            {
                string normPath = Path.GetFullPath(item.FullPath).ToLowerInvariant();
                foreach (var kv in Config.ManualZoneOverrides)
                {
                    if (kv.Key.StartsWith("shell::", StringComparison.OrdinalIgnoreCase)) continue;
                    if (Path.GetFullPath(kv.Key).ToLowerInvariant() == normPath && HasZone(kv.Value))
                    {
                        item.ContentReason = "手动指定分区";
                        return kv.Value;
                    }
                }
            }

            // Layer 2A: Remote Desktop / Remote Control connection shortcuts (by extension OR OS handler mstsc.exe / "远程桌面") -> ALWAYS "tools"!
            if (HasAutoRuleZone("tools") && (
                (!string.IsNullOrEmpty(item.Extension) && RemoteDesktopExts.Contains(item.Extension)) ||
                (!string.IsNullOrEmpty(item.OsHandlerExe) && item.OsHandlerExe.IndexOf("mstsc.exe", StringComparison.OrdinalIgnoreCase) >= 0) ||
                (!string.IsNullOrEmpty(item.OsTypeName) && Regex.IsMatch(item.OsTypeName, @"(远程桌面|remote desktop)", RegexOptions.IgnoreCase))))
            {
                item.ContentReason = string.IsNullOrEmpty(item.OsTypeName) ? "远程桌面连接" : item.OsTypeName;
                return "tools";
            }

            // Layer 2B: For direct shortcuts/executables, inspect .url protocol & PE FileVersionInfo binary metadata FIRST!
            if (item.Kind == "shortcut" || item.Extension == ".exe")
            {
                string byMeta = ClassifyByUrlAndPeMetadata(item);
                if (!string.IsNullOrEmpty(byMeta)) return byMeta;
            }

            // Layer 3: For directories, inspect ACTUAL INNER CONTENTS (code repos, media, spreadsheets, portable exes + their PE metadata!)
            if (item.Kind == "directory")
            {
                string byContent = ClassifyFolderByContents(item);
                if (!string.IsNullOrEmpty(byContent)) return byContent;
                if (!string.IsNullOrEmpty(item.PeCompany) || !string.IsNullOrEmpty(item.PeProduct) || !string.IsNullOrEmpty(item.PeDescription))
                {
                    string byInnerPe = ClassifyByUrlAndPeMetadata(item);
                    if (!string.IsNullOrEmpty(byInnerPe)) return byInnerPe;
                }
            }

            // Layer 4: Keyword scoring across filename (always) + target/PE/OS metadata (for apps/shortcuts/dirs/non-media files ONLY,
            // so generic photo/WPS viewers like photolaunch.exe or wps.exe NEVER hijack .png images or e-commerce .xlsx spreadsheets!)
            bool isGenericMediaOrSheet = !string.IsNullOrEmpty(item.Extension) &&
                (LooseMediaExts.Contains(item.Extension) || SpreadsheetContentExts.Contains(item.Extension));
            string haystack = isGenericMediaOrSheet
                ? item.Name.ToLowerInvariant()
                : (item.Name + " " + (item.ShortcutTarget ?? "") + " " + (item.OsTypeName ?? "") + " " + (item.OsHandlerApp ?? "") + " " + (item.PeCompany ?? "") + " " + (item.PeProduct ?? "") + " " + (item.PeDescription ?? "") + " " + string.Join(" ", item.TopChildren.Take(6))).ToLowerInvariant();
            string lowerName = item.Name.ToLowerInvariant();

            string bestId = null;
            int bestScore = 0;
            var zonesSnapshot = GetZonesSnapshot();
            foreach (var z in zonesSnapshot)
            {
                // "system" zone is STRICTLY reserved for Windows native shell virtual entries (Layer 1) or explicit manual overrides;
                // manual Bento groups ("manual_group") are also exempt from automatic keyword scoring.
                if (z == null || string.Equals(z.Id, "system", StringComparison.OrdinalIgnoreCase) || IsManualBentoZone(z)) continue;
                int score = 0;
                foreach (string kw in z.Keywords)
                {
                    string k = kw.Trim().ToLowerInvariant();
                    if (string.IsNullOrEmpty(k)) continue;
                    if (lowerName.Contains(k)) score += 10 + Math.Min(k.Length, 8);
                    else if (haystack.Contains(k)) score += 4 + Math.Min(k.Length, 5);
                }
                if (score > bestScore) { bestScore = score; bestId = z.Id; }
            }
            if (bestId != null) return bestId;

            // Layer 5: Domain-certain data types FIRST (spreadsheets -> ecommerce, images/media -> design),
            // then OS File-Association Handler Semantics (asks Windows what REAL local app opens this file!)
            if (!string.IsNullOrEmpty(item.Extension) && SpreadsheetContentExts.Contains(item.Extension) && HasAutoRuleZone("ecommerce"))
            {
                item.ContentReason = "数据表格";
                return "ecommerce";
            }
            if (!string.IsNullOrEmpty(item.Extension) && LooseMediaExts.Contains(item.Extension) && HasAutoRuleZone("design"))
            {
                item.ContentReason = string.IsNullOrEmpty(item.OsTypeName) ? "图像/影音素材" : item.OsTypeName;
                return "design";
            }
            if (item.Kind == "file" && (!string.IsNullOrEmpty(item.OsHandlerExe) || !string.IsNullOrEmpty(item.OsTypeName) || !string.IsNullOrEmpty(item.PeCompany)))
            {
                string byOsHandler = ClassifyByUrlAndPeMetadata(item);
                if (!string.IsNullOrEmpty(byOsHandler)) return byOsHandler;
            }

            // Layer 6: Comprehensive 120+ file extension taxonomy + OS PerceivedType fallback
            if (!string.IsNullOrEmpty(item.Extension))
            {
                if (DesignContentExts.Contains(item.Extension) && HasAutoRuleZone("design")) { item.ContentReason = "图像/影音文件"; return "design"; }
                if (CodeContentExts.Contains(item.Extension) && HasAutoRuleZone("dev")) { item.ContentReason = "源码/脚本文件"; return "dev"; }
                if (LogConfigExts.Contains(item.Extension) && HasAutoRuleZone("dev")) { item.ContentReason = "配置/日志/数据文件"; return "dev"; }
                if (SpreadsheetContentExts.Contains(item.Extension) && HasAutoRuleZone("ecommerce")) { item.ContentReason = "数据表格"; return "ecommerce"; }
                if (DocContentExts.Contains(item.Extension) && HasAutoRuleZone("tools")) { item.ContentReason = "文档资料"; return "tools"; }

                foreach (var z in zonesSnapshot)
                {
                    if (z == null || string.Equals(z.Id, "system", StringComparison.OrdinalIgnoreCase) || IsManualBentoZone(z)) continue;
                    if (z.Extensions != null && z.Extensions.Any(e => e.Equals(item.Extension, StringComparison.OrdinalIgnoreCase)))
                        return z.Id;
                }
            }

            // OS PerceivedType semantic fallback (works even for uncommon extensions on any PC!)
            if (item.OsPerceivedType == 2 || item.OsPerceivedType == 4) // image / video
            {
                if (HasAutoRuleZone("design")) { item.ContentReason = string.IsNullOrEmpty(item.OsTypeName) ? "系统识别图像/视频" : item.OsTypeName; return "design"; }
            }
            else if (item.OsPerceivedType == 3 && HasAutoRuleZone("social")) // audio
            {
                item.ContentReason = string.IsNullOrEmpty(item.OsTypeName) ? "系统识别音频" : item.OsTypeName;
                return "social";
            }
            else if ((item.OsPerceivedType == 5 || item.OsPerceivedType == 6 || item.OsPerceivedType == 7) && HasAutoRuleZone("tools"))
            {
                item.ContentReason = string.IsNullOrEmpty(item.OsTypeName) ? "系统/文档/压缩包" : item.OsTypeName;
                return "tools";
            }

            if (HasAutoRuleZone("tools")) return "tools";
            var zones = GetZonesSnapshot();
            var fallback = zones.FirstOrDefault(z => z != null && !string.Equals(z.Id, "system", StringComparison.OrdinalIgnoreCase) && !IsManualBentoZone(z))
                ?? zones.FirstOrDefault(z => z != null && !string.Equals(z.Id, "system", StringComparison.OrdinalIgnoreCase));
            return fallback != null ? fallback.Id : (zones.Count > 0 ? zones[0].Id : "tools");
        }

    }
}
