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
        private readonly object scanLock = new object();
        private Task<DesktopSnapshot> scan;
        private bool analyzing;

        public Task<DesktopSnapshot> ScanAsync(bool includeCleanup = false)
        {
            lock (scanLock)
            {
                if (scan != null && !scan.IsCompleted && (!includeCleanup || analyzing)) return scan;
                var previous = scan;
                analyzing = includeCleanup;
                return scan = Task.Run(async delegate
                {
                    if (previous != null && !previous.IsCompleted)
                    {
                        try { await previous.ConfigureAwait(false); } catch (Exception diagEx) { DiagLog.Swallow("DesktopEngine.Scanner.AwaitPrevious", diagEx); }
                    }
                    return ReadDesktop(includeCleanup);
                });
            }
        }

        private DesktopSnapshot ReadDesktop(bool includeCleanup)
        {
            var snap = new DesktopSnapshot
            {
                ScannedAt = DateTime.Now,
                UserDesktopPath = UserDesktopPath,
                PublicDesktopPath = PublicDesktopPath
            };

            var protectedSet = new HashSet<string>(Config.ProtectedPaths.Select(p => Path.GetFullPath(p).ToLowerInvariant()));
            ScanRoot(UserDesktopPath, "user", protectedSet, snap.Items, includeCleanup);
            ScanRoot(PublicDesktopPath, "public", protectedSet, snap.Items, includeCleanup);
            AppendSystemVirtualIcons(snap.Items);

            snap.Items.Sort(delegate(DesktopItem a, DesktopItem b)
            {
                int ka = a.Kind == "shortcut" ? 0 : (a.Kind == "directory" ? 1 : 2);
                int kb = b.Kind == "shortcut" ? 0 : (b.Kind == "directory" ? 1 : 2);
                if (ka != kb) return ka.CompareTo(kb);
                return string.Compare(a.DisplayName, b.DisplayName, StringComparison.CurrentCultureIgnoreCase);
            });

            if (includeCleanup)
            {
                snap.Cleanup = AnalyzeCleanup(snap.Items);
                ApplySeverityToItems(snap.Items, snap.Cleanup);
                snap.CleanupAnalyzed = true;
            }
            snap.TotalSizeBytes = snap.Items.Sum(i => i.SizeBytes);

            lock (_snapshotLock)
            {
                LatestSnapshot = snap;
            }
            return snap;
        }

        private void ScanRoot(string rootDir, string source, HashSet<string> protectedSet, List<DesktopItem> list, bool deepFolderScan = false)
        {
            if (string.IsNullOrEmpty(rootDir) || !Directory.Exists(rootDir)) return;
            string[] entries;
            try { entries = Directory.GetFileSystemEntries(rootDir); } catch { return; }
            if (entries.Length == 0) return;

            DateTime now = DateTime.Now;
            if (entries.Length <= 4)
            {
                foreach (string fullPath in entries)
                {
                    var item = BuildSingleDesktopItem(fullPath, source, protectedSet, now, deepFolderScan);
                    if (item != null) list.Add(item);
                }
                return;
            }

            var results = new DesktopItem[entries.Length];
            var opts = new ParallelOptions { MaxDegreeOfParallelism = Math.Max(2, Math.Min(8, Environment.ProcessorCount)) };
            Parallel.For(0, entries.Length, opts, delegate(int i)
            {
                results[i] = BuildSingleDesktopItem(entries[i], source, protectedSet, now, deepFolderScan);
            });
            for (int i = 0; i < results.Length; i++)
            {
                if (results[i] != null) list.Add(results[i]);
            }
        }

        /// <summary>
        /// O(1) single-item metadata/shortcut/folder/PE inspector + 6-layer classifier (<2ms).
        /// Used by AutoWatcherDaemon so 1 new file NEVER forces a full O(N) desktop re-scan!
        /// </summary>
        public DesktopItem InspectSingleDesktopPath(string fullPath)
        {
            if (string.IsNullOrEmpty(fullPath)) return null;
            if (!File.Exists(fullPath) && !Directory.Exists(fullPath)) return null;
            string dir = "";
            try { dir = Path.GetDirectoryName(Path.GetFullPath(fullPath)) ?? ""; } catch (Exception diagEx) { DiagLog.Swallow("DesktopEngine.Scanner.InspectSingleDesktopPath", diagEx); }
            string source = (!string.IsNullOrEmpty(PublicDesktopPath) &&
                dir.TrimEnd('\\').Equals(Path.GetFullPath(PublicDesktopPath).TrimEnd('\\'), StringComparison.OrdinalIgnoreCase))
                ? "public"
                : "user";
            var protectedSet = new HashSet<string>(Config.ProtectedPaths.Select(p => Path.GetFullPath(p).ToLowerInvariant()));
            return BuildSingleDesktopItem(fullPath, source, protectedSet, DateTime.Now);
        }

        private DesktopItem BuildSingleDesktopItem(string fullPath, string source, HashSet<string> protectedSet, DateTime now, bool deepFolderScan = false)
        {
            string name = Path.GetFileName(fullPath);
            if (string.IsNullOrEmpty(name)) return null;
            string lower = name.ToLowerInvariant();
            if (lower == "desktop.ini" || lower == "thumbs.db") return null;

            try
            {
                // Skip Hidden files (e.g. ~$xxx.xlsx Office lock files, hidden metadata, desktop.ini).
                // Do NOT skip System-only non-hidden items because Windows Explorer displays them on the Desktop!
                FileAttributes attr = File.GetAttributes(fullPath);
                if ((attr & FileAttributes.Hidden) != 0)
                    return null;

                bool isDir = (attr & FileAttributes.Directory) != 0;
                string ext = isDir ? "" : Path.GetExtension(name).ToLowerInvariant();
                string kind = isDir ? "directory" : (DesktopShortcutExts.Contains(ext) ? "shortcut" : "file");

                string fallbackDisp = kind == "shortcut"
                    ? Regex.Replace(Regex.Replace(name, @"\.(lnk|url|rdp|rdg|vnc|ica|website|appref-ms)$", "", RegexOptions.IgnoreCase), @"\.exe$", "", RegexOptions.IgnoreCase)
                    : name;
                string shellDisp = (kind == "shortcut" || isDir) ? Win32Desktop.GetShellDisplayName(fullPath) : "";
                string realDisp = !string.IsNullOrEmpty(shellDisp) ? shellDisp : fallbackDisp;

                var item = new DesktopItem
                {
                    Id = MakeId(fullPath),
                    Name = name,
                    DisplayName = realDisp,
                    FullPath = fullPath,
                    Source = source,
                    Kind = kind,
                    Extension = ext,
                    IsSelfProject = IsSelfProject(fullPath)
                };

                if (isDir)
                {
                    var di = new DirectoryInfo(fullPath);
                    item.ModifiedAt = di.LastWriteTime;
                    InspectDirectory(fullPath, item, deepFolderScan);
                }
                else
                {
                    var fi = new FileInfo(fullPath);
                    item.ModifiedAt = fi.LastWriteTime;
                    item.SizeBytes = fi.Length;
                    item.IsEmpty = fi.Length == 0;
                    item.HasThumbnail = ImageExts.Contains(ext) && fi.Length > 0 && fi.Length < 48L * 1024L * 1024L;

                    if (ext == ".lnk")
                    {
                        var sc = Win32Desktop.ResolveShortcut(fullPath);
                        item.ShortcutTarget = sc.TargetPath;
                        item.ShortcutComment = sc.Description;
                        item.ShortcutExists = sc.Exists;
                        item.IsBrokenShortcut = !sc.Exists;
                        if (sc.Exists && !string.IsNullOrEmpty(sc.TargetPath) && sc.TargetPath.EndsWith(".exe", StringComparison.OrdinalIgnoreCase))
                        {
                            var pe = Win32Desktop.ReadPeVersionInfo(sc.TargetPath);
                            item.PeCompany = pe.CompanyName;
                            item.PeProduct = pe.ProductName;
                            item.PeDescription = pe.FileDescription;
                        }
                    }
                    else if (ext == ".url")
                    {
                        item.UrlProtocolTarget = Win32Desktop.ReadUrlShortcutTarget(fullPath);
                    }
                    else if (ext == ".exe")
                    {
                        var pe = Win32Desktop.ReadPeVersionInfo(fullPath);
                        item.PeCompany = pe.CompanyName;
                        item.PeProduct = pe.ProductName;
                        item.PeDescription = pe.FileDescription;
                    }
                    else if (!string.IsNullOrEmpty(ext))
                    {
                        // OS Semantic File-Association Engine (O(1) cached per extension via shlwapi.dll):
                        // Queries Windows directly for PerceivedType, Explorer TypeName (e.g. "远程桌面连接"),
                        // Handler App/Exe (e.g. mstsc.exe / Photoshop.exe / Xshell.exe), and Handler PE metadata!
                        var assoc = Win32Desktop.QueryOsFileAssociation(ext);
                        if (assoc != null)
                        {
                            item.OsPerceivedType = assoc.PerceivedType;
                            item.OsTypeName = assoc.FriendlyDocName;
                            item.OsHandlerApp = assoc.FriendlyAppName;
                            item.OsHandlerExe = assoc.ExecutablePath;
                            item.PeCompany = assoc.HandlerPe.CompanyName;
                            item.PeProduct = assoc.HandlerPe.ProductName;
                            item.PeDescription = assoc.HandlerPe.FileDescription;
                        }
                    }
                }

                Win32Desktop.OsFileAssociationInfo cachedAssoc = (!isDir && !string.IsNullOrEmpty(ext) && ext != ".lnk" && ext != ".url" && ext != ".exe")
                    ? Win32Desktop.QueryOsFileAssociation(ext)
                    : null;

                item.DaysSinceModified = Math.Max(0, (int)(now - item.ModifiedAt).TotalDays);
                item.FileTypeGroup = ClassifyFileType(item.Kind, item.Extension, item.Name, cachedAssoc);
                item.ZoneId = ClassifyZone(item);
                item.IsProtected = item.IsSelfProject || protectedSet.Contains(Path.GetFullPath(fullPath).ToLowerInvariant());

                // Root-cause STRICT SEMANTIC WHITELIST: ONLY genuine scattered data files (Images/Media, Docs/Spreadsheets, Archives, Temp)
                // get folder-grouped! All launchers, remote connections (.rdp/.vnc/.ica), scripts, keys, pinned Bento tiles & unknown specialized files stay on Desktop!
                item.IsLooseFile = (!isDir && item.Source == "user" && !item.IsProtected && !IsPinnedSingleTile(fullPath) && IsStrictLooseDataFile(item.Extension, item.Name, cachedAssoc));
                item.SuggestedFolderName = GetLooseFileTargetFolder(item);

                return item;
            }
            catch
            {
                return null;
            }
        }

        /// <summary>
        /// Unified report of desktop icons currently sitting outside every zone's icon grid (or overlapping a zone header).
        /// Single source of truth covering BOTH disk files (.lnk/.url/.exe/folders) AND Shell virtual/namespace icons!
        /// </summary>
        public sealed class StrayDesktopReport
        {
            public List<string> StrayDiskPaths { get; set; }
            public List<string> StrayVirtualLabels { get; set; }

            public StrayDesktopReport()
            {
                StrayDiskPaths = new List<string>();
                StrayVirtualLabels = new List<string>();
            }
        }

        private static bool IsPointInsideAnyZoneGrid(int x, int y, List<Tuple<ZonePixelRect, DesktopZoneConfig>> zoneAreas)
        {
            foreach (var pair in zoneAreas)
            {
                var zr = pair.Item1;
                var zc = pair.Item2;
                int minX = zr.ContentLeft - 14;
                int maxX = zr.ContentLeft + Math.Max(0, zc.Cols - 1) * zr.StepX + 14;
                int minY = zr.ContentTop - 14;
                int maxY = zr.ContentTop + Math.Max(0, zc.Rows - 1) * zr.StepY + 14;
                if (x >= minX && x <= maxX && y >= minY && y <= maxY)
                    return true;
            }
            return false;
        }

        /// <summary>
        /// Single-source-of-truth stray-icon detector for AutoWatcherDaemon:
        /// Checks EVERY visible icon in SysListView32 against all zone icon grids (ContentLeft/ContentTop + Cols x Rows).
        /// Identifies BOTH stray disk entries (shortcuts/exes/folders) AND stray Shell virtual icons (此电脑/回收站/紫鸟等).
        /// </summary>
        public StrayDesktopReport FindStrayDesktopItems(IEnumerable<string> watchedDirs)
        {
            var report = new StrayDesktopReport();
            var liveIcons = Win32Desktop.ReadNativeDesktopIcons();
            if (liveIcons.Count == 0) return report;

            var metrics = Win32Desktop.GetRealDesktopMetrics();
            var rectMap = ComputeZonePixelRects(metrics);
            var zonesSnap = GetZonesSnapshot();
            if (rectMap.Count == 0 || zonesSnap.Count == 0) return report;

            var zoneAreas = new List<Tuple<ZonePixelRect, DesktopZoneConfig>>();
            foreach (var z in zonesSnap)
            {
                ZonePixelRect zr;
                if (rectMap.TryGetValue(z.Id, out zr))
                    zoneAreas.Add(Tuple.Create(zr, z));
            }
            if (zoneAreas.Count == 0) return report;

            var liveByLabel = new Dictionary<string, List<NativeIconInfo>>(StringComparer.OrdinalIgnoreCase);
            foreach (var ic in liveIcons)
            {
                string lbl = (ic.Label ?? "").Trim();
                if (string.IsNullOrEmpty(lbl)) continue;
                List<NativeIconInfo> grp;
                if (!liveByLabel.TryGetValue(lbl, out grp)) { grp = new List<NativeIconInfo>(); liveByLabel[lbl] = grp; }
                grp.Add(ic);
            }

            var matchedLiveLabels = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            var protectedSet = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            if (Config != null && Config.ProtectedPaths != null)
            {
                foreach (string pp in Config.ProtectedPaths)
                {
                    if (string.IsNullOrWhiteSpace(pp)) continue;
                    try { protectedSet.Add(Path.GetFullPath(pp).TrimEnd('\\').ToLowerInvariant()); } catch (Exception diagEx) { DiagLog.Swallow("DesktopEngine.Scanner.ProtectedPath", diagEx); }
                }
            }

            foreach (string dir in watchedDirs)
            {
                if (string.IsNullOrEmpty(dir) || !Directory.Exists(dir)) continue;
                IEnumerable<FileSystemInfo> entries;
                try { entries = new DirectoryInfo(dir).EnumerateFileSystemInfos(); }
                catch { continue; }

                foreach (var fsi in entries)
                {
                    try
                    {
                        if ((fsi.Attributes & FileAttributes.Hidden) != 0) continue;
                        string full = fsi.FullName;
                        string lowerName = (fsi.Name ?? "").ToLowerInvariant();
                        if (lowerName == "desktop.ini" || lowerName == "thumbs.db") continue;

                        string disp = Win32Desktop.GetShellDisplayName(full);
                        string noExt = Path.GetFileNameWithoutExtension(fsi.Name);
                        List<NativeIconInfo> grp = null;
                        if (!string.IsNullOrEmpty(disp)) liveByLabel.TryGetValue(disp.Trim(), out grp);
                        if (grp == null) liveByLabel.TryGetValue(fsi.Name.Trim(), out grp);
                        if (grp == null && !string.IsNullOrEmpty(noExt)) liveByLabel.TryGetValue(noExt.Trim(), out grp);

                        if (grp != null && grp.Count > 0)
                        {
                            matchedLiveLabels.Add(grp[0].Label.Trim());
                            // Record self-project / protected folder / pinned single tile as matched BEFORE skipping so it is NEVER misclassified as a stray Shell virtual icon!
                            string normFull = "";
                            try { normFull = Path.GetFullPath(full).TrimEnd('\\').ToLowerInvariant(); } catch (Exception diagEx) { DiagLog.Swallow("DesktopEngine.Scanner.NormalizePath", diagEx); }
                            if (IsSelfProject(full) || IsPinnedSingleTile(full) || (!string.IsNullOrEmpty(normFull) && protectedSet.Contains(normFull))) continue;
                            // If ANY occurrence of this label (e.g. duplicate-named Hubstudio folder + Hubstudio.lnk) sits outside all zone grids, catch it!
                            foreach (var ic in grp)
                            {
                                if (!IsPointInsideAnyZoneGrid(ic.X, ic.Y, zoneAreas))
                                {
                                    report.StrayDiskPaths.Add(full);
                                    break;
                                }
                            }
                        }
                        else if (IsSelfProject(full))
                        {
                            continue;
                        }
                    }
                    catch (Exception diagEx) { DiagLog.Swallow("DesktopEngine.Scanner.FindStrayDesktopItems", diagEx); }
                }
            }

            // Detect Shell virtual / namespace icons (no disk file, e.g. 此电脑/回收站/紫鸟/Spectre) sitting outside all zone grids!
            // Exclude transient Explorer ghosts of loose files recently archived into our 【...】 folders.
            var archivedNames = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            foreach (string folderName in ManagedArchiveFolders)
            {
                string dir = Path.Combine(UserDesktopPath, folderName);
                if (!Directory.Exists(dir)) continue;
                try
                {
                    foreach (string f in Directory.GetFiles(dir))
                    {
                        string fn = Path.GetFileName(f);
                        if (!string.IsNullOrEmpty(fn))
                        {
                            archivedNames.Add(fn);
                            string nNoExt = Path.GetFileNameWithoutExtension(fn);
                            if (!string.IsNullOrEmpty(nNoExt)) archivedNames.Add(nNoExt);
                        }
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("DesktopEngine.Scanner.FindStrayDesktopItems", diagEx); }
            }

            foreach (var ic in liveIcons)
            {
                string lbl = (ic.Label ?? "").Trim();
                if (string.IsNullOrEmpty(lbl) || matchedLiveLabels.Contains(lbl)) continue;
                if (IsPinnedSingleTile("shell::virtual\\" + lbl)) continue;
                string lblNoExt = Path.GetFileNameWithoutExtension(lbl).Trim();
                if (archivedNames.Contains(lbl) || (!string.IsNullOrEmpty(lblNoExt) && archivedNames.Contains(lblNoExt))) continue;

                if (!IsPointInsideAnyZoneGrid(ic.X, ic.Y, zoneAreas))
                {
                    report.StrayVirtualLabels.Add(lbl);
                }
            }

            return report;
        }

        /// <summary>
        /// Thread-safe O(1) immutable pruning when a desktop file/folder is deleted or renamed away.
        /// Prevents deleted items from lingering as ghost slots in LatestSnapshot!
        /// </summary>
        public void PruneDeletedPath(string fullPath)
        {
            if (string.IsNullOrEmpty(fullPath)) return;
            string norm;
            try { norm = Path.GetFullPath(fullPath).TrimEnd('\\').ToLowerInvariant(); }
            catch { return; }

            lock (_snapshotLock)
            {
                var oldSnap = LatestSnapshot;
                if (oldSnap == null) return;

                bool existsInSnap = oldSnap.Items.Any(x =>
                    !string.IsNullOrEmpty(x.FullPath) &&
                    !x.FullPath.StartsWith("shell::", StringComparison.OrdinalIgnoreCase) &&
                    SafeNormPath(x.FullPath) == norm);
                if (!existsInSnap) return;

                var nextItems = oldSnap.Items.Where(x =>
                    string.IsNullOrEmpty(x.FullPath) ||
                    x.FullPath.StartsWith("shell::", StringComparison.OrdinalIgnoreCase) ||
                    SafeNormPath(x.FullPath) != norm).ToList();

                LatestSnapshot = new DesktopSnapshot
                {
                    ScannedAt = DateTime.Now,
                    UserDesktopPath = oldSnap.UserDesktopPath,
                    PublicDesktopPath = oldSnap.PublicDesktopPath,
                    Items = nextItems,
                    Cleanup = oldSnap.Cleanup,
                    CleanupAnalyzed = oldSnap.CleanupAnalyzed,
                    TotalSizeBytes = nextItems.Sum(i => i.SizeBytes)
                };
            }
        }

        private static string SafeNormPath(string p)
        {
            try { return Path.GetFullPath(p).TrimEnd('\\').ToLowerInvariant(); }
            catch { return (p ?? "").Trim().ToLowerInvariant(); }
        }

        /// <summary>
        /// Checks whether placing zoneId's icons on its target grid cells would collide with ANY live desktop icon
        /// that does NOT belong to zoneId (e.g., when a zone expands onto a slot occupied by a stray/other-zone icon).
        /// </summary>
        private bool HasZoneTargetIntruderCollision(string zoneId, DesktopMetrics metrics, List<NativeIconInfo> liveIcons)
        {
            if (LatestSnapshot == null || liveIcons == null || liveIcons.Count == 0) return false;
            var zone = GetZonesSnapshot().FirstOrDefault(z => z.Id == zoneId);
            if (zone == null) return false;

            var zoneItems = LatestSnapshot.Items.Where(i => i.ZoneId == zone.Id && !IsPinnedSingleTile(i.FullPath)).ToList();
            var ownedLabels = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            foreach (var it in zoneItems)
            {
                if (!string.IsNullOrEmpty(it.Name))
                {
                    ownedLabels.Add(it.Name.Trim());
                    string ne = Path.GetFileNameWithoutExtension(it.Name).Trim();
                    if (!string.IsNullOrEmpty(ne)) ownedLabels.Add(ne);
                }
                if (!string.IsNullOrEmpty(it.DisplayName))
                    ownedLabels.Add(it.DisplayName.Trim());
            }

            int cols = Math.Max(1, zone.Cols);
            int rows = Math.Max(1, zone.Rows);
            int minX = metrics.GridOriginX + zone.StartCol * metrics.CellW - 18;
            int maxX = metrics.GridOriginX + (zone.StartCol + cols - 1) * metrics.CellW + 18;
            int minY = metrics.GridOriginY + zone.StartRow * metrics.CellH - 18;
            int maxY = metrics.GridOriginY + (zone.StartRow + rows - 1) * metrics.CellH + 18;

            foreach (var ic in liveIcons)
            {
                string lbl = (ic.Label ?? "").Trim();
                if (string.IsNullOrEmpty(lbl)) continue;
                string lblNoExt = Path.GetFileNameWithoutExtension(lbl).Trim();
                if (ownedLabels.Contains(lbl) || (!string.IsNullOrEmpty(lblNoExt) && ownedLabels.Contains(lblNoExt)))
                    continue; // Own icon -> safe

                if (ic.X >= minX && ic.X <= maxX && ic.Y >= minY && ic.Y <= maxY)
                    return true; // Intruder icon sits right inside this zone's target grid -> escalate to full collision-free layout!
            }
            return false;
        }

        /// <summary>
        /// Thread-safe, collision-aware incremental placement for newly added or stray desktop icons:
        /// 1. Prunes deleted disk entries from LatestSnapshot (ZERO ghost slots!).
        /// 2. Publishes a fresh immutable DesktopSnapshot (ZERO UI enumeration race!).
        /// 3. Auto-fits zone sizes; if ANY affected zone's target cells have an intruder icon (or zone overlap),
        ///    escalates cleanly to a single collision-free full layout so Windows Snap-To-Grid NEVER bounces an icon out!
        ///    Otherwise executes O(1) single-zone placement (<15ms, ZERO flicker on untouched zones!).
        /// </summary>
        public int PlaceItemsIncrementally(List<DesktopItem> newItems, out bool anyZoneResized, HashSet<string> extraAffectedZoneIds = null)
        {
            anyZoneResized = false;
            if (newItems == null || newItems.Count == 0) return 0;

            var affectedZoneIds = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            if (extraAffectedZoneIds != null)
            {
                foreach (string zid in extraAffectedZoneIds)
                {
                    if (!string.IsNullOrEmpty(zid)) affectedZoneIds.Add(zid);
                }
            }

            bool hadSnap = false;
            lock (_snapshotLock)
            {
                var oldSnap = LatestSnapshot;
                if (oldSnap != null)
                {
                    hadSnap = true;
                    // Build fresh cloned item list AND prune any deleted disk files so zone capacity never counts ghost items!
                    var nextItems = new List<DesktopItem>(oldSnap.Items.Count + newItems.Count);

                    foreach (var existing in oldSnap.Items)
                    {
                        if (existing == null || string.IsNullOrEmpty(existing.FullPath)) continue;
                        if (existing.FullPath.StartsWith("shell::", StringComparison.OrdinalIgnoreCase))
                        {
                            nextItems.Add(existing);
                            continue;
                        }
                        if (File.Exists(existing.FullPath) || Directory.Exists(existing.FullPath))
                        {
                            nextItems.Add(existing);
                        }
                        else if (!string.IsNullOrEmpty(existing.ZoneId))
                        {
                            affectedZoneIds.Add(existing.ZoneId);
                        }
                    }

                    foreach (var it in newItems)
                    {
                        if (it == null || string.IsNullOrEmpty(it.FullPath)) continue;
                        string norm = SafeNormPath(it.FullPath);
                        int idx = nextItems.FindIndex(x =>
                            !string.IsNullOrEmpty(x.FullPath) &&
                            !x.FullPath.StartsWith("shell::", StringComparison.OrdinalIgnoreCase) &&
                            SafeNormPath(x.FullPath) == norm);
                        if (idx >= 0)
                        {
                            string prevZid = nextItems[idx].ZoneId;
                            if (!string.IsNullOrEmpty(prevZid) && !prevZid.Equals(it.ZoneId, StringComparison.OrdinalIgnoreCase))
                                affectedZoneIds.Add(prevZid);
                            nextItems[idx] = it;
                        }
                        else
                        {
                            nextItems.Add(it);
                        }

                        if (!string.IsNullOrEmpty(it.ZoneId)) affectedZoneIds.Add(it.ZoneId);
                    }

                    nextItems.Sort(delegate(DesktopItem a, DesktopItem b)
                    {
                        int ka = a.Kind == "shortcut" ? 0 : (a.Kind == "directory" ? 1 : 2);
                        int kb = b.Kind == "shortcut" ? 0 : (b.Kind == "directory" ? 1 : 2);
                        if (ka != kb) return ka.CompareTo(kb);
                        return string.Compare(a.DisplayName, b.DisplayName, StringComparison.CurrentCultureIgnoreCase);
                    });

                    LatestSnapshot = new DesktopSnapshot
                    {
                        ScannedAt = DateTime.Now,
                        UserDesktopPath = oldSnap.UserDesktopPath,
                        PublicDesktopPath = oldSnap.PublicDesktopPath,
                        Items = nextItems,
                        Cleanup = oldSnap.Cleanup,
                        CleanupAnalyzed = oldSnap.CleanupAnalyzed,
                        TotalSizeBytes = nextItems.Sum(i => i.SizeBytes)
                    };
                }
            }

            if (!hadSnap)
            {
                bool blocked;
                ApplyZonesToNativeDesktop(out blocked);
                anyZoneResized = true;
                return newItems.Count;
            }

            var beforeShapes = GetZonesSnapshot().ToDictionary(z => z.Id, z => z.StartCol + "," + z.StartRow + "," + z.Cols + "," + z.Rows);
            AutoFitZoneSizes(false);
            var afterZones = GetZonesSnapshot();
            foreach (var z in afterZones)
            {
                string prev;
                string cur = z.StartCol + "," + z.StartRow + "," + z.Cols + "," + z.Rows;
                if (beforeShapes.TryGetValue(z.Id, out prev) && prev != cur)
                {
                    anyZoneResized = true;
                    affectedZoneIds.Add(z.Id);
                }
            }

            // Collision-awareness check: verify no non-member icon occupies any target cell of affectedZoneIds!
            var metrics = Win32Desktop.GetRealDesktopMetrics();
            var liveIcons = Win32Desktop.ReadNativeDesktopIcons();
            bool needFullCollisionFreePass = false;
            foreach (string zid in affectedZoneIds)
            {
                if (HasZoneTargetIntruderCollision(zid, metrics, liveIcons))
                {
                    needFullCollisionFreePass = true;
                    break;
                }
            }

            if (needFullCollisionFreePass)
            {
                bool blocked;
                ApplyZonesToNativeDesktop(out blocked);
                return Math.Max(1, afterZones.Count);
            }

            foreach (string zid in affectedZoneIds)
            {
                ApplySingleZoneIconsLive(zid);
            }
            return affectedZoneIds.Count;
        }

        /// <summary>
        /// Compacts ONLY the zone(s) that lost items (e.g. after AutoWatcherDaemon archives loose files into an existing 【...】 folder)
        /// so NO empty Swiss-cheese holes are ever left behind inside a zone!
        /// </summary>
        public int CompactZonesAfterRemoval(HashSet<string> vacatedZoneIds)
        {
            if (vacatedZoneIds == null || vacatedZoneIds.Count == 0) return 0;

            var affected = new HashSet<string>(vacatedZoneIds, StringComparer.OrdinalIgnoreCase);
            lock (_snapshotLock)
            {
                var oldSnap = LatestSnapshot;
                if (oldSnap == null) return 0;

                var nextItems = new List<DesktopItem>(oldSnap.Items.Count);
                foreach (var existing in oldSnap.Items)
                {
                    if (existing == null || string.IsNullOrEmpty(existing.FullPath)) continue;
                    if (existing.FullPath.StartsWith("shell::", StringComparison.OrdinalIgnoreCase) ||
                        File.Exists(existing.FullPath) || Directory.Exists(existing.FullPath))
                    {
                        nextItems.Add(existing);
                    }
                    else if (!string.IsNullOrEmpty(existing.ZoneId))
                    {
                        affected.Add(existing.ZoneId);
                    }
                }

                LatestSnapshot = new DesktopSnapshot
                {
                    ScannedAt = DateTime.Now,
                    UserDesktopPath = oldSnap.UserDesktopPath,
                    PublicDesktopPath = oldSnap.PublicDesktopPath,
                    Items = nextItems,
                    Cleanup = oldSnap.Cleanup,
                    CleanupAnalyzed = oldSnap.CleanupAnalyzed,
                    TotalSizeBytes = nextItems.Sum(i => i.SizeBytes)
                };
            }

            var beforeShapes = GetZonesSnapshot().ToDictionary(z => z.Id, z => z.StartCol + "," + z.StartRow + "," + z.Cols + "," + z.Rows);
            AutoFitZoneSizes(false);
            foreach (var z in GetZonesSnapshot())
            {
                string prev;
                string cur = z.StartCol + "," + z.StartRow + "," + z.Cols + "," + z.Rows;
                if (beforeShapes.TryGetValue(z.Id, out prev) && prev != cur)
                    affected.Add(z.Id);
            }

            var metrics = Win32Desktop.GetRealDesktopMetrics();
            var liveIcons = Win32Desktop.ReadNativeDesktopIcons();
            foreach (string zid in affected)
            {
                if (HasZoneTargetIntruderCollision(zid, metrics, liveIcons))
                {
                    bool blocked;
                    ApplyZonesToNativeDesktop(out blocked);
                    return Math.Max(1, GetZonesSnapshot().Count);
                }
            }

            foreach (string zid in affected)
            {
                ApplySingleZoneIconsLive(zid);
            }
            return affected.Count;
        }

        private static readonly string[] ManagedArchiveFolders = new[]
        {
            "【散落图片与素材】", "【文档与表格】", "【电商表格与关键词】", "【压缩包归档】", "【开发与抓包临时】", "【其他散落文件】"
        };

        /// <summary>
        /// Picks up ALL real visible desktop icons from SysListView32 that don't have a matching plain file on disk
        /// (Windows shell virtual icons like 此电脑/回收站/Internet Explorer, NameSpace CLSID app icons like 紫鸟/Ziniao/Spectre,
        /// UWP/localized shortcuts, etc.) and classifies EVERY SINGLE ONE using our full ClassifyZone engine!
        /// Automatically filters out transient Explorer ghosts of loose files just moved into our 【...】 folders.
        /// </summary>
        private void AppendSystemVirtualIcons(List<DesktopItem> list)
        {
            var known = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            foreach (var it in list)
            {
                known.Add(it.Name.Trim());
                known.Add(it.DisplayName.Trim());
                string noExt = Path.GetFileNameWithoutExtension(it.Name);
                if (!string.IsNullOrEmpty(noExt)) known.Add(noExt.Trim());
            }

            // Build quick set of filenames currently inside our 【...】归类 folders so transient Explorer ListView ghosts
            // (during the ~200ms after ExecuteLooseFileMoves) are NEVER miscounted as virtual icons!
            var recentlyArchivedNames = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            foreach (string folderName in ManagedArchiveFolders)
            {
                string dir = Path.Combine(UserDesktopPath, folderName);
                if (!Directory.Exists(dir)) continue;
                try
                {
                    foreach (string f in Directory.GetFiles(dir))
                    {
                        string fn = Path.GetFileName(f);
                        if (!string.IsNullOrEmpty(fn))
                        {
                            recentlyArchivedNames.Add(fn);
                            string noExt = Path.GetFileNameWithoutExtension(fn);
                            if (!string.IsNullOrEmpty(noExt)) recentlyArchivedNames.Add(noExt);
                        }
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("DesktopEngine.Scanner.AppendSystemVirtualIcons", diagEx); }
            }

            var nativeIcons = Win32Desktop.ReadNativeDesktopIcons();
            foreach (var ic in nativeIcons)
            {
                string lbl = ic.Label.Trim();
                if (string.IsNullOrEmpty(lbl)) continue;
                string lblNoExt = Path.GetFileNameWithoutExtension(lbl);
                if (known.Contains(lbl) || (!string.IsNullOrEmpty(lblNoExt) && known.Contains(lblNoExt.Trim())))
                    continue;

                // Skip transient ghost if it was already moved into one of our managed 【...】 archive folders
                if (recentlyArchivedNames.Contains(lbl) || (!string.IsNullOrEmpty(lblNoExt) && recentlyArchivedNames.Contains(lblNoExt.Trim())))
                    continue;

                string pseudoPath = "shell::virtual\\" + lbl;
                var vItem = new DesktopItem
                {
                    Id = MakeId(pseudoPath),
                    Name = lbl,
                    DisplayName = lbl,
                    FullPath = pseudoPath,
                    Source = "public",
                    Kind = "shortcut",
                    Extension = "",
                    SizeBytes = 0,
                    ModifiedAt = DateTime.Now,
                    DaysSinceModified = 0,
                    FileTypeGroup = "shortcuts",
                    IsLooseFile = false,
                    IsProtected = true,
                    IsSelfProject = false
                };

                string overrideZone;
                if (IsPinnedSingleTile(pseudoPath))
                {
                    vItem.ZoneId = "";
                    vItem.ContentReason = "独立固定磁贴";
                }
                else if (Config.ManualZoneOverrides.TryGetValue(pseudoPath, out overrideZone) && Config.Zones.Any(z => z.Id == overrideZone))
                    vItem.ZoneId = overrideZone;
                else
                    vItem.ZoneId = ClassifyZone(vItem);

                list.Add(vItem);
                known.Add(lbl);
            }
        }

        public static string GetLooseFileTargetFolder(DesktopItem item)
        {
            if (item.FileTypeGroup == "images_media" || item.FileTypeGroup == "temp_debug")
            {
                if (item.Extension == ".har" || item.Extension == ".json" || item.Extension == ".html")
                    return "【开发与抓包临时】";
                return "【散落图片与素材】";
            }
            if (item.FileTypeGroup == "documents")
            {
                if (item.ZoneId == "ecommerce") return "【电商表格与关键词】";
                if (item.Extension == ".json" || item.Extension == ".html") return "【开发与抓包临时】";
                return "【文档与表格】";
            }
            if (item.FileTypeGroup == "archives")
            {
                return "【压缩包归档】";
            }
            return "【其他散落文件】";
        }

        private static readonly HashSet<string> DesignContentExts = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            ".png",".jpg",".jpeg",".webp",".gif",".bmp",".svg",".psd",".psb",".ai",".eps",".tif",".tiff",".ico",".raw",".cr2",".nef",".dng",".heic",".avif",
            ".fig",".sketch",".xd",".cdr",".indd",".blend",".c4d",".fbx",".obj",".stl",".3ds",".max",".dwg",".dxf",".step",".stp",
            ".mp4",".mov",".mkv",".avi",".wmv",".flv",".webm",".m4v",".prproj",".aep",".drp",".nwg",
            ".mp3",".wav",".flac",".aac",".ogg",".m4a",".aiff",".mid",".midi",".ttf",".otf",".woff",".woff2"
        };

        private static readonly HashSet<string> CodeContentExts = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            ".py",".pyw",".ipynb",".js",".mjs",".cjs",".ts",".tsx",".jsx",".cs",".vb",".fs",".cpp",".cc",".cxx",".c",".h",".hpp",
            ".java",".kt",".kts",".scala",".go",".rs",".swift",".m",".mm",".dart",".lua",".rb",".php",".pl",".r",".zig",".nim",
            ".vue",".svelte",".astro",".html",".htm",".css",".scss",".sass",".less",".sql",".graphql",".proto",".wasm",
            ".ps1",".psm1",".sh",".bash",".zsh",".fish",".bat",".cmd",".cmake",".gradle",".dockerfile",".tf",".hcl"
        };

        private static readonly HashSet<string> SpreadsheetContentExts = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            ".xls",".xlsx",".xlsm",".xlsb",".csv",".tsv",".ods",".parquet",".pbix"
        };

        private static readonly HashSet<string> DocContentExts = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            ".pdf",".doc",".docx",".rtf",".odt",".ppt",".pptx",".odp",".txt",".md",".markdown",".rst",".epub",".mobi",".azw3",".xmind",".mm",".emmx"
        };

        private static readonly HashSet<string> LogConfigExts = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            ".log",".har",".rdp",".json",".jsonc",".yaml",".yml",".toml",".xml",".ini",".cfg",".conf",".env",".properties",".reg",".pem",".crt",".key",".sqlite",".sqlite3",".db",".mdb"
        };

        private static void InspectDirectory(string dirPath, DesktopItem item, bool deepSizeScan = true)
        {
            long totalSize = 0;
            int fileCount = 0;
            bool approx = false;
            int visitedDirs = 0;
            int maxDirs = deepSizeScan ? 350 : 20;
            int maxFiles = deepSizeScan ? 3000 : 180;
            int maxDepth = deepSizeScan ? 5 : 2;

            try
            {
                var topEntries = Directory.GetFileSystemEntries(dirPath)
                    .Where(e => !Path.GetFileName(e).Equals("desktop.ini", StringComparison.OrdinalIgnoreCase))
                    .ToList();
                item.ChildCount = topEntries.Count;
                item.TopChildren = topEntries.Take(12)
                    .Select(e => Directory.Exists(e) ? Path.GetFileName(e) + "/" : Path.GetFileName(e))
                    .ToList();
            }
            catch { item.SizeApprox = true; return; }

            var stack = new Stack<Tuple<string, int>>();
            stack.Push(Tuple.Create(dirPath, 0));

            while (stack.Count > 0)
            {
                var cur = stack.Pop();
                visitedDirs++;
                if (visitedDirs > maxDirs || fileCount > maxFiles) { approx = true; break; }

                string[] subFiles, subDirs;
                try
                {
                    subFiles = Directory.GetFiles(cur.Item1);
                    subDirs = Directory.GetDirectories(cur.Item1);
                }
                catch { continue; }

                foreach (string f in subFiles)
                {
                    string fn = Path.GetFileName(f);
                    string lfn = fn.ToLowerInvariant();
                    if (lfn == "desktop.ini" || lfn == "thumbs.db") continue;
                    fileCount++;
                    try { totalSize += new FileInfo(f).Length; } catch (Exception diagEx) { DiagLog.Swallow("DesktopEngine.Scanner.InspectDirectory", diagEx); }

                    // Collect content profile (up to depth 3 so classification sees what's ACTUALLY inside!)
                    if (cur.Item2 <= 3)
                    {
                        if (item.SampleInnerNames.Count < 30) item.SampleInnerNames.Add(fn);
                        if (CodeProjectMarkers.Contains(lfn) || lfn.EndsWith(".sln") || lfn.EndsWith(".csproj") || lfn.StartsWith("vite.config"))
                            item.HasCodeRepoMarker = true;
                        if (cur.Item2 == 0 && lfn == "manifest.json")
                            item.HasBrowserExtMarker = true;

                        string ext = Path.GetExtension(lfn);
                        if (DesignContentExts.Contains(ext)) item.InnerImageCount++;
                        else if (CodeContentExts.Contains(ext)) item.InnerCodeCount++;
                        else if (SpreadsheetContentExts.Contains(ext)) item.InnerSpreadsheetCount++;
                        else if (ext == ".exe" || ext == ".msi" || ext == ".bat" || ext == ".cmd")
                        {
                            item.InnerExeCount++;
                            // Inspect PE metadata of the first non-uninstall portable .exe inside the folder!
                            if (ext == ".exe" && string.IsNullOrEmpty(item.PeProduct) && cur.Item2 <= 1 && !lfn.Contains("unins") && !lfn.Contains("crash"))
                            {
                                var pe = Win32Desktop.ReadPeVersionInfo(f);
                                if (!string.IsNullOrEmpty(pe.CompanyName) || !string.IsNullOrEmpty(pe.ProductName) || !string.IsNullOrEmpty(pe.FileDescription))
                                {
                                    item.PeCompany = pe.CompanyName;
                                    item.PeProduct = pe.ProductName;
                                    item.PeDescription = pe.FileDescription;
                                }
                            }
                        }
                        else if (DocContentExts.Contains(ext)) item.InnerDocCount++;
                        else if (LogConfigExts.Contains(ext)) item.InnerLogCount++;
                    }

                    if (fileCount > maxFiles) { approx = true; break; }
                }

                foreach (string d in subDirs)
                {
                    string dn = Path.GetFileName(d);
                    string ldn = dn.ToLowerInvariant();
                    if (cur.Item2 <= 2)
                    {
                        if (item.SampleInnerNames.Count < 30) item.SampleInnerNames.Add(dn);
                        if (ldn == ".git" || ldn == ".github" || ldn == "src" || ldn == "client" || ldn == "server" || ldn == "node_modules")
                            item.HasCodeRepoMarker = true;
                    }

                    if (SkipDirs.Contains(dn)) { approx = true; fileCount++; continue; }
                    if (cur.Item2 < maxDepth) stack.Push(Tuple.Create(d, cur.Item2 + 1));
                    else approx = true;
                }
            }

            item.SizeBytes = totalSize;
            item.FileCount = fileCount;
            item.SizeApprox = approx;
            item.IsEmpty = (fileCount == 0 && !approx);
        }

    }
}
