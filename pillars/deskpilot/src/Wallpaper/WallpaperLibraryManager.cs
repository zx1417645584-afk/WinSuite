using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Threading;
using System.Threading.Tasks;

namespace DeskPilot
{
    public class WallpaperDeleteResult
    {
        public List<string> DeletedFolders { get; set; }
        public List<string> FailedMessages { get; set; }
        public long FreedBytes { get; set; }
        public bool StoppedRenderer { get; set; }
        public bool UnlinkedOnly { get; set; }

        public WallpaperDeleteResult()
        {
            DeletedFolders = new List<string>();
            FailedMessages = new List<string>();
        }

        public bool AnyDeleted { get { return DeletedFolders.Count > 0; } }
    }

    internal static class WallpaperLibraryManager
    {
        internal static Func<IEnumerable<string>, Task<List<TransactionEntry>>> RecycleHandler = Win32Desktop.MoveToRecycleBinAsync;

        internal static string NormalizePath(string path)
        {
            if (string.IsNullOrWhiteSpace(path)) return "";
            try { return Path.GetFullPath(path.Replace("/", "\\")).TrimEnd('\\').ToLowerInvariant(); }
            catch { return path.Replace("/", "\\").Trim().TrimEnd('\\').ToLowerInvariant(); }
        }

        internal static string ClassifySource(string normDir, string installDirNorm, string workshopDownloadRootNorm, HashSet<string> importedSet)
        {
            if (string.IsNullOrEmpty(normDir)) return "local";
            if (!string.IsNullOrEmpty(workshopDownloadRootNorm)
                && (normDir.StartsWith(workshopDownloadRootNorm + "\\", StringComparison.OrdinalIgnoreCase)
                    || string.Equals(normDir, workshopDownloadRootNorm, StringComparison.OrdinalIgnoreCase)))
                return "workshop";
            if (normDir.IndexOf("\\steamapps\\workshop\\content\\431960\\", StringComparison.OrdinalIgnoreCase) >= 0)
                return "workshop";
            if (!string.IsNullOrEmpty(installDirNorm)
                && normDir.StartsWith(installDirNorm + "\\projects\\defaultprojects\\", StringComparison.OrdinalIgnoreCase))
                return "builtin";
            if (importedSet != null && importedSet.Contains(normDir))
                return "imported";
            return "local";
        }

        internal static string GetSourceLabel(string sourceTag)
        {
            if (sourceTag == "workshop") return "工坊下载";
            if (sourceTag == "imported") return "本地导入";
            if (sourceTag == "builtin") return "引擎内置";
            return "本地库";
        }

