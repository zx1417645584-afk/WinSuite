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
        /// <summary>
        /// Single source of truth for ONE zone's exact screen-pixel geometry (used by BOTH ComputeZonePixelRects
        /// and ZoneDragHandleWindow snap/landing so there is ZERO post-snap jump or edge-clamping asymmetry!).
        /// </summary>
        public static ZonePixelRect ComputeSingleZonePixelRect(DesktopZoneConfig z, DesktopMetrics metrics)
        {
            double dpiX = metrics.DpiScaleX > 0.1 ? metrics.DpiScaleX : 1.0;
            double dpiY = metrics.DpiScaleY > 0.1 ? metrics.DpiScaleY : 1.0;
            int headerH = (int)Math.Round(24 * dpiY);
            int padX = (int)Math.Round(4 * dpiX);
            int padTop = (int)Math.Round(9 * dpiY);
            int padBottom = (int)Math.Round(9 * dpiY);
            // Hug the true unselected 2-line icon bounds tightly so top and bottom breathing room stay balanced!
            int safeIconH = Math.Max(metrics.IconBoundsH, (int)Math.Round(metrics.CellH * 0.88));
            if (safeIconH > metrics.CellH + 2) safeIconH = metrics.CellH + 2;

            int cols = Math.Max(1, z.Cols);
            int rows = Math.Max(1, z.Rows);

            int firstPosX = metrics.GridOriginX + z.StartCol * metrics.CellW;
            int firstPosY = metrics.GridOriginY + z.StartRow * metrics.CellH;

            int boundsLeft = firstPosX + metrics.IconBoundsOffsetX + metrics.ListViewScreenOriginX;
            int boundsTop = firstPosY + metrics.IconBoundsOffsetY + metrics.ListViewScreenOriginY;
            int boundsRight = boundsLeft + (cols - 1) * metrics.CellW + metrics.IconBoundsW;
            int boundsBottom = boundsTop + (rows - 1) * metrics.CellH + safeIconH;

            bool headerAtBottom = (boundsTop - headerH - padTop) < (metrics.WorkTop + 4);

            int workRight = metrics.WorkLeft + metrics.WorkW;
            int workBottom = metrics.WorkTop + metrics.WorkH;
            int frameLeft = Math.Max(metrics.WorkLeft + 1, boundsLeft - padX);
            int frameRight = Math.Min(workRight - 1, boundsRight + padX);

            // Keep left & right frame margins visually symmetric even when clamped at Col 0 or right screen edge!
            int minSideGap = (int)Math.Round(2 * dpiX);
            int actualLeftPad = boundsLeft - frameLeft;
            int actualRightPad = frameRight - boundsRight;
            if (actualLeftPad < padX && actualRightPad > actualLeftPad + minSideGap)
            {
                int balancedRight = boundsRight + Math.Max(actualLeftPad + minSideGap, minSideGap);
                if (balancedRight < frameRight) frameRight = balancedRight;
            }
            else if (actualRightPad < padX && actualLeftPad > actualRightPad + minSideGap)
            {
                int balancedLeft = boundsLeft - Math.Max(actualRightPad + minSideGap, minSideGap);
                if (balancedLeft > frameLeft) frameLeft = balancedLeft;
            }

            int frameTop = headerAtBottom ? Math.Max(metrics.WorkTop + 2, boundsTop - padTop) : (boundsTop - headerH - padTop);
            int frameBottom = headerAtBottom
                ? Math.Min(workBottom - 2, boundsBottom + headerH + padBottom)
                : Math.Min(workBottom - 2, boundsBottom + padBottom);

            return new ZonePixelRect
            {
                FrameLeft = frameLeft,
                FrameTop = frameTop,
                FrameWidth = Math.Max(metrics.CellW, frameRight - frameLeft),
                FrameHeight = Math.Max(metrics.CellH, frameBottom - frameTop),
                ContentLeft = firstPosX,
                ContentTop = firstPosY,
                StepX = metrics.CellW,
                StepY = metrics.CellH,
                HeaderHeight = headerH,
                HeaderAtBottom = headerAtBottom
            };
        }

        /// <summary>
        /// Single source of truth anchored 100% to Windows Explorer's OWN native grid
        /// (GridOriginX + col * CellW, GridOriginY + row * CellH)!
        /// Because EVERY icon lands on Windows' exact native snap grid, pressing F5 / Refresh NEVER shifts a single pixel!
        /// </summary>
        public Dictionary<string, ZonePixelRect> ComputeZonePixelRects(DesktopMetrics metrics)
        {
            var rects = new Dictionary<string, ZonePixelRect>();
            foreach (var z in GetZonesSnapshot())
            {
                rects[z.Id] = ComputeSingleZonePixelRect(z, metrics);
            }
            return rects;
        }

        /// <summary>
        /// Places every icon strictly onto Windows Explorer's exact native grid slot (GridOriginX + c*CellW, GridOriginY + r*CellH).
        /// Supports 1-to-many duplicate desktop labels (e.g. Hubstudio.lnk + Hubstudio folder) with ZERO overwritten slots!
        /// </summary>
        public Dictionary<string, List<Tuple<int, int>>> ComputeNativeGridLayout(out DesktopMetrics metrics, out List<string> overflowWarnings)
        {
            metrics = Win32Desktop.GetRealDesktopMetrics();
            var liveNative = Win32Desktop.ReadNativeDesktopIcons();
            return ComputeNativeGridLayout(metrics, liveNative, out overflowWarnings);
        }

        internal Dictionary<string, List<Tuple<int, int>>> ComputeNativeGridLayout(DesktopMetrics metrics, List<NativeIconInfo> liveNative, out List<string> overflowWarnings)
        {
            overflowWarnings = new List<string>();
            var map = new Dictionary<string, List<Tuple<int, int>>>();
            if (LatestSnapshot == null) return map;

            var zoneCells = new HashSet<string>();
            var headerGuardCells = new HashSet<string>();
            foreach (var z in GetZonesSnapshot())
            {
                for (int r = 0; r < Math.Max(1, z.Rows); r++)
                    for (int c = 0; c < Math.Max(1, z.Cols); c++)
                        zoneCells.Add((z.StartCol + c) + "," + (z.StartRow + r));

                // Never drop stray icons in the row immediately above a zone's header bar!
                if (z.StartRow > 0)
                {
                    for (int c = 0; c < Math.Max(1, z.Cols); c++)
                        headerGuardCells.Add((z.StartCol + c) + "," + (z.StartRow - 1));
                }
            }

            var occupied = new HashSet<string>();
            var overflowItems = new List<DesktopItem>();
            var preservedPinnedLiveLabels = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

            // Reuse single live SysListView32 snapshot (ZERO redundant Explorer IPC!)
            if (liveNative == null) liveNative = Win32Desktop.ReadNativeDesktopIcons();
            HashSet<string> liveLabelSet = null;
            if (liveNative.Count > 0)
            {
                liveLabelSet = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
                foreach (var ic in liveNative)
                {
                    string lbl = ic.Label.Trim();
                    if (string.IsNullOrEmpty(lbl)) continue;
                    liveLabelSet.Add(lbl);
                    string noExt = Path.GetFileNameWithoutExtension(lbl);
                    if (!string.IsNullOrEmpty(noExt)) liveLabelSet.Add(noExt.Trim());
                }
            }

            // Preserve pinned single Bento tiles in-place: keep them out of auto zones and reserve their existing cells!
            List<PinnedSingleTileConfig> pinnedTilesSnapshot = null;
            lock (_stateLock)
            {
                if (Config != null && Config.PinnedSingleTiles != null && Config.PinnedSingleTiles.Count > 0)
                    pinnedTilesSnapshot = new List<PinnedSingleTileConfig>(Config.PinnedSingleTiles);
            }
            if (pinnedTilesSnapshot != null && pinnedTilesSnapshot.Count > 0)
            {
                var pinnedItems = LatestSnapshot.Items.Where(i => i != null && IsPinnedSingleTile(i.FullPath)).ToList();
                var pinnedByLabel = new Dictionary<string, DesktopItem>(StringComparer.OrdinalIgnoreCase);
                var pinnedRawLabels = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
                foreach (var pi in pinnedItems)
                {
                    string n1 = (pi.Name ?? "").Trim();
                    string n2 = (pi.DisplayName ?? "").Trim();
                    string n3 = Path.GetFileNameWithoutExtension(n1).Trim();
                    if (!string.IsNullOrEmpty(n1)) { pinnedRawLabels.Add(n1); if (!pinnedByLabel.ContainsKey(n1)) pinnedByLabel[n1] = pi; }
                    if (!string.IsNullOrEmpty(n2)) { pinnedRawLabels.Add(n2); if (!pinnedByLabel.ContainsKey(n2)) pinnedByLabel[n2] = pi; }
                    if (!string.IsNullOrEmpty(n3)) { pinnedRawLabels.Add(n3); if (!pinnedByLabel.ContainsKey(n3)) pinnedByLabel[n3] = pi; }
                }
                foreach (var tile in pinnedTilesSnapshot)
                {
                    if (tile == null || string.IsNullOrWhiteSpace(tile.Path)) continue;
                    string tp = tile.Path.Trim();
                    if (tp.StartsWith("shell::virtual\\", StringComparison.OrdinalIgnoreCase))
                    {
                        string vl = tp.Substring("shell::virtual\\".Length).Trim();
                        if (!string.IsNullOrEmpty(vl)) pinnedRawLabels.Add(vl);
                    }
                    else if (!tp.StartsWith("shell::", StringComparison.OrdinalIgnoreCase))
                    {
                        try
                        {
                            string fn = Path.GetFileName(tp).Trim();
                            string fnNoExt = Path.GetFileNameWithoutExtension(fn).Trim();
                            if (!string.IsNullOrEmpty(fn)) pinnedRawLabels.Add(fn);
                            if (!string.IsNullOrEmpty(fnNoExt)) pinnedRawLabels.Add(fnNoExt);
                        }
                        catch (Exception ex) { DiagLog.Swallow("DesktopEngine.Layout.ComputeNativeGridLayout", ex); }
                    }
                }

                if (liveNative != null && liveNative.Count > 0 && pinnedRawLabels.Count > 0)
                {
                    foreach (var ic in liveNative)
                    {
                        if (ic == null) continue;
                        string lbl = (ic.Label ?? "").Trim();
                        if (string.IsNullOrEmpty(lbl)) continue;
                        string noExt = Path.GetFileNameWithoutExtension(lbl).Trim();
                        bool matched = pinnedRawLabels.Contains(lbl) || (!string.IsNullOrEmpty(noExt) && pinnedRawLabels.Contains(noExt));
                        if (!matched) continue;

                        if (metrics.CellW > 0 && metrics.CellH > 0)
                        {
                            int pc = (int)Math.Round((ic.X - metrics.GridOriginX) / (double)metrics.CellW);
                            int pr = (int)Math.Round((ic.Y - metrics.GridOriginY) / (double)metrics.CellH);
                            if (metrics.TotalCols > 0) pc = Math.Max(0, Math.Min(metrics.TotalCols - 1, pc));
                            if (metrics.TotalRows > 0) pr = Math.Max(0, Math.Min(metrics.TotalRows - 1, pr));
                            occupied.Add(pc + "," + pr);
                        }

                        DesktopItem matchedItem;
                        if (pinnedByLabel.TryGetValue(lbl, out matchedItem) ||
                            (!string.IsNullOrEmpty(noExt) && pinnedByLabel.TryGetValue(noExt, out matchedItem)))
                        {
                            RegisterItemPosition(map, matchedItem, ic.X, ic.Y);
                        }
                        else
                        {
                            AddTargetSlot(map, lbl.ToLowerInvariant(), Tuple.Create(ic.X, ic.Y));
                            if (!string.IsNullOrEmpty(noExt) && !string.Equals(noExt, lbl, StringComparison.OrdinalIgnoreCase))
                                AddTargetSlot(map, noExt.ToLowerInvariant(), Tuple.Create(ic.X, ic.Y));
                        }

                        preservedPinnedLiveLabels.Add(lbl);
                        if (!string.IsNullOrEmpty(noExt)) preservedPinnedLiveLabels.Add(noExt);
                    }
                }
            }

            foreach (var zone in GetZonesSnapshot())
            {
                var zoneItems = LatestSnapshot.Items.Where(i => i.ZoneId == zone.Id && !IsPinnedSingleTile(i.FullPath)).ToList();
                // Keep only items that actually exist in SysListView32 right now when placing slots -> GUARANTEES ZERO EMPTY HOLES!
                if (liveLabelSet != null)
                {
                    zoneItems = zoneItems.Where(i =>
                        liveLabelSet.Contains(i.Name.Trim()) ||
                        liveLabelSet.Contains(i.DisplayName.Trim()) ||
                        liveLabelSet.Contains(Path.GetFileNameWithoutExtension(i.Name).Trim())
                    ).ToList();
                }

                int cols = Math.Max(1, zone.Cols);
                int rows = Math.Max(1, zone.Rows);
                int capacity = cols * rows;

                if (zoneItems.Count > capacity)
                {
                    overflowWarnings.Add(string.Format("「{0}」有 {1} 项，超出手动设定的 {2}×{3}={4} 格",
                        zone.Name, zoneItems.Count, cols, rows, capacity));
                }

                int placed = 0;
                for (int r = 0; r < rows && placed < zoneItems.Count; r++)
                {
                    for (int c = 0; c < cols && placed < zoneItems.Count; c++)
                    {
                        int gc = Math.Max(0, Math.Min(metrics.TotalCols - 1, zone.StartCol + c));
                        int gr = Math.Max(0, Math.Min(metrics.TotalRows - 1, zone.StartRow + r));
                        string key = gc + "," + gr;
                        if (occupied.Contains(key)) continue;

                        occupied.Add(key);
                        int posX = metrics.GridOriginX + gc * metrics.CellW;
                        int posY = metrics.GridOriginY + gr * metrics.CellH;
                        RegisterItemPosition(map, zoneItems[placed], posX, posY);
                        placed++;
                    }
                }

                for (int extra = placed; extra < zoneItems.Count; extra++)
                {
                    overflowItems.Add(zoneItems[extra]);
                }
            }

            // Place Windows virtual icons (此电脑/回收站/Administrator) + any overflow items onto exact native grid slots OUTSIDE all zones
            var knownLabels = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            foreach (var it in LatestSnapshot.Items)
            {
                knownLabels.Add(it.Name.Trim());
                knownLabels.Add(it.DisplayName.Trim());
                string noExt = Path.GetFileNameWithoutExtension(it.Name);
                if (!string.IsNullOrEmpty(noExt)) knownLabels.Add(noExt.Trim());
            }
            foreach (string pl in preservedPinnedLiveLabels)
            {
                knownLabels.Add(pl);
            }

            var virtualIcons = liveNative.Where(ic => !knownLabels.Contains(ic.Label.Trim()) && !knownLabels.Contains(Path.GetFileNameWithoutExtension(ic.Label).Trim())).ToList();

            var freeGridSlots = new List<Tuple<int, int>>();
            // Prefer Rows 1..TotalRows-1 first so overflow/virtual icons NEVER pile across Row 0 behind Dynamic Island / TopSystemBar!
            for (int r = 1; r < metrics.TotalRows; r++)
            {
                for (int c = 0; c < metrics.TotalCols; c++)
                {
                    string k = c + "," + r;
                    if (!zoneCells.Contains(k) && !headerGuardCells.Contains(k) && !occupied.Contains(k))
                        freeGridSlots.Add(Tuple.Create(c, r));
                }
            }
            // Only use Row 0 as a last-resort fallback (skipping top-center Dynamic Island / TopSystemBar band first)
            int topCenterL = Math.Max(2, (int)Math.Floor(metrics.TotalCols * 0.30));
            int topCenterR = Math.Min(metrics.TotalCols - 3, (int)Math.Ceiling(metrics.TotalCols * 0.70));
            for (int c = 0; c < metrics.TotalCols; c++)
            {
                if (c >= topCenterL && c <= topCenterR) continue;
                string k = c + ",0";
                if (!zoneCells.Contains(k) && !headerGuardCells.Contains(k) && !occupied.Contains(k))
                    freeGridSlots.Add(Tuple.Create(c, 0));
            }
            for (int c = topCenterL; c <= topCenterR; c++)
            {
                string k = c + ",0";
                if (!zoneCells.Contains(k) && !headerGuardCells.Contains(k) && !occupied.Contains(k))
                    freeGridSlots.Add(Tuple.Create(c, 0));
            }

            int cursor = 0;
            foreach (var vic in virtualIcons)
            {
                if (cursor >= freeGridSlots.Count) break;
                var cell = freeGridSlots[cursor++];
                occupied.Add(cell.Item1 + "," + cell.Item2);
                AddTargetSlot(map, vic.Label.Trim().ToLowerInvariant(), Tuple.Create(
                    metrics.GridOriginX + cell.Item1 * metrics.CellW,
                    metrics.GridOriginY + cell.Item2 * metrics.CellH));
            }

            foreach (var ov in overflowItems)
            {
                if (cursor >= freeGridSlots.Count) break;
                var cell = freeGridSlots[cursor++];
                occupied.Add(cell.Item1 + "," + cell.Item2);
                RegisterItemPosition(map, ov,
                    metrics.GridOriginX + cell.Item1 * metrics.CellW,
                    metrics.GridOriginY + cell.Item2 * metrics.CellH);
            }

            return map;
        }

        private static void AddTargetSlot(Dictionary<string, List<Tuple<int, int>>> map, string key, Tuple<int, int> pt)
        {
            if (string.IsNullOrEmpty(key)) return;
            List<Tuple<int, int>> list;
            if (!map.TryGetValue(key, out list))
            {
                list = new List<Tuple<int, int>>();
                map[key] = list;
            }
            list.Add(pt);
        }

        private static void RegisterItemPosition(Dictionary<string, List<Tuple<int, int>>> map, DesktopItem item, int px, int py)
        {
            var pt = Tuple.Create(px, py);
            var keys = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            string k1 = (item.Name ?? "").Trim().ToLowerInvariant();
            string k2 = (item.DisplayName ?? "").Trim().ToLowerInvariant();
            string k3 = Path.GetFileNameWithoutExtension(item.Name ?? "").Trim().ToLowerInvariant();
            if (!string.IsNullOrEmpty(k1)) keys.Add(k1);
            if (!string.IsNullOrEmpty(k2)) keys.Add(k2);
            if (!string.IsNullOrEmpty(k3)) keys.Add(k3);
            foreach (string k in keys)
            {
                AddTargetSlot(map, k, pt);
            }
        }

        /// <summary>
        /// Ultra-fast live mover for a SINGLE zone during interactive dragging/resizing!
        /// Moves ONLY the icons belonging to zoneId (~5ms) without touching other zones or overwriting backup!
        /// </summary>
        public void ApplySingleZoneIconsLive(string zoneId)
        {
            if (LatestSnapshot == null || string.IsNullOrEmpty(zoneId)) return;
            var zone = GetZonesSnapshot().FirstOrDefault(z => z.Id == zoneId);
            if (zone == null) return;

            var metrics = Win32Desktop.GetRealDesktopMetrics();
            var liveNative = Win32Desktop.ReadNativeDesktopIcons();
            if (liveNative.Count > 0 && (HasZoneTargetIntruderCollision(zone.Id, metrics, liveNative) || HasStrandedIconsOutsideZones(metrics, liveNative)))
            {
                DesktopMetrics m2;
                List<string> warn2;
                var fullMap = ComputeNativeGridLayout(out m2, out warn2);
                if (fullMap.Count > 0)
                {
                    bool blockedFull;
                    Win32Desktop.ApplyNativeDesktopPositions(fullMap, out blockedFull);
                }
                return;
            }

            var zoneItems = LatestSnapshot.Items.Where(i => i.ZoneId == zone.Id && !IsPinnedSingleTile(i.FullPath)).ToList();
            if (liveNative.Count > 0)
            {
                var liveLabelSet = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
                foreach (var ic in liveNative)
                {
                    string lbl = ic.Label.Trim();
                    if (string.IsNullOrEmpty(lbl)) continue;
                    liveLabelSet.Add(lbl);
                    string noExt = Path.GetFileNameWithoutExtension(lbl);
                    if (!string.IsNullOrEmpty(noExt)) liveLabelSet.Add(noExt.Trim());
                }
                zoneItems = zoneItems.Where(i =>
                    liveLabelSet.Contains(i.Name.Trim()) ||
                    liveLabelSet.Contains(i.DisplayName.Trim()) ||
                    liveLabelSet.Contains(Path.GetFileNameWithoutExtension(i.Name).Trim())
                ).ToList();
            }

            int cols = Math.Max(1, zone.Cols);
            int rows = Math.Max(1, zone.Rows);
            var map = new Dictionary<string, List<Tuple<int, int>>>();
            int placed = 0;

            for (int r = 0; r < rows && placed < zoneItems.Count; r++)
            {
                for (int c = 0; c < cols && placed < zoneItems.Count; c++)
                {
                    int gc = Math.Max(0, Math.Min(metrics.TotalCols - 1, zone.StartCol + c));
                    int gr = Math.Max(0, Math.Min(metrics.TotalRows - 1, zone.StartRow + r));
                    int posX = metrics.GridOriginX + gc * metrics.CellW;
                    int posY = metrics.GridOriginY + gr * metrics.CellH;
                    RegisterItemPosition(map, zoneItems[placed], posX, posY);
                    placed++;
                }
            }

            if (map.Count > 0)
            {
                bool blocked;
                Win32Desktop.ApplyNativeDesktopPositions(map, out blocked);
            }
        }

        private bool HasStrandedIconsOutsideZones(DesktopMetrics metrics, List<NativeIconInfo> liveNative)
        {
            if (liveNative == null || liveNative.Count == 0 || LatestSnapshot == null) return false;
            var rectMap = ComputeZonePixelRects(metrics);
            var zonesSnap = GetZonesSnapshot();
            var zoneAreas = new List<Tuple<ZonePixelRect, DesktopZoneConfig>>();
            foreach (var z in zonesSnap)
            {
                ZonePixelRect zr;
                if (rectMap.TryGetValue(z.Id, out zr))
                    zoneAreas.Add(Tuple.Create(zr, z));
            }
            if (zoneAreas.Count == 0) return false;

            var knownLabels = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            foreach (var it in LatestSnapshot.Items)
            {
                if (IsPinnedSingleTile(it.FullPath)) continue;
                if (!string.IsNullOrEmpty(it.Name)) knownLabels.Add(it.Name.Trim());
                if (!string.IsNullOrEmpty(it.DisplayName)) knownLabels.Add(it.DisplayName.Trim());
                string noExt = Path.GetFileNameWithoutExtension(it.Name ?? "");
                if (!string.IsNullOrEmpty(noExt)) knownLabels.Add(noExt.Trim());
            }

            foreach (var ic in liveNative)
            {
                string lbl = (ic.Label ?? "").Trim();
                if (string.IsNullOrEmpty(lbl)) continue;
                string noExt = Path.GetFileNameWithoutExtension(lbl).Trim();
                if (!knownLabels.Contains(lbl) && !knownLabels.Contains(noExt)) continue;
                if (!IsPointInsideAnyZoneGrid(ic.X, ic.Y, zoneAreas))
                    return true;
            }
            return false;
        }

        public string ApplyZonesToNativeDesktop(out bool autoArrangeBlocked)
        {
            autoArrangeBlocked = false;
            AutoFitZoneSizes(false);

            var metrics = Win32Desktop.GetRealDesktopMetrics();
            var currentIcons = Win32Desktop.ReadNativeDesktopIcons();
            List<string> warnings;
            var map = ComputeNativeGridLayout(metrics, currentIcons, out warnings);

            int needMoveCount = 0;
            if (currentIcons.Count > 0)
            {
                Win32Desktop.BuildNativePositionPlan(currentIcons, map, out needMoveCount);
                if (needMoveCount > 0)
                {
                    var backupSnap = new IconLayoutBackup
                    {
                        SavedAt = DateTime.Now.ToString("yyyy-MM-dd HH:mm:ss"),
                        Icons = new List<NativeIconInfo>(currentIcons)
                    };
                    string backupPath = IconBackupPath;
                    Task.Run(delegate { try { JsonStore.Save(backupPath, backupSnap); } catch (Exception diagEx) { DiagLog.Swallow("DesktopEngine.Layout.ApplyZonesToNativeDesktop", diagEx); } });
                }
            }

            int moved = Win32Desktop.ApplyNativeDesktopPositions(map, currentIcons, out autoArrangeBlocked);
            if (moved == 0 && currentIcons.Count == 0)
            {
                return "未检测到原生桌面图标窗口（请确认未隐藏原生图标）。";
            }

            string msg = string.Format("已按各区实际文件数自适应大小并排布 {0} 个原生图标（屏幕 {1}×{2} · 实测图标 {3}×{4}px）。",
                moved, metrics.ScreenW, metrics.ScreenH, metrics.IconBoundsW, metrics.IconBoundsH);
            if (autoArrangeBlocked)
            {
                msg += "\n⚠ 检测到系统开启了「自动排列图标」，请桌面右键 → 查看 → 取消勾选「自动排列图标」后再点一次。";
            }
            if (warnings.Count > 0)
            {
                msg += "\n提示：" + string.Join("；", warnings);
            }
            return msg;
        }

        public string RestorePreviousIconLayout()
        {
            var backup = JsonStore.Load<IconLayoutBackup>(IconBackupPath);
            if (backup == null || backup.Icons.Count == 0)
                return "还没有排布备份记录。";

            var map = new Dictionary<string, List<Tuple<int, int>>>();
            foreach (var ic in backup.Icons)
            {
                AddTargetSlot(map, ic.Label.Trim().ToLowerInvariant(), Tuple.Create(ic.X, ic.Y));
            }
            bool blocked;
            int moved = Win32Desktop.ApplyNativeDesktopPositions(map, out blocked);
            return string.Format("已还原 {0} 个桌面图标到 {1} 的原始位置。", moved, backup.SavedAt);
        }

    }
}
