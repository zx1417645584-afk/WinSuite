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
        // --- Loose-File-Only Smart Folder Organizer (Images / Docs / Archives ONLY!) ---

        public List<LooseFilePlanItem> BuildLooseFilePlan()
        {
            var plan = new List<LooseFilePlanItem>();
            if (LatestSnapshot == null) return plan;

            foreach (var item in LatestSnapshot.Items.Where(i => i.IsLooseFile))
            {
                string folder = GetLooseFileTargetFolder(item);
                string targetPath = Path.Combine(UserDesktopPath, folder, item.Name);
                string typeLabel = item.FileTypeGroup == "images_media" ? "图片/影音"
                    : item.FileTypeGroup == "documents" ? "文档/表格"
                    : item.FileTypeGroup == "archives" ? "压缩包"
                    : item.FileTypeGroup == "temp_debug" ? "临时/抓包" : "其他文件";

                plan.Add(new LooseFilePlanItem
                {
                    ItemId = item.Id,
                    ItemName = item.Name,
                    SourcePath = item.FullPath,
                    TargetFolderName = folder,
                    TargetPath = targetPath,
                    FileTypeLabel = typeLabel,
                    SizeBytes = item.SizeBytes,
                    Selected = true
                });
            }
            return plan;
        }

        public static bool IsFileLocked(string path)
        {
            if (string.IsNullOrEmpty(path) || !File.Exists(path)) return false;
            try
            {
                using (var fs = new FileStream(path, FileMode.Open, FileAccess.ReadWrite, FileShare.None))
                {
                    return false;
                }
            }
            catch (IOException)
            {
                return true;
            }
            catch
            {
                return false;
            }
        }

        public Action<List<string>> OnPathsRestoredByUndo;
        public Action<List<string>> OnPathsArchived;

        public TransactionRecord ExecuteLooseFileMoves(IEnumerable<LooseFilePlanItem> items, string title)
        {
            var rec = new TransactionRecord
            {
                Id = Guid.NewGuid().ToString("N"),
                Timestamp = DateTime.Now.ToString("yyyy-MM-dd HH:mm:ss"),
                Title = title,
                Type = "organize"
            };

            var archivedNames = new List<string>();
            foreach (var it in items)
            {
                if (IsSelfProject(it.SourcePath) || !File.Exists(it.SourcePath)) continue;
                try
                {
                    string dest = GetUniquePath(it.TargetPath);
                    SafeMove(it.SourcePath, dest);
                    rec.Entries.Add(new TransactionEntry { SourcePath = it.SourcePath, TargetPath = dest, Action = "move", Ok = true });
                    string fn = Path.GetFileName(it.SourcePath);
                    if (!string.IsNullOrEmpty(fn)) archivedNames.Add(fn);
                }
                catch (Exception ex)
                {
                    rec.Entries.Add(new TransactionEntry { SourcePath = it.SourcePath, TargetPath = it.TargetPath, Action = "move", Ok = false, Error = ex.Message });
                }
            }
            if (archivedNames.Count > 0 && OnPathsArchived != null)
            {
                try { OnPathsArchived(archivedNames); } catch (Exception diagEx) { DiagLog.Swallow("DesktopEngine.Cleanup.ExecuteLooseFileMoves", diagEx); }
            }
            RecordTransaction(rec);
            Win32Desktop.NotifyDesktopDirectoryChanged(UserDesktopPath);
            return rec;
        }

        // --- Cleanup Radar (6 Kleaner Engines) ---

        private static string NormalizeShortcutFamily(DesktopItem item)
        {
            string lower = (item.DisplayName + " " + (item.ShortcutTarget ?? "")).ToLowerInvariant();
            if (lower.Contains("ziniao") || lower.Contains("紫鸟")) return "紫鸟浏览器 (Ziniao)";
            if (lower.Contains("v2rayn")) return "v2rayN";
            if (lower.Contains("anydesk")) return "AnyDesk";
            if (lower.Contains("wechat") || lower.Contains("weixin") || lower.Contains("微信")) return "微信";
            if (lower.Contains("chrome.exe")) return "Google Chrome";
            if (lower.Contains("photoshop.exe")) return "Adobe Photoshop";

            if (!string.IsNullOrEmpty(item.ShortcutTarget))
            {
                string b = Path.GetFileName(item.ShortcutTarget).ToLowerInvariant();
                if (b == "launcher.exe" || b == "start.exe" || b == "app.exe" || b == "main.exe" || b == "client.exe" || b == "run.exe")
                    return item.ShortcutTarget.ToLowerInvariant();
                return b;
            }
            return null;
        }

        private static CleanupFinding MakeFinding(DesktopItem item, string severity, string engine, string title, string what, string why, string impact, long reclaim, string action)
        {
            return new CleanupFinding
            {
                Id = engine + ":" + item.Id,
                ItemId = item.Id,
                ItemName = item.Name,
                FullPath = item.FullPath,
                Source = item.Source,
                Kind = item.Kind,
                Extension = item.Extension,
                HasThumbnail = item.HasThumbnail,
                Severity = severity,
                Engine = engine,
                Title = title,
                WhatIsIt = what,
                WhyCleanable = why,
                Impact = impact,
                ReclaimBytes = reclaim,
                SafeAction = action
            };
        }

        private static CleanupSummary AnalyzeCleanup(List<DesktopItem> items)
        {
            var summary = new CleanupSummary();
            var active = items.Where(i => !i.IsProtected && !i.IsSelfProject).ToList();
            var dirNames = new HashSet<string>(items.Where(i => i.Kind == "directory").Select(i => i.Name.ToLowerInvariant()));

            foreach (var it in active.Where(i => i.IsBrokenShortcut))
            {
                summary.Findings.Add(MakeFinding(it, "critical", "broken_shortcut",
                    "失效快捷方式（目标已丢失）",
                    string.Format("桌面快捷方式，指向 {0}。", string.IsNullOrEmpty(it.ShortcutTarget) ? "未知路径" : it.ShortcutTarget),
                    "目标程序或目录已不存在，双击无法打开，属于纯残留死链图标。",
                    "移入回收站仅清理该无效图标，不影响任何软件或数据。",
                    it.SizeBytes, "recycle"));
            }

            foreach (var it in active.Where(i => i.IsEmpty && i.Kind != "shortcut"))
            {
                bool isDir = it.Kind == "directory";
                summary.Findings.Add(MakeFinding(it, "critical", "empty_item",
                    isDir ? "纯空文件夹（无有效文件）" : "0 字节空白文件",
                    isDir ? string.Format("桌面空目录{0}。", it.TopChildren.Count > 0 ? "（仅含空子目录 " + string.Join(", ", it.TopChildren.Take(3)) + "）" : "")
                          : string.Format("大小为 0 字节的空白 {0} 文件。", it.Extension),
                    "内部没有任何实际数据，白白占掉 1 个桌面格子。",
                    "安全移入回收站，零数据损失。",
                    it.SizeBytes, "recycle"));
            }

            var famMap = new Dictionary<string, List<DesktopItem>>();
            foreach (var it in active.Where(i => i.Kind == "shortcut" && !i.IsBrokenShortcut))
            {
                string fam = NormalizeShortcutFamily(it);
                if (string.IsNullOrEmpty(fam)) continue;
                List<DesktopItem> grp;
                if (!famMap.TryGetValue(fam, out grp)) { grp = new List<DesktopItem>(); famMap[fam] = grp; }
                grp.Add(it);
            }
            foreach (var kv in famMap)
            {
                if (kv.Value.Count <= 1) continue;
                var sorted = kv.Value.OrderByDescending(x => x.ModifiedAt).ToList();
                var keeper = sorted[0];
                foreach (var dup in sorted.Skip(1))
                {
                    summary.Findings.Add(MakeFinding(dup, "recommended", "duplicate_shortcut",
                        string.Format("重复快捷方式（{0} 共 {1} 个）", kv.Key, kv.Value.Count),
                        string.Format("指向 {0}（位于{1}）。", dup.ShortcutTarget ?? dup.Name, dup.Source == "public" ? "公共桌面" : "用户桌面"),
                        string.Format("桌面上已有更新的同类入口「{0}」，留 1 个即可省出格子。", keeper.Name),
                        "清理重复快捷方式不影响程序本体。",
                        dup.SizeBytes, "recycle"));
                }
            }

            foreach (var it in active.Where(i => i.Kind == "file" && ArchiveExts.Contains(i.Extension)))
            {
                string baseName = Regex.Replace(it.Name, @"\.(zip|rar|7z|tar\.gz|tgz|tar|gz)$", "", RegexOptions.IgnoreCase).ToLowerInvariant();
                string matched = dirNames.FirstOrDefault(d => d == baseName || baseName.StartsWith(d + "-") || baseName.StartsWith(d + "_") || (baseName.Contains("-portable") && baseName.Replace("-portable", "") == d));
                if (matched != null)
                {
                    summary.Findings.Add(MakeFinding(it, "recommended", "redundant_archive",
                        string.Format("已解压的冗余压缩包（释放 {0}）", FormatUtil.FormatBytes(it.SizeBytes)),
                        string.Format("桌面压缩包（{0}），对应目录「{1}/」已存在。", FormatUtil.FormatBytes(it.SizeBytes), matched),
                        "解压后原压缩包通常不再需要留在桌面，长期堆积占空间又占格子。",
                        "移入回收站不会影响已解压的文件夹。",
                        it.SizeBytes, "recycle"));
                }
            }

            foreach (var it in active.Where(i => !i.IsEmpty && !i.IsBrokenShortcut))
            {
                string ln = it.Name.ToLowerInvariant();
                if (it.Extension == ".har")
                {
                    summary.Findings.Add(MakeFinding(it, "review", "temp_clutter",
                        string.Format("浏览器接口抓包文件（{0}）", FormatUtil.FormatBytes(it.SizeBytes)),
                        "HTTP 网络抓包日志（.har）。",
                        "一般仅用于一次性接口调试，体积偏大且可能含 Cookie。",
                        "排查完成后建议移入回收站。",
                        it.SizeBytes, "recycle"));
                    continue;
                }
                if (ln.StartsWith(".temp") || ln.Contains("_upscayl_") || ln == "临时文件")
                {
                    summary.Findings.Add(MakeFinding(it, "review", "temp_clutter",
                        string.Format("临时/超分过程图像（{0}）", FormatUtil.FormatBytes(it.SizeBytes)),
                        it.Kind == "directory"
                            ? string.Format("临时目录「{0}」，内含 {1} 个文件。", it.Name, it.FileCount)
                            : string.Format("带 .temp 或 Upscayl 超分后缀的临时图（{0}）。", FormatUtil.FormatBytes(it.SizeBytes)),
                        "属于修图或 AI 生图过程生成的临时产物，单张常占数十 MB。",
                        "建议点「定位查看」确认已用完后再送回收站。",
                        it.SizeBytes, "recycle"));
                    continue;
                }
                if (it.Extension == ".exe" && Regex.IsMatch(it.Name, @"\(\d+\)(\(\d+\))?\.exe$", RegexOptions.IgnoreCase))
                {
                    summary.Findings.Add(MakeFinding(it, "review", "temp_clutter",
                        string.Format("重复下载的程序副本（{0}）", FormatUtil.FormatBytes(it.SizeBytes)),
                        string.Format("带重复编号 ({0}) 的 .exe 文件。", it.Name),
                        "浏览器多次下载留下的重复副本。",
                        "确认已有副本后可安全清理。",
                        it.SizeBytes, "recycle"));
                    continue;
                }
                if (Regex.IsMatch(it.Name, @"^新建文件夹(\s*\(\d+\))?$", RegexOptions.IgnoreCase) ||
                    Regex.IsMatch(it.Name, @"^新建文本文档(\s*\(\d+\))?\.txt$", RegexOptions.IgnoreCase) ||
                    Regex.IsMatch(it.Name, @"^(\d)\1{4,}$"))
                {
                    string preview = it.TopChildren.Count > 0 ? "内含：" + string.Join("、", it.TopChildren.Take(3)) : "修改于 " + it.ModifiedAt.ToString("yyyy-MM-dd");
                    summary.Findings.Add(MakeFinding(it, "review", "temp_clutter",
                        "未命名/随意命名的杂乱项",
                        string.Format("{0}「{1}」（{2}）。", it.Kind == "directory" ? "文件夹" : "文件", it.Name, preview),
                        "命名缺乏语义，极易成为遗忘杂物。",
                        "请先查看内容确认无用后再清理。",
                        it.SizeBytes, "inspect"));
                }
            }

            foreach (var it in active)
            {
                if (it.Kind == "file" && (it.Extension == ".txt" || it.Extension == ".env" || it.Extension == ".key") &&
                    it.SizeBytes > 0 && Regex.IsMatch(it.Name, @"(api[-_]?key|deepseek[-_]?key|secret|token|password|密码)", RegexOptions.IgnoreCase))
                {
                    summary.Findings.Add(MakeFinding(it, "security", "sensitive_secret",
                        "疑似明文密钥/敏感凭证暴露在桌面",
                        string.Format("含密钥关键词的明文文件「{0}」（{1}）。", it.Name, FormatUtil.FormatBytes(it.SizeBytes)),
                        "API Key 放桌面存在录屏/远程协助泄露风险，建议转存密码库。",
                        "请勿直接误删！请先安全备份再移出桌面。",
                        0, "secure_move"));
                }

                if (!summary.Findings.Any(f => f.ItemId == it.Id) && it.SizeBytes >= 80L * 1024L * 1024L)
                {
                    summary.Findings.Add(MakeFinding(it, "optimize", "large_cold",
                        string.Format("桌面大体积占用（{0}{1}）", FormatUtil.FormatBytes(it.SizeBytes), it.SizeApprox ? "+" : ""),
                        string.Format("{0}「{1}」，距上次修改 {2} 天。", it.Kind == "directory" ? "目录" : "文件", it.Name, it.DaysSinceModified),
                        "大体积素材库放在桌面会拖慢扫描与备份，建议按需迁移至数据盘。",
                        "建议先定位查看后再决定迁移或清理。",
                        it.SizeBytes, "archive"));
                }
            }

            var order = new Dictionary<string, int> { { "critical", 0 }, { "security", 1 }, { "recommended", 2 }, { "review", 3 }, { "optimize", 4 } };
            summary.Findings.Sort(delegate(CleanupFinding a, CleanupFinding b)
            {
                int oa = order.ContainsKey(a.Severity) ? order[a.Severity] : 9;
                int ob = order.ContainsKey(b.Severity) ? order[b.Severity] : 9;
                if (oa != ob) return oa.CompareTo(ob);
                return b.ReclaimBytes.CompareTo(a.ReclaimBytes);
            });

            var seenReclaim = new HashSet<string>();
            foreach (var f in summary.Findings)
            {
                if (summary.CountsBySeverity.ContainsKey(f.Severity))
                    summary.CountsBySeverity[f.Severity]++;
                if ((f.Severity == "critical" || f.Severity == "recommended" || f.Severity == "review") && seenReclaim.Add(f.ItemId))
                    summary.TotalReclaimBytes += f.ReclaimBytes;
            }

            summary.TotalFindings = summary.Findings.Count;
            double penalty = summary.CountsBySeverity["critical"] * 5.0
                + summary.CountsBySeverity["recommended"] * 3.5
                + summary.CountsBySeverity["review"] * 1.8
                + summary.CountsBySeverity["security"] * 5.0
                + Math.Max(0, items.Count - 45) * 0.25;
            summary.HealthScore = Math.Max(25, Math.Min(100, (int)Math.Round(100.0 - penalty)));
            return summary;
        }

        private static void ApplySeverityToItems(List<DesktopItem> items, CleanupSummary summary)
        {
            var rank = new Dictionary<string, int> { { "critical", 0 }, { "security", 1 }, { "recommended", 2 }, { "review", 3 }, { "optimize", 4 } };
            var byId = items.ToDictionary(i => i.Id, i => i);
            foreach (var f in summary.Findings)
            {
                DesktopItem it;
                if (!byId.TryGetValue(f.ItemId, out it)) continue;
                if (string.IsNullOrEmpty(it.CleanupSeverity) || rank[f.Severity] < rank[it.CleanupSeverity])
                    it.CleanupSeverity = f.Severity;
            }
        }

        // --- Transactions & Undo ---

        public List<TransactionRecord> LoadTransactions()
        {
            return JsonStore.Load<List<TransactionRecord>>(TransactionsPath) ?? new List<TransactionRecord>();
        }

        public void RecordTransaction(TransactionRecord rec)
        {
            var all = LoadTransactions();
            all.Insert(0, rec);
            if (all.Count > 100) all = all.Take(100).ToList();
            JsonStore.Save(TransactionsPath, all);
        }

        public string UndoTransaction(string txId)
        {
            var all = LoadTransactions();
            var rec = all.FirstOrDefault(r => r.Id == txId);
            if (rec == null) return "未找到该操作记录";
            if (rec.Undone) return "该批操作已经撤销过";
            if (rec.Type == "cleanup") return "回收站清理项请直接在 Windows 回收站中还原";

            int restored = 0;
            int failed = 0;
            var restoredPaths = new List<string>();
            for (int i = rec.Entries.Count - 1; i >= 0; i--)
            {
                var e = rec.Entries[i];
                if (!e.Ok) continue;
                try
                {
                    if (File.Exists(e.TargetPath) || Directory.Exists(e.TargetPath))
                    {
                        string oldParent = Path.GetDirectoryName(e.TargetPath);
                        string restoredDest = GetUniquePath(e.SourcePath);
                        SafeMove(e.TargetPath, restoredDest);
                        CleanEmptyDir(oldParent);
                        restoredPaths.Add(restoredDest);
                        restored++;
                    }
                    else failed++;
                }
                catch { failed++; }
            }

            if (restoredPaths.Count > 0 && OnPathsRestoredByUndo != null)
            {
                try { OnPathsRestoredByUndo(restoredPaths); } catch (Exception diagEx) { DiagLog.Swallow("DesktopEngine.Cleanup.UndoTransaction", diagEx); }
            }

            if (restored > 0)
            {
                rec.Undone = true;
                rec.UndoneAt = DateTime.Now.ToString("yyyy-MM-dd HH:mm:ss");
                JsonStore.Save(TransactionsPath, all);
            }
            return string.Format("已撤销并还原 {0} 项{1}", restored, failed > 0 ? string.Format("（{0} 项失败）", failed) : "");
        }

        private static string GetUniquePath(string path)
        {
            if (!File.Exists(path) && !Directory.Exists(path)) return path;
            string dir = Path.GetDirectoryName(path);
            string ext = Path.GetExtension(path);
            string baseName = Path.GetFileNameWithoutExtension(path);
            for (int i = 1; i < 999; i++)
            {
                string cand = Path.Combine(dir, string.Format("{0} ({1}){2}", baseName, i, ext));
                if (!File.Exists(cand) && !Directory.Exists(cand)) return cand;
            }
            return Path.Combine(dir, baseName + "_" + DateTime.Now.Ticks + ext);
        }

        private static void SafeMove(string src, string dest)
        {
            string dir = Path.GetDirectoryName(dest);
            if (!string.IsNullOrEmpty(dir)) Directory.CreateDirectory(dir);
            if (Directory.Exists(src)) Directory.Move(src, dest);
            else if (File.Exists(src)) File.Move(src, dest);
        }

        private static void CleanEmptyDir(string dir)
        {
            try
            {
                if (string.IsNullOrEmpty(dir) || !Directory.Exists(dir)) return;
                if (Directory.GetFileSystemEntries(dir).Length == 0) Directory.Delete(dir);
            }
            catch (Exception diagEx) { DiagLog.Swallow("DesktopEngine.Cleanup.CleanEmptyDir", diagEx); }
        }

        public async Task<List<AiSuggestion>> RequestAiSuggestionsAsync()
        {
            var ai = GetAiConfigSnapshot();
            if (!ai.Enabled || string.IsNullOrWhiteSpace(ai.BaseUrl) || string.IsNullOrWhiteSpace(ai.Model))
                throw new InvalidOperationException("请先勾选启用 AI 并填写接口地址与模型名");
            var snap = LatestSnapshot;
            if (snap == null) throw new InvalidOperationException("请等待桌面扫描完成");

            var ser = new JavaScriptSerializer();
            var zones = GetZonesSnapshot().Select(z => new { id = z.Id, name = z.Name, desc = z.Description }).ToList();
            var items = snap.Items.Where(i => !i.IsSelfProject).Take(25)
                .Select(i => new { id = i.Id, name = i.Name, kind = i.Kind, ext = i.Extension, zone = i.ZoneId, children = i.TopChildren.Take(4) }).ToList();

            string prompt = "你是桌面整理助手。请根据以下桌面文件元信息（不含文件内容），针对命名混乱或分区不够准确的条目，输出 JSON 数组：[{\"itemId\":\"...\",\"suggestedZoneId\":\"...\",\"suggestedName\":\"可选\",\"reason\":\"简短中文理由\"}]，不要输出 Markdown 代码块。\n分区："
                + ser.Serialize(zones) + "\n文件：" + ser.Serialize(items);

            string endpoint = ai.BaseUrl.TrimEnd('/') + "/chat/completions";
            using (var http = new HttpClient { Timeout = TimeSpan.FromSeconds(35) })
            {
                if (!string.IsNullOrWhiteSpace(ai.ApiKey))
                    http.DefaultRequestHeaders.Authorization = new AuthenticationHeaderValue("Bearer", ai.ApiKey.Trim());

                var payload = new
                {
                    model = ai.Model.Trim(),
                    temperature = 0.2,
                    messages = new[]
                    {
                        new { role = "system", content = "你只输出合法的 JSON 数组。" },
                        new { role = "user", content = prompt }
                    }
                };
                var resp = await http.PostAsync(endpoint, new StringContent(ser.Serialize(payload), Encoding.UTF8, "application/json"));
                string body = await resp.Content.ReadAsStringAsync();
                if (!resp.IsSuccessStatusCode)
                    throw new Exception(string.Format("AI 请求失败 ({0})", (int)resp.StatusCode));

                var root = ser.Deserialize<Dictionary<string, object>>(body);
                var choices = root["choices"] as System.Collections.ArrayList;
                var first = choices[0] as Dictionary<string, object>;
                var msg = first["message"] as Dictionary<string, object>;
                string content = (msg["content"] ?? "[]").ToString().Trim();
                content = Regex.Replace(content, @"^```json\s*|^```\s*|\s*```$", "", RegexOptions.IgnoreCase).Trim();

                var arr = ser.Deserialize<List<Dictionary<string, object>>>(content) ?? new List<Dictionary<string, object>>();
                var byId = LatestSnapshot.Items.ToDictionary(i => i.Id, i => i);
                var validZones = new HashSet<string>(Config.Zones.Select(z => z.Id));

                var outList = new List<AiSuggestion>();
                foreach (var obj in arr)
                {
                    string iid = obj.ContainsKey("itemId") && obj["itemId"] != null ? obj["itemId"].ToString() : "";
                    string zid = obj.ContainsKey("suggestedZoneId") && obj["suggestedZoneId"] != null ? obj["suggestedZoneId"].ToString() : "";
                    if (!byId.ContainsKey(iid) || !validZones.Contains(zid)) continue;
                    var it = byId[iid];
                    outList.Add(new AiSuggestion
                    {
                        ItemId = it.Id,
                        ItemName = it.Name,
                        FullPath = it.FullPath,
                        SuggestedZoneId = zid,
                        SuggestedName = obj.ContainsKey("suggestedName") && obj["suggestedName"] != null ? obj["suggestedName"].ToString() : "",
                        Reason = obj.ContainsKey("reason") && obj["reason"] != null ? obj["reason"].ToString() : "AI 建议"
                    });
                }
                return outList;
            }
        }
    }
}