        internal static long MeasureDirectoryStats(string dir, out DateTime latestWriteUtc)
        {
            latestWriteUtc = DateTime.MinValue;
            if (string.IsNullOrWhiteSpace(dir) || !Directory.Exists(dir)) return 0;
            if (NativeScanInterop.TryMeasureDirStats(dir, 2, 128, 800, out NativeScanInterop.DpDirStats nativeStats))
            {
                if (nativeStats.LatestWriteFileTime > 0)
                {
                    try { latestWriteUtc = DateTime.FromFileTimeUtc(nativeStats.LatestWriteFileTime); }
                    catch (Exception diagEx) { DiagLog.Swallow("WallpaperLibraryManager.FromFileTimeUtc", diagEx); }
                }
                if (latestWriteUtc == DateTime.MinValue)
                {
                    try { latestWriteUtc = Directory.GetLastWriteTimeUtc(dir); }
                    catch (Exception diagEx) { DiagLog.Swallow("WallpaperLibraryManager.DirWriteTime", diagEx); }
                }
                return (long)Math.Min((ulong)long.MaxValue, nativeStats.TotalBytes);
            }
            long total = 0;
            try
            {
                latestWriteUtc = Directory.GetLastWriteTimeUtc(dir);
                var stack = new Stack<Tuple<string, int>>();
                stack.Push(Tuple.Create(dir, 0));
                int scannedFiles = 0;
                while (stack.Count > 0 && scannedFiles < 256)
                {
                    var cur = stack.Pop();
                    string path = cur.Item1;
                    int depth = cur.Item2;
                    string[] files;
                    try { files = Directory.GetFiles(path); }
                    catch { continue; }

                    for (int i = 0; i < files.Length && scannedFiles < 256; i++)
                    {
                        scannedFiles++;
                        try
                        {
                            var fi = new FileInfo(files[i]);
                            total += fi.Length;
                            if (fi.LastWriteTimeUtc > latestWriteUtc) latestWriteUtc = fi.LastWriteTimeUtc;
                        }
                        catch (Exception diagEx) { DiagLog.Swallow("WallpaperLibraryManager.MeasureDirectoryStats", diagEx); }
                    }

                    if (depth < 2)
                    {
                        try
                        {
                            foreach (string sub in Directory.GetDirectories(path))
                                stack.Push(Tuple.Create(sub, depth + 1));
                        }
                        catch (Exception diagEx) { DiagLog.Swallow("WallpaperLibraryManager.MeasureDirectoryStats", diagEx); }
                    }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("WallpaperLibraryManager.MeasureDirectoryStats", diagEx); }
            return total;
        }

        internal static string FormatSize(long bytes)
        {
            if (bytes <= 0) return "";
            if (bytes >= 1024L * 1024L * 1024L)
                return string.Format("{0:0.00} GB", bytes / (1024.0 * 1024.0 * 1024.0));
            if (bytes >= 1024L * 1024L)
                return string.Format("{0:0.0} MB", bytes / (1024.0 * 1024.0));
            if (bytes >= 1024L)
                return string.Format("{0:0} KB", bytes / 1024.0);
            return bytes + " B";
        }

        internal static bool MatchesSearch(WeWallpaperItem item, string query)
        {
            if (item == null) return false;
            if (string.IsNullOrWhiteSpace(query)) return true;

            string[] tokens = query.Trim().Split(new[] { ' ', '\t' }, StringSplitOptions.RemoveEmptyEntries);
            if (tokens.Length == 0) return true;

            string title = item.Title ?? "";
            string id = item.Id ?? "";
            string type = item.Type ?? "";
            string folder = item.FolderPath ?? "";
            string sourceLabel = GetSourceLabel(item.SourceTag);

            for (int i = 0; i < tokens.Length; i++)
            {
                string tk = tokens[i];
                bool matched =
                    title.IndexOf(tk, StringComparison.OrdinalIgnoreCase) >= 0
                    || id.IndexOf(tk, StringComparison.OrdinalIgnoreCase) >= 0
                    || type.IndexOf(tk, StringComparison.OrdinalIgnoreCase) >= 0
                    || folder.IndexOf(tk, StringComparison.OrdinalIgnoreCase) >= 0
                    || sourceLabel.IndexOf(tk, StringComparison.OrdinalIgnoreCase) >= 0
                    || (item.IsPkg && "pkg".IndexOf(tk, StringComparison.OrdinalIgnoreCase) >= 0);
                if (!matched) return false;
            }
            return true;
        }

        internal static List<WeWallpaperItem> FilterAndSort(
            IEnumerable<WeWallpaperItem> source,
            string typeFilter,
            string localQuery,
            string globalQuery,
            string sortMode)
        {
            if (source == null) return new List<WeWallpaperItem>();
            IEnumerable<WeWallpaperItem> q = source;

            string tf = string.IsNullOrEmpty(typeFilter) ? "all" : typeFilter;
            if (tf == "downloaded")
                q = q.Where(x => x.SourceTag == "workshop");
            else if (tf == "pkg")
                q = q.Where(x => x.IsPkg);
            else if (tf == "other")
                q = q.Where(x => x.Type != "scene" && x.Type != "video" && x.Type != "web");
            else if (tf != "all")
                q = q.Where(x => string.Equals(x.Type, tf, StringComparison.OrdinalIgnoreCase));

            if (!string.IsNullOrWhiteSpace(localQuery))
                q = q.Where(x => MatchesSearch(x, localQuery));
            if (!string.IsNullOrWhiteSpace(globalQuery))
                q = q.Where(x => MatchesSearch(x, globalQuery));

            var list = q.ToList();
            string sm = string.IsNullOrEmpty(sortMode) ? "default" : sortMode;
            list.Sort(delegate(WeWallpaperItem a, WeWallpaperItem b)
            {
                if (sm == "newest")
                {
                    int cmp = b.LastModifiedUtc.CompareTo(a.LastModifiedUtc);
                    if (cmp != 0) return cmp;
                    return string.Compare(a.Title, b.Title, StringComparison.CurrentCultureIgnoreCase);
                }
                if (sm == "size")
                {
                    int cmp = b.SizeBytes.CompareTo(a.SizeBytes);
                    if (cmp != 0) return cmp;
                    return string.Compare(a.Title, b.Title, StringComparison.CurrentCultureIgnoreCase);
                }
                if (sm == "name")
                {
                    return string.Compare(a.Title, b.Title, StringComparison.CurrentCultureIgnoreCase);
                }
                if (a.IsActive != b.IsActive) return a.IsActive ? -1 : 1;
                return string.Compare(a.Title, b.Title, StringComparison.CurrentCultureIgnoreCase);
            });
            return list;
        }

        internal static bool ValidateDeleteTarget(WeWallpaperItem item, WeInstallStatus status, out string reason)
        {
            reason = "";
            if (item == null || string.IsNullOrWhiteSpace(item.FolderPath))
            {
                reason = "壁纸路径无效。";
                return false;
            }
            string full;
            try { full = Path.GetFullPath(item.FolderPath).TrimEnd('\\'); }
            catch { reason = "壁纸路径格式异常。"; return false; }

            if (!Directory.Exists(full))
            {
                reason = "壁纸目录已不存在。";
                return false;
            }

            string root;
            try { root = Path.GetPathRoot(full).TrimEnd('\\'); }
            catch { root = ""; }
            if (string.IsNullOrEmpty(root) || string.Equals(full, root, StringComparison.OrdinalIgnoreCase))
            {
                reason = "为防止误删，禁止删除磁盘根目录。";
                return false;
            }

            string norm = NormalizePath(full);
            var protectedRoots = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            string baseDir = NormalizePath(AppDomain.CurrentDomain.BaseDirectory);
            if (!string.IsNullOrEmpty(baseDir)) protectedRoots.Add(baseDir);
            try { protectedRoots.Add(NormalizePath(Environment.GetFolderPath(Environment.SpecialFolder.Windows))); } catch (Exception diagEx) { DiagLog.Swallow("WallpaperLibraryManager.ValidateDeleteTarget", diagEx); }
            try { protectedRoots.Add(NormalizePath(Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory))); } catch (Exception diagEx) { DiagLog.Swallow("WallpaperLibraryManager.ValidateDeleteTarget", diagEx); }
            try { protectedRoots.Add(NormalizePath(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile))); } catch (Exception diagEx) { DiagLog.Swallow("WallpaperLibraryManager.ValidateDeleteTarget", diagEx); }
            try { protectedRoots.Add(NormalizePath(WorkshopService.GetDownloadRootDir())); } catch (Exception diagEx) { DiagLog.Swallow("WallpaperLibraryManager.ValidateDeleteTarget", diagEx); }

            if (status != null)
            {
                if (!string.IsNullOrEmpty(status.InstallDir))
                {
                    string inst = NormalizePath(status.InstallDir);
                    protectedRoots.Add(inst);
                    protectedRoots.Add(NormalizePath(Path.Combine(status.InstallDir, "projects")));
                    protectedRoots.Add(NormalizePath(Path.Combine(status.InstallDir, @"projects\myprojects")));
                    protectedRoots.Add(NormalizePath(Path.Combine(status.InstallDir, @"projects\defaultprojects")));
                }
                if (status.WorkshopDirs != null)
                {
                    foreach (string wd in status.WorkshopDirs)
                    {
                        string wNorm = NormalizePath(wd);
                        if (!string.IsNullOrEmpty(wNorm)) protectedRoots.Add(wNorm);
                    }
                }
            }

            foreach (string pr in protectedRoots)
            {
                if (string.IsNullOrEmpty(pr)) continue;
                if (string.Equals(norm, pr, StringComparison.OrdinalIgnoreCase)
                    || pr.StartsWith(norm + "\\", StringComparison.OrdinalIgnoreCase))
                {
                    reason = "目标目录为受保护的库或程序根目录，已拦截删除。";
                    return false;
                }
            }

            bool hasMarker = File.Exists(Path.Combine(full, "project.json"))
                || WallpaperEngineController.HasDirectPkgOrMedia(full);
            if (!hasMarker && !string.IsNullOrEmpty(item.ContentFilePath))
            {
                string contentNorm = NormalizePath(item.ContentFilePath);
                hasMarker = contentNorm.StartsWith(norm + "\\", StringComparison.OrdinalIgnoreCase)
                    && File.Exists(item.ContentFilePath);
            }
            if (!hasMarker)
            {
                reason = "目录内未检测到有效的壁纸项目文件，为防误删已拦截。";
                return false;
            }
            return true;
        }

        internal static async Task<WallpaperDeleteResult> DeleteWallpapersAsync(
            IList<WeWallpaperItem> targets,
            WeInstallStatus status,
            bool unlinkOnly,
            string importsStoreOverride = null)
        {
            var result = new WallpaperDeleteResult { UnlinkedOnly = unlinkOnly };
            if (targets == null || targets.Count == 0) return result;

            var unique = new List<WeWallpaperItem>();
            var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            foreach (var wp in targets)
            {
                if (wp == null) continue;
                string key = NormalizePath(wp.FolderPath);
                if (string.IsNullOrEmpty(key) || !seen.Add(key)) continue;
                unique.Add(wp);
            }

            if (unlinkOnly)
            {
                foreach (var wp in unique)
                {
                    if (WallpaperImports.RemoveFolder(wp.FolderPath, importsStoreOverride))
                        result.DeletedFolders.Add(wp.FolderPath);
                    else
                        result.FailedMessages.Add((wp.Title ?? wp.Id) + "：该壁纸不属于单条导入记录，无法仅移出列表。");
                }
                return result;
            }

            var validItems = new List<WeWallpaperItem>();
            foreach (var wp in unique)
            {
                string reason;
                if (!ValidateDeleteTarget(wp, status, out reason))
                {
                    result.FailedMessages.Add((wp.Title ?? wp.Id) + "：" + reason);
                    continue;
                }
                validItems.Add(wp);
            }
            if (validItems.Count == 0) return result;

            bool touchesActive = validItems.Any(w => w.IsActive);
            if (touchesActive && status != null && status.IsRunning)
            {
                try
                {
                    bool quitOk = await WallpaperEngineController.SendControlAsync("quit");
                    if (quitOk)
                    {
                        result.StoppedRenderer = true;
                        await Task.Delay(450);
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("WallpaperLibraryManager.DeleteWallpapersAsync", diagEx); }
            }

            var pathToItem = new Dictionary<string, WeWallpaperItem>(StringComparer.OrdinalIgnoreCase);
            var folderPaths = new List<string>();
            foreach (var wp in validItems)
            {
                string full = Path.GetFullPath(wp.FolderPath).TrimEnd('\\');
                pathToItem[full] = wp;
                folderPaths.Add(full);
            }

            var handler = RecycleHandler ?? Win32Desktop.MoveToRecycleBinAsync;
            var entries = await handler(folderPaths);
            foreach (var entry in entries)
            {
                WeWallpaperItem wp;
                pathToItem.TryGetValue(entry.SourcePath ?? "", out wp);
                string title = wp != null ? (wp.Title ?? wp.Id) : Path.GetFileName(entry.SourcePath ?? "");
                if (entry.Ok)
                {
                    result.DeletedFolders.Add(entry.SourcePath);
                    if (wp != null)
                    {
                        result.FreedBytes += Math.Max(0, wp.SizeBytes);
                        CleanupSidecars(wp, importsStoreOverride);
                    }
                }
                else
                {
                    result.FailedMessages.Add(title + "：" + (string.IsNullOrEmpty(entry.Error) ? "删除失败（文件可能正在被占用）" : entry.Error));
                }
            }

            return result;
        }

        private static void CleanupSidecars(WeWallpaperItem wp, string importsStoreOverride)
        {
            try { WallpaperImports.RemoveFolder(wp.FolderPath, importsStoreOverride); }
            catch (Exception diagEx) { DiagLog.Swallow("WallpaperLibraryManager.CleanupSidecars", diagEx); }

            try
            {
                if (!string.IsNullOrEmpty(wp.ProjectJsonPath))
                {
                    string profilePath = WallpaperSettings.Profile(wp.ProjectJsonPath);
                    if (File.Exists(profilePath)) File.Delete(profilePath);
                    if (File.Exists(profilePath + ".deskpilot.bak")) File.Delete(profilePath + ".deskpilot.bak");
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("WallpaperLibraryManager.CleanupSidecars", diagEx); }
        }
    }
}
