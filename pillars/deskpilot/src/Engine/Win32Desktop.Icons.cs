using System;
using System.Collections.Concurrent;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Windows;
using System.Windows.Interop;

namespace DeskPilot
{
    public static partial class Win32Desktop
    {
        public static IntPtr FindDesktopShellDefView()
        {
            IntPtr progman = FindWindow("Progman", null);
            if (progman != IntPtr.Zero)
            {
                IntPtr dv = FindWindowEx(progman, IntPtr.Zero, "SHELLDLL_DefView", null);
                if (dv != IntPtr.Zero) return dv;
            }
            IntPtr worker = IntPtr.Zero;
            for (int i = 0; i < 4096; i++)
            {
                worker = FindWindowEx(IntPtr.Zero, worker, "WorkerW", null);
                if (worker == IntPtr.Zero) break;
                IntPtr dv = FindWindowEx(worker, IntPtr.Zero, "SHELLDLL_DefView", null);
                if (dv != IntPtr.Zero) return dv;
            }
            return IntPtr.Zero;
        }

        public static IntPtr FindDesktopListView()
        {
            IntPtr dv = FindDesktopShellDefView();
            if (dv == IntPtr.Zero) return IntPtr.Zero;
            return FindWindowEx(dv, IntPtr.Zero, "SysListView32", "FolderView");
        }

        public static bool IsAutoArrangeEnabled()
        {
            IntPtr lv = FindDesktopListView();
            if (lv == IntPtr.Zero) return false;
            return (GetWindowLong(lv, GWL_STYLE) & LVS_AUTOARRANGE) != 0;
        }

        public static bool AreDesktopIconsVisible()
        {
            IntPtr lv = FindDesktopListView();
            if (lv == IntPtr.Zero) return true;
            return IsWindowVisible(lv);
        }

        public static bool ToggleDesktopIconsVisibility()
        {
            IntPtr dv = FindDesktopShellDefView();
            if (dv == IntPtr.Zero) return true;
            SendMessageSafe(dv, WM_COMMAND, new IntPtr(IDM_TOGGLE_DESKTOP_ICONS), IntPtr.Zero);
            return AreDesktopIconsVisible();
        }

        public static bool SetDesktopIconsVisible(bool visible)
        {
            bool current = AreDesktopIconsVisible();
            if (current == visible) return current;
            return ToggleDesktopIconsVisibility();
        }

        public static bool TryDisableAutoArrange()
        {
            if (!IsAutoArrangeEnabled()) return true;
            IntPtr dv = FindDesktopShellDefView();
            if (dv == IntPtr.Zero) return false;
            SendMessageSafe(dv, WM_COMMAND, new IntPtr(IDM_AUTO_ARRANGE), IntPtr.Zero);
            return !IsAutoArrangeEnabled();
        }

        public static bool GetDesktopGridSpacing(out int cellW, out int cellH)
        {
            cellW = 76;
            cellH = 98;
            IntPtr lv = FindDesktopListView();
            if (lv == IntPtr.Zero || IsDesktopWindowHung(lv)) return false;
            long res = SendMessageSafe(lv, LVM_GETITEMSPACING, IntPtr.Zero, IntPtr.Zero).ToInt64();
            int w = (int)(res & 0xFFFF);
            int h = (int)((res >> 16) & 0xFFFF);
            bool ok = false;
            if (w >= 40 && w <= 480) { cellW = w; ok = true; }
            if (h >= 40 && h <= 480) { cellH = h; ok = ok && true; } else ok = false;
            return ok;
        }

        /// <summary>
        /// Reads REAL screen resolution, DPI scale, SysListView32 cell spacing, AND the real rendered
        /// icon bounding rectangle (LVM_GETITEMRECT vs LVM_GETITEMPOSITION) so zones align with 1px accuracy
        /// regardless of resolution, DPI, or icon size!
        /// </summary>
        /// <summary>
        /// Zero-IPC screen/workarea/DPI metrics (&lt;0.01 ms, never touches explorer.exe).
        /// Use this for floating bars, tooltips, and high-frequency 60Hz drag/slider positioning!
        /// </summary>
        public static DesktopMetrics GetFastScreenMetrics()
        {
            PixelRect bounds, wa;
            ExternalBarInfo extBar;
            WinRustCompat.GetEffectivePrimaryMonitorInfo(out bounds, out wa, out extBar);
            int sw = bounds.Width > 0 ? bounds.Width : 1920;
            int sh = bounds.Height > 0 ? bounds.Height : 1080;
            int wl = wa.Left;
            int wt = wa.Top;
            int ww = wa.Width > 0 ? wa.Width : sw;
            int wh = wa.Height > 0 ? wa.Height : sh;

            double wpfW = SystemParameters.PrimaryScreenWidth > 0 ? SystemParameters.PrimaryScreenWidth : sw;
            double wpfH = SystemParameters.PrimaryScreenHeight > 0 ? SystemParameters.PrimaryScreenHeight : sh;
            double dpiX = sw / wpfW;
            double dpiY = sh / wpfH;
            if (dpiX < 0.5 || dpiX > 4.0) dpiX = 1.0;
            if (dpiY < 0.5 || dpiY > 4.0) dpiY = 1.0;

            return new DesktopMetrics
            {
                ScreenW = sw,
                ScreenH = sh,
                WorkLeft = wl,
                WorkTop = wt,
                WorkW = ww,
                WorkH = wh,
                DpiScaleX = dpiX,
                DpiScaleY = dpiY
            };
        }

        private static int PickModeOrMedian(List<int> values, int fallback)
        {
            if (values == null || values.Count == 0) return fallback;
            var counts = new Dictionary<int, int>();
            int bestVal = values[0];
            int bestCnt = 0;
            for (int i = 0; i < values.Count; i++)
            {
                int v = values[i];
                int c = counts.ContainsKey(v) ? (counts[v] + 1) : 1;
                counts[v] = c;
                if (c > bestCnt) { bestCnt = c; bestVal = v; }
            }
            if (bestCnt >= 2 || values.Count <= 2) return bestVal;
            var sorted = new List<int>(values);
            sorted.Sort();
            return sorted[sorted.Count / 2];
        }

        private static void GetListViewScreenOrigin(IntPtr lv, out int scrX, out int scrY)
        {
            scrX = 0;
            scrY = 0;
            if (lv == IntPtr.Zero) return;
            try
            {
                var pt = new POINT { X = 0, Y = 0 };
                if (ClientToScreen(lv, ref pt))
                {
                    scrX = pt.X;
                    scrY = pt.Y;
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("Win32Desktop.GetListViewScreenOrigin", diagEx); }
        }

        private static readonly object _metricsCacheLock = new object();
        private static DesktopMetrics _cachedMetrics;
        private static long _cachedMetricsTicks;
        private static string _cachedMetricsScreenKey;

        public static void InvalidateDesktopMetricsCache()
        {
            lock (_metricsCacheLock)
            {
                _cachedMetricsTicks = 0;
            }
        }

        /// <summary>
        /// Samples native SysListView32 icon spacing, real grid origin, and unselected icon bounding rectangle.
        /// Filters out selected-icon expansion and uses mode/median statistics so clicking/selecting icons NEVER drifts zone frames!
        /// Caches result for 1.5s per screen/workarea signature to eliminate redundant cross-process Explorer IPC bursts.
        /// </summary>
        public static DesktopMetrics GetRealDesktopMetrics(bool forceRefresh = false)
        {
            PixelRect bounds, wa;
            NativeDisplayHelper.GetPrimaryMonitorInfo(out bounds, out wa);
            int sw = bounds.Width > 0 ? bounds.Width : 1920;
            int sh = bounds.Height > 0 ? bounds.Height : 1080;
            int wl = wa.Left;
            int wt = wa.Top;
            int ww = wa.Width > 0 ? wa.Width : sw;
            int wh = wa.Height > 0 ? wa.Height : sh;

            string scrKey = sw + "x" + sh + "|" + wl + "," + wt + "," + ww + "," + wh;
            long nowTicks = Environment.TickCount & 0x7FFFFFFF;
            if (!forceRefresh)
            {
                lock (_metricsCacheLock)
                {
                    if (_cachedMetricsTicks > 0
                        && Math.Abs(nowTicks - _cachedMetricsTicks) < 1500
                        && string.Equals(_cachedMetricsScreenKey, scrKey, StringComparison.Ordinal))
                    {
                        return _cachedMetrics;
                    }
                }
            }

            double wpfW = SystemParameters.PrimaryScreenWidth > 0 ? SystemParameters.PrimaryScreenWidth : sw;
            double wpfH = SystemParameters.PrimaryScreenHeight > 0 ? SystemParameters.PrimaryScreenHeight : sh;
            double dpiX = sw / wpfW;
            double dpiY = sh / wpfH;
            if (dpiX < 0.5 || dpiX > 4.0) dpiX = 1.0;
            if (dpiY < 0.5 || dpiY > 4.0) dpiY = 1.0;

            int cellW, cellH;
            bool validSpacing = GetDesktopGridSpacing(out cellW, out cellH);

            IntPtr lv = FindDesktopListView();
            int lvScrX, lvScrY;
            GetListViewScreenOrigin(lv, out lvScrX, out lvScrY);
            // SysListView32 item positions live in ListView client coordinates (offset when a secondary monitor sits left/above primary).
            int lvWl = wl - lvScrX;
            int lvWt = wt - lvScrY;

            // Accurate Windows Explorer 100%-scaled defaults (e.g. 48px icon centered in 76px cell -> posX=14, offX=-14, offY=+3, 2-line h=89)
            int offX = -(int)Math.Round(14 * dpiX);
            int offY = (int)Math.Round(3 * dpiY);
            int bW = cellW;
            int bH = Math.Max(48, cellH - (int)Math.Round(9 * dpiY));
            int originX = lvWl + (int)Math.Round(14 * dpiX);
            int originY = lvWt + (int)Math.Round(2 * dpiY);
            bool hasOriginXConsensus = false;

            // Single OpenProcess + VirtualAllocEx session: read icon positions for real grid origin consensus
            // AND sample unselected icon bounding rectangles via LVM_GETITEMRECT (zero duplicate IPC / zero LVM_GETITEMTEXTW!).
            if (lv != IntPtr.Zero && !IsDesktopWindowHung(lv))
            {
                int count = SendMessageSafe(lv, LVM_GETITEMCOUNT, IntPtr.Zero, IntPtr.Zero).ToInt32();
                if (count > 0)
                {
                    uint pid;
                    GetWindowThreadProcessId(lv, out pid);
                    IntPtr hProc = OpenProcess(PROCESS_VM_OPERATION | PROCESS_VM_READ | PROCESS_VM_WRITE, false, pid);
                    if (hProc != IntPtr.Zero)
                    {
                        IntPtr remote = VirtualAllocEx(hProc, IntPtr.Zero, new UIntPtr(64), MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
                        if (remote != IntPtr.Zero)
                        {
                            try
                            {
                                IntPtr ptPtr = remote;
                                IntPtr rectPtr = new IntPtr(remote.ToInt64() + 16);
                                var modXCount = new Dictionary<int, int>();
                                var modYCount = new Dictionary<int, int>();
                                int inAreaCount = 0;
                                int sampleLimit = Math.Min(count, 48);
                                var dxLSamples = new List<int>(sampleLimit);
                                var dyTSamples = new List<int>(sampleLimit);
                                var rwSamples = new List<int>(sampleLimit);
                                var rhSamples = new List<int>(sampleLimit);
                                var fallbackDxL = new List<int>(8);
                                var fallbackDyT = new List<int>(8);
                                var fallbackRw = new List<int>(8);
                                var fallbackRh = new List<int>(8);
                                byte[] ptBuf = new byte[8];
                                byte[] rectInit = new byte[16];
                                byte[] rectBuf = new byte[16];

                                for (int idx = 0; idx < count; idx++)
                                {
                                    if (SendMessageSafe(lv, LVM_GETITEMPOSITION, new IntPtr(idx), ptPtr) == IntPtr.Zero) continue;
                                    UIntPtr read;
                                    ReadProcessMemory(hProc, ptPtr, ptBuf, new UIntPtr(8), out read);
                                    int px = BitConverter.ToInt32(ptBuf, 0);
                                    int py = BitConverter.ToInt32(ptBuf, 4);

                                    if (px >= lvWl && px < lvWl + ww && py >= lvWt && py < lvWt + wh)
                                    {
                                        inAreaCount++;
                                        int mx = (px - lvWl) % cellW;
                                        int my = (py - lvWt) % cellH;
                                        modXCount[mx] = modXCount.ContainsKey(mx) ? modXCount[mx] + 1 : 1;
                                        modYCount[my] = modYCount.ContainsKey(my) ? modYCount[my] + 1 : 1;
                                    }

                                    if (idx >= sampleLimit) continue;
                                    if (px < lvWl - cellW || px >= lvWl + ww + cellW || py < lvWt - cellH || py >= lvWt + wh + cellH) continue;

                                    bool isSelected = (SendMessageSafe(lv, LVM_GETITEMSTATE, new IntPtr(idx), new IntPtr(LVIS_SELECTED)).ToInt32() & LVIS_SELECTED) != 0;

                                    Array.Clear(rectInit, 0, 16);
                                    BitConverter.GetBytes(LVIR_BOUNDS).CopyTo(rectInit, 0);
                                    UIntPtr written;
                                    WriteProcessMemory(hProc, rectPtr, rectInit, new UIntPtr(16), out written);

                                    if (SendMessageSafe(lv, LVM_GETITEMRECT, new IntPtr(idx), rectPtr) == IntPtr.Zero) continue;
                                    ReadProcessMemory(hProc, rectPtr, rectBuf, new UIntPtr(16), out read);
                                    int rl = BitConverter.ToInt32(rectBuf, 0);
                                    int rt = BitConverter.ToInt32(rectBuf, 4);
                                    int rr = BitConverter.ToInt32(rectBuf, 8);
                                    int rb = BitConverter.ToInt32(rectBuf, 12);
                                    int rw = rr - rl;
                                    int rh = rb - rt;
                                    if (rw >= 36 && rw <= cellW + 16 && rh >= 36 && rh <= cellH + 16)
                                    {
                                        int dxL = rl - px;
                                        int dyT = rt - py;
                                        if (dxL >= -cellW && dxL <= cellW && dyT >= -cellH && dyT <= cellH)
                                        {
                                            if (!isSelected)
                                            {
                                                dxLSamples.Add(dxL);
                                                dyTSamples.Add(dyT);
                                                rwSamples.Add(rw);
                                                rhSamples.Add(rh);
                                            }
                                            else if (fallbackDxL.Count < 8)
                                            {
                                                fallbackDxL.Add(dxL);
                                                fallbackDyT.Add(dyT);
                                                fallbackRw.Add(rw);
                                                fallbackRh.Add(rh);
                                            }
                                        }
                                    }
                                }

                                if (inAreaCount > 0)
                                {
                                    int bestX = -1, bestXCnt = -1;
                                    foreach (var kv in modXCount) { if (kv.Value > bestXCnt) { bestXCnt = kv.Value; bestX = kv.Key; } }
                                    int bestY = -1, bestYCnt = -1;
                                    foreach (var kv in modYCount) { if (kv.Value > bestYCnt) { bestYCnt = kv.Value; bestY = kv.Key; } }
                                    int minConsensus = Math.Max(2, count / 5);
                                    if (bestX >= 0 && bestXCnt >= minConsensus) { originX = lvWl + bestX; hasOriginXConsensus = true; }
                                    if (bestY >= 0 && bestYCnt >= minConsensus) originY = lvWt + bestY;
                                }

                                List<int> useDxL = dxLSamples.Count > 0 ? dxLSamples : fallbackDxL;
                                List<int> useDyT = dyTSamples.Count > 0 ? dyTSamples : fallbackDyT;
                                List<int> useRw = rwSamples.Count > 0 ? rwSamples : fallbackRw;
                                List<int> useRh = rhSamples.Count > 0 ? rhSamples : fallbackRh;

                                if (useDxL.Count > 0)
                                {
                                    offX = PickModeOrMedian(useDxL, offX);
                                    offY = PickModeOrMedian(useDyT, offY);
                                    int modeW = PickModeOrMedian(useRw, cellW);
                                    if (modeW >= 40) bW = Math.Min(modeW, cellW);

                                    // Use true unselected 2-line icon height (capped to cellH - 2 so bottom border hugs labels tightly!)
                                    int maxSafeH = Math.Max(48, cellH - 2);
                                    int bestH = 0;
                                    for (int i = 0; i < useRh.Count; i++)
                                    {
                                        int h = useRh[i];
                                        if (h <= maxSafeH && h > bestH) bestH = h;
                                    }
                                    if (bestH < 40) bestH = Math.Min(maxSafeH, PickModeOrMedian(useRh, bH));
                                    if (bestH >= 40) bH = bestH;

                                    // If icon positions had no consensus yet, anchor GridOriginX directly from real Explorer icon offset (-offX)
                                    if (!hasOriginXConsensus && offX <= 0 && -offX < cellW)
                                    {
                                        originX = lvWl + (-offX);
                                    }
                                }
                            }
                            finally
                            {
                                VirtualFreeEx(hProc, remote, UIntPtr.Zero, MEM_RELEASE);
                            }
                        }
                        CloseHandle(hProc);
                    }
                }
            }

            // Use WorkingArea directly (already excludes visible Windows Taskbar!); leave only 18px extra safety margin
            // (If Taskbar is auto-hidden like WorkH == ScreenH, leave 96px for bottom Dock)
            bool taskbarAutoHidden = (wh >= sh - 8);
            int bottomPad = taskbarAutoHidden ? (int)Math.Round(96 * dpiY) : (int)Math.Round(18 * dpiY);
            int usableH = Math.Max(480, wh - bottomPad);

            // Match Windows Explorer's OWN native column calculation: WorkW / CellW (e.g. 1920 / 76 = 25 full columns!)
            // Previously subtracting an arbitrary 24px truncated 25 -> 24, leaving a dead unusable column on the right edge!
            int exactCols = Math.Max(10, ww / cellW);

            var built = new DesktopMetrics
            {
                ScreenW = sw,
                ScreenH = sh,
                WorkLeft = wl,
                WorkTop = wt,
                WorkW = ww,
                WorkH = wh,
                DpiScaleX = dpiX,
                DpiScaleY = dpiY,
                CellW = cellW,
                CellH = cellH,
                GridOriginX = originX,
                GridOriginY = originY,
                IconBoundsOffsetX = offX,
                IconBoundsOffsetY = offY,
                IconBoundsW = bW,
                IconBoundsH = bH,
                ListViewScreenOriginX = lvScrX,
                ListViewScreenOriginY = lvScrY,
                TotalCols = exactCols,
                TotalRows = Math.Max(6, usableH / cellH),
                IsValidDesktopSpacing = validSpacing
            };
            lock (_metricsCacheLock)
            {
                _cachedMetrics = built;
                _cachedMetricsTicks = Environment.TickCount & 0x7FFFFFFF;
                _cachedMetricsScreenKey = scrKey;
            }
            return built;
        }

        public static List<NativeIconInfo> ReadNativeDesktopIcons()
        {
            var result = new List<NativeIconInfo>();
            IntPtr lv = FindDesktopListView();
            if (lv == IntPtr.Zero || IsDesktopWindowHung(lv)) return result;

            // Fast native C++20 path (zero per-icon managed marshaling / allocations)
            if (NativeCoreInterop.TryReadDesktopIcons(lv, out List<NativeIconInfo> nativeIcons) && nativeIcons != null)
                return nativeIcons;

            int count = SendMessageSafe(lv, LVM_GETITEMCOUNT, IntPtr.Zero, IntPtr.Zero).ToInt32();
            if (count <= 0) return result;

            uint pid;
            GetWindowThreadProcessId(lv, out pid);
            IntPtr hProc = OpenProcess(PROCESS_VM_OPERATION | PROCESS_VM_READ | PROCESS_VM_WRITE, false, pid);
            if (hProc == IntPtr.Zero) return result;

            int lvItemSize = Marshal.SizeOf(typeof(LVITEM64));
            int textBufBytes = 520;
            int ptSize = Marshal.SizeOf(typeof(POINT));
            int totalAlloc = lvItemSize + textBufBytes + ptSize;

            IntPtr remoteMem = VirtualAllocEx(hProc, IntPtr.Zero, new UIntPtr((uint)totalAlloc), MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            if (remoteMem == IntPtr.Zero)
            {
                CloseHandle(hProc);
                return result;
            }

            try
            {
                IntPtr remoteTextPtr = new IntPtr(remoteMem.ToInt64() + lvItemSize);
                IntPtr remotePtPtr = new IntPtr(remoteMem.ToInt64() + lvItemSize + textBufBytes);

                byte[] itemBuf = new byte[lvItemSize];
                byte[] textBuf = new byte[textBufBytes];
                byte[] ptBuf = new byte[ptSize];

                // Hoist invariant LVITEM64 struct marshaling & WriteProcessMemory ONCE outside the per-icon loop!
                var lvItem = new LVITEM64
                {
                    iSubItem = 0,
                    pszText = remoteTextPtr,
                    cchTextMax = 256
                };
                IntPtr localPtr = Marshal.AllocHGlobal(lvItemSize);
                try
                {
                    Marshal.StructureToPtr(lvItem, localPtr, false);
                    Marshal.Copy(localPtr, itemBuf, 0, lvItemSize);
                }
                finally
                {
                    Marshal.FreeHGlobal(localPtr);
                }
                UIntPtr written;
                WriteProcessMemory(hProc, remoteMem, itemBuf, new UIntPtr((uint)lvItemSize), out written);

                for (int i = 0; i < count; i++)
                {
                    int chars = SendMessageSafe(lv, LVM_GETITEMTEXTW, new IntPtr(i), remoteMem).ToInt32();

                    string label = "";
                    if (chars > 0)
                    {
                        UIntPtr read;
                        int byteLen = Math.Min(textBufBytes, chars * 2);
                        ReadProcessMemory(hProc, remoteTextPtr, textBuf, new UIntPtr((uint)byteLen), out read);
                        label = Encoding.Unicode.GetString(textBuf, 0, byteLen).TrimEnd('\0');
                    }

                    int x = 0, y = 0;
                    if (SendMessageSafe(lv, LVM_GETITEMPOSITION, new IntPtr(i), remotePtPtr) != IntPtr.Zero)
                    {
                        UIntPtr readPt;
                        ReadProcessMemory(hProc, remotePtPtr, ptBuf, new UIntPtr((uint)ptSize), out readPt);
                        x = BitConverter.ToInt32(ptBuf, 0);
                        y = BitConverter.ToInt32(ptBuf, 4);
                    }

                    if (!string.IsNullOrEmpty(label))
                    {
                        result.Add(new NativeIconInfo { Index = i, Label = label, X = x, Y = y });
                    }
                }
            }
            finally
            {
                VirtualFreeEx(hProc, remoteMem, UIntPtr.Zero, MEM_RELEASE);
                CloseHandle(hProc);
            }

            return result;
        }

        private static string ReadSingleItemLabelPrewritten(IntPtr lv, IntPtr hProc, IntPtr remoteMem, IntPtr remoteTextPtr, int textBufBytes, byte[] textBuf, int idx)
        {
            int chars = SendMessageSafe(lv, LVM_GETITEMTEXTW, new IntPtr(idx), remoteMem).ToInt32();
            if (chars <= 0) return "";
            UIntPtr read;
            int byteLen = Math.Min(textBufBytes, chars * 2);
            ReadProcessMemory(hProc, remoteTextPtr, textBuf, new UIntPtr((uint)byteLen), out read);
            return Encoding.Unicode.GetString(textBuf, 0, byteLen).TrimEnd('\0');
        }

        private static Dictionary<string, List<int>> SnapshotLiveLabelIndices(IntPtr lv, IntPtr hProc, IntPtr remoteMem, IntPtr remoteTextPtr, int textBufBytes, byte[] textBuf, int count)
        {
            var dict = new Dictionary<string, List<int>>(StringComparer.OrdinalIgnoreCase);
            for (int i = 0; i < count; i++)
            {
                string lbl = ReadSingleItemLabelPrewritten(lv, hProc, remoteMem, remoteTextPtr, textBufBytes, textBuf, i);
                if (string.IsNullOrEmpty(lbl)) continue;
                List<int> list;
                if (!dict.TryGetValue(lbl, out list)) { list = new List<int>(); dict[lbl] = list; }
                list.Add(i);
            }
            return dict;
        }

        private static int FindLiveIndexFast(
            IntPtr lv, IntPtr hProc, IntPtr remoteMem, IntPtr remoteTextPtr, int textBufBytes, byte[] textBuf,
            int count, string exactLabel, int hintIndex, HashSet<int> excludeIndices,
            ref Dictionary<string, List<int>> cachedMap)
        {
            // O(1) fast path: verify hintIndex directly via single IPC (no WriteProcessMemory!)
            if (hintIndex >= 0 && hintIndex < count && (excludeIndices == null || !excludeIndices.Contains(hintIndex)))
            {
                string lbl = ReadSingleItemLabelPrewritten(lv, hProc, remoteMem, remoteTextPtr, textBufBytes, textBuf, hintIndex);
                if (string.Equals(lbl, exactLabel, StringComparison.OrdinalIgnoreCase))
                    return hintIndex;
            }
            // O(N) amortized fallback: snapshot all live labels ONCE instead of O(N^2) linear scans!
            if (cachedMap == null)
                cachedMap = SnapshotLiveLabelIndices(lv, hProc, remoteMem, remoteTextPtr, textBufBytes, textBuf, count);
            List<int> indices;
            if (cachedMap.TryGetValue(exactLabel, out indices))
            {
                for (int k = 0; k < indices.Count; k++)
                {
                    int cand = indices[k];
                    if (excludeIndices != null && excludeIndices.Contains(cand)) continue;
                    string liveLbl = ReadSingleItemLabelPrewritten(lv, hProc, remoteMem, remoteTextPtr, textBufBytes, textBuf, cand);
                    if (string.Equals(liveLbl, exactLabel, StringComparison.OrdinalIgnoreCase))
                        return cand;
                }
            }
            // Explorer re-indexed mid-pass: refresh snapshot once and retry
            cachedMap = SnapshotLiveLabelIndices(lv, hProc, remoteMem, remoteTextPtr, textBufBytes, textBuf, count);
            if (cachedMap.TryGetValue(exactLabel, out indices))
            {
                for (int k = 0; k < indices.Count; k++)
                {
                    int cand = indices[k];
                    if (excludeIndices != null && excludeIndices.Contains(cand)) continue;
                    return cand;
                }
            }
            return -1;
        }

        private static bool TryPopUnusedTarget(
            Dictionary<string, List<Tuple<int, int>>> labelToTargets,
            string key,
            HashSet<string> usedTargets,
            out Tuple<int, int> target)
        {
            target = null;
            List<Tuple<int, int>> list;
            if (!labelToTargets.TryGetValue(key, out list) || list == null) return false;
            for (int i = 0; i < list.Count; i++)
            {
                var cand = list[i];
                string tk = cand.Item1 + "," + cand.Item2;
                if (usedTargets.Add(tk))
                {
                    target = cand;
                    return true;
                }
            }
            return false;
        }

        /// <summary>
        /// Places icons at exact native Windows grid coordinates with LIVE index re-verification AND full support
        /// for duplicate desktop labels (e.g., Hubstudio.lnk + Hubstudio folder both displaying as "Hubstudio"!).
        /// CRITICAL: Windows 10 SysListView32 dynamically re-sorts item indices (0..N-1) during LVM_SETITEMPOSITION!
        /// </summary>
        private static readonly object _positionApplyLock = new object();

        public static int ApplyNativeDesktopPositions(Dictionary<string, List<Tuple<int, int>>> labelToTargets, out bool autoArrangeBlocked)
        {
            return ApplyNativeDesktopPositions(labelToTargets, null, out autoArrangeBlocked);
        }

        public static int ApplyNativeDesktopPositions(Dictionary<string, List<Tuple<int, int>>> labelToTargets, List<NativeIconInfo> preReadIcons, out bool autoArrangeBlocked)
        {
            lock (_positionApplyLock)
            {
                return ApplyNativeDesktopPositionsLocked(labelToTargets, preReadIcons, out autoArrangeBlocked);
            }
        }

        internal static List<Tuple<string, int, int, int, int, int>> BuildNativePositionPlan(
            List<NativeIconInfo> current,
            Dictionary<string, List<Tuple<int, int>>> labelToTargets,
            out int needMoveCount)
        {
            var plan = new List<Tuple<string, int, int, int, int, int>>();
            var usedTargets = new HashSet<string>();
            var unmatched = new List<NativeIconInfo>();
            needMoveCount = 0;

            if (current == null || labelToTargets == null) return plan;

            // Pass 0A: Exact label match first (supports 1-to-many duplicate labels cleanly!)
            foreach (var ic in current)
            {
                Tuple<int, int> target;
                string key = ic.Label.Trim().ToLowerInvariant();
                if (TryPopUnusedTarget(labelToTargets, key, usedTargets, out target))
                {
                    int tx = Math.Max(0, target.Item1);
                    int ty = Math.Max(0, target.Item2);
                    if (Math.Abs(ic.X - tx) > 4 || Math.Abs(ic.Y - ty) > 4) needMoveCount++;
                    plan.Add(Tuple.Create(ic.Label, ic.Index, tx, ty, ic.X, ic.Y));
                    continue;
                }
                unmatched.Add(ic);
            }

            // Pass 0B: Extension-stripped match for remaining items
            foreach (var ic in unmatched)
            {
                Tuple<int, int> target;
                string noExt = Path.GetFileNameWithoutExtension(ic.Label).Trim().ToLowerInvariant();
                if (!string.IsNullOrEmpty(noExt) && TryPopUnusedTarget(labelToTargets, noExt, usedTargets, out target))
                {
                    int tx = Math.Max(0, target.Item1);
                    int ty = Math.Max(0, target.Item2);
                    if (Math.Abs(ic.X - tx) > 4 || Math.Abs(ic.Y - ty) > 4) needMoveCount++;
                    plan.Add(Tuple.Create(ic.Label, ic.Index, tx, ty, ic.X, ic.Y));
                }
            }

            return plan;
        }

        private static int ApplyNativeDesktopPositionsLocked(Dictionary<string, List<Tuple<int, int>>> labelToTargets, List<NativeIconInfo> preReadIcons, out bool autoArrangeBlocked)
        {
            autoArrangeBlocked = false;
            IntPtr lv = FindDesktopListView();
            if (lv == IntPtr.Zero || IsDesktopWindowHung(lv)) return 0;

            var current = (preReadIcons != null && preReadIcons.Count > 0) ? preReadIcons : ReadNativeDesktopIcons();
            int needMoveCount;
            var plan = BuildNativePositionPlan(current, labelToTargets, out needMoveCount);
            if (plan.Count == 0) return 0;
            if (needMoveCount == 0) return plan.Count; // All icons already on exact target slots: 0 Snap-To-Grid toggle, 0 InvalidateRect!

            if (IsAutoArrangeEnabled())
            {
                TryDisableAutoArrange();
                if (IsAutoArrangeEnabled())
                {
                    autoArrangeBlocked = true;
                }
            }

            // Temporarily disable Snap-To-Grid ONLY during placement so icons never bounce off occupied cells,
            // then restore cleanly. Uses timeout-protected SendMessageSafe and NEVER sends cross-process WM_SETREDRAW(0)!
            int prevExStyle = SendMessageSafe(lv, LVM_GETEXTENDEDLISTVIEWSTYLE, IntPtr.Zero, IntPtr.Zero).ToInt32();
            bool hadSnap = (prevExStyle & LVS_EX_SNAPTOGRID) != 0;
            if (hadSnap)
            {
                SendMessageSafe(lv, LVM_SETEXTENDEDLISTVIEWSTYLE, new IntPtr(LVS_EX_SNAPTOGRID), IntPtr.Zero);
            }

            int moved = 0;
            bool didModifyAnyPosition = false;
            try
            {
                uint pid;
                GetWindowThreadProcessId(lv, out pid);
                IntPtr hProc = OpenProcess(PROCESS_VM_OPERATION | PROCESS_VM_READ | PROCESS_VM_WRITE, false, pid);
                if (hProc == IntPtr.Zero) return 0;

                int lvItemSize = Marshal.SizeOf(typeof(LVITEM64));
                int textBufBytes = 520;
                IntPtr remoteMem = VirtualAllocEx(hProc, IntPtr.Zero, new UIntPtr((uint)(lvItemSize + textBufBytes)), MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
                if (remoteMem == IntPtr.Zero)
                {
                    CloseHandle(hProc);
                    return 0;
                }

                try
                {
                    IntPtr remoteTextPtr = new IntPtr(remoteMem.ToInt64() + lvItemSize);
                    byte[] itemBuf = new byte[lvItemSize];
                    byte[] textBuf = new byte[textBufBytes];
                    int totalCount = SendMessageSafe(lv, LVM_GETITEMCOUNT, IntPtr.Zero, IntPtr.Zero).ToInt32();

                    // Pre-write invariant LVITEM64 struct into Explorer ONCE (eliminates hundreds of WriteProcessMemory calls!)
                    var lvTemplate = new LVITEM64 { iSubItem = 0, pszText = remoteTextPtr, cchTextMax = 256 };
                    IntPtr localTpl = Marshal.AllocHGlobal(lvItemSize);
                    try
                    {
                        Marshal.StructureToPtr(lvTemplate, localTpl, false);
                        Marshal.Copy(localTpl, itemBuf, 0, lvItemSize);
                    }
                    finally { Marshal.FreeHGlobal(localTpl); }
                    UIntPtr tplWritten;
                    WriteProcessMemory(hProc, remoteMem, itemBuf, new UIntPtr((uint)lvItemSize), out tplWritten);

                    // NEVER send cross-process WM_SETREDRAW(0) to explorer.exe! (If sender crashes, Explorer stops repainting!)
                    // Phase 1 (Collision-Free Staging): Park ONLY icons that actually need to move onto temporary off-screen cells.
                    var stagedIndices = new HashSet<int>();
                    var movedPlanFlags = new bool[plan.Count];
                    Dictionary<string, List<int>> liveMap = null;
                    int stageIdx = 0;
                    for (int i = 0; i < plan.Count; i++)
                    {
                        var p = plan[i];
                        if (Math.Abs(p.Item5 - p.Item3) <= 4 && Math.Abs(p.Item6 - p.Item4) <= 4)
                        {
                            continue; // Already sitting cleanly on its exact target cell
                        }
                        movedPlanFlags[i] = true;
                        int liveIdx = FindLiveIndexFast(lv, hProc, remoteMem, remoteTextPtr, textBufBytes, textBuf, totalCount, p.Item1, p.Item2, stagedIndices, ref liveMap);
                        if (liveIdx < 0) continue;
                        stagedIndices.Add(liveIdx);
                        int stX = 12000 + (stageIdx % 16) * 120;
                        int stY = 12000 + (stageIdx / 16) * 120;
                        stageIdx++;
                        SendMessageSafe(lv, LVM_SETITEMPOSITION, new IntPtr(liveIdx), new IntPtr((stY << 16) | (stX & 0xFFFF)));
                    }

                    // Phase 2: Place ONLY icons that were moved (skip already-in-place icons!) onto exact target grid cells
                    if (stageIdx > 0)
                    {
                        didModifyAnyPosition = true;
                        liveMap = null;
                        var placedIndices = new HashSet<int>();
                        for (int i = 0; i < plan.Count; i++)
                        {
                            if (!movedPlanFlags[i])
                            {
                                moved++;
                                continue;
                            }
                            var p = plan[i];
                            int liveIdx = FindLiveIndexFast(lv, hProc, remoteMem, remoteTextPtr, textBufBytes, textBuf, totalCount, p.Item1, p.Item2, placedIndices, ref liveMap);
                            if (liveIdx < 0) continue;
                            placedIndices.Add(liveIdx);
                            SendMessageSafe(lv, LVM_SETITEMPOSITION, new IntPtr(liveIdx), new IntPtr((p.Item4 << 16) | (p.Item3 & 0xFFFF)));
                            moved++;
                        }

                        // Phase 3: Single fast verification pass (duplicate-label aware!)
                        var after = ReadNativeDesktopIcons();
                        var afterByLabel = new Dictionary<string, List<NativeIconInfo>>(StringComparer.OrdinalIgnoreCase);
                        foreach (var ic in after)
                        {
                            List<NativeIconInfo> grp;
                            if (!afterByLabel.TryGetValue(ic.Label, out grp)) { grp = new List<NativeIconInfo>(); afterByLabel[ic.Label] = grp; }
                            grp.Add(ic);
                        }

                        totalCount = SendMessageSafe(lv, LVM_GETITEMCOUNT, IntPtr.Zero, IntPtr.Zero).ToInt32();
                        var matchedAfterIndices = new HashSet<int>();
                        var unsatisfiedPlans = new List<Tuple<string, int, int, int>>();
                        foreach (var p in plan)
                        {
                            List<NativeIconInfo> grp;
                            if (!afterByLabel.TryGetValue(p.Item1, out grp)) continue;
                            NativeIconInfo hit = null;
                            foreach (var cand in grp)
                            {
                                if (matchedAfterIndices.Contains(cand.Index)) continue;
                                if (Math.Abs(cand.X - p.Item3) <= 4 && Math.Abs(cand.Y - p.Item4) <= 4)
                                {
                                    hit = cand;
                                    break;
                                }
                            }
                            if (hit != null) matchedAfterIndices.Add(hit.Index);
                            else unsatisfiedPlans.Add(Tuple.Create(p.Item1, p.Item2, p.Item3, p.Item4));
                        }

                        if (unsatisfiedPlans.Count > 0)
                        {
                            liveMap = null;
                            foreach (var up in unsatisfiedPlans)
                            {
                                List<NativeIconInfo> grp;
                                if (!afterByLabel.TryGetValue(up.Item1, out grp)) continue;
                                NativeIconInfo strayCand = null;
                                foreach (var cand in grp)
                                {
                                    if (!matchedAfterIndices.Contains(cand.Index)) { strayCand = cand; break; }
                                }
                                if (strayCand == null) continue;
                                matchedAfterIndices.Add(strayCand.Index);

                                int liveIdx = FindLiveIndexFast(lv, hProc, remoteMem, remoteTextPtr, textBufBytes, textBuf, totalCount, up.Item1, strayCand.Index, null, ref liveMap);
                                if (liveIdx < 0) continue;
                                SendMessageSafe(lv, LVM_SETITEMPOSITION, new IntPtr(liveIdx), new IntPtr((up.Item4 << 16) | (up.Item3 & 0xFFFF)));
                            }
                        }
                    }
                    else
                    {
                        moved = plan.Count; // All icons already sitting cleanly on their exact target slots (<5ms!)
                    }

                    // Phase 4: Re-enable Snap-To-Grid NOW, then verify Windows Explorer's re-snap didn't bump ANY icon!
                    if (hadSnap)
                    {
                        SendMessageSafe(lv, LVM_SETEXTENDEDLISTVIEWSTYLE, new IntPtr(LVS_EX_SNAPTOGRID), new IntPtr(LVS_EX_SNAPTOGRID));
                        hadSnap = false; // already restored
                        System.Threading.Thread.Sleep(25);

                        var postSnap = ReadNativeDesktopIcons();
                        var postByLabel = new Dictionary<string, List<NativeIconInfo>>(StringComparer.OrdinalIgnoreCase);
                        foreach (var ic in postSnap)
                        {
                            List<NativeIconInfo> grp;
                            if (!postByLabel.TryGetValue(ic.Label, out grp)) { grp = new List<NativeIconInfo>(); postByLabel[ic.Label] = grp; }
                            grp.Add(ic);
                        }

                        var matchedPost = new HashSet<int>();
                        var missingTargets = new List<Tuple<string, int, int>>();
                        foreach (var p in plan)
                        {
                            List<NativeIconInfo> grp;
                            if (!postByLabel.TryGetValue(p.Item1, out grp)) continue;
                            NativeIconInfo hit = null;
                            foreach (var cand in grp)
                            {
                                if (matchedPost.Contains(cand.Index)) continue;
                                if (Math.Abs(cand.X - p.Item3) <= 6 && Math.Abs(cand.Y - p.Item4) <= 6)
                                {
                                    hit = cand;
                                    break;
                                }
                            }
                            if (hit != null) matchedPost.Add(hit.Index);
                            else missingTargets.Add(Tuple.Create(p.Item1, p.Item3, p.Item4));
                        }

                        var drifted = new List<Tuple<string, int, int, int>>();
                        foreach (var mt in missingTargets)
                        {
                            List<NativeIconInfo> grp;
                            if (!postByLabel.TryGetValue(mt.Item1, out grp)) continue;
                            foreach (var cand in grp)
                            {
                                if (!matchedPost.Contains(cand.Index))
                                {
                                    matchedPost.Add(cand.Index);
                                    drifted.Add(Tuple.Create(mt.Item1, cand.Index, mt.Item2, mt.Item3));
                                    break;
                                }
                            }
                        }

                        if (drifted.Count > 0)
                        {
                            SendMessageSafe(lv, LVM_SETEXTENDEDLISTVIEWSTYLE, new IntPtr(LVS_EX_SNAPTOGRID), IntPtr.Zero);
                            totalCount = SendMessageSafe(lv, LVM_GETITEMCOUNT, IntPtr.Zero, IntPtr.Zero).ToInt32();
                            var dStaged = new HashSet<int>();
                            liveMap = null;
                            for (int d = 0; d < drifted.Count; d++)
                            {
                                var dp = drifted[d];
                                int liveIdx = FindLiveIndexFast(lv, hProc, remoteMem, remoteTextPtr, textBufBytes, textBuf, totalCount, dp.Item1, dp.Item2, dStaged, ref liveMap);
                                if (liveIdx < 0) continue;
                                dStaged.Add(liveIdx);
                                int stX = 12000 + (d % 16) * 120;
                                int stY = 12000 + (d / 16) * 120;
                                SendMessageSafe(lv, LVM_SETITEMPOSITION, new IntPtr(liveIdx), new IntPtr((stY << 16) | (stX & 0xFFFF)));
                            }
                            var dPlaced = new HashSet<int>();
                            liveMap = null;
                            for (int d = 0; d < drifted.Count; d++)
                            {
                                var dp = drifted[d];
                                int liveIdx = FindLiveIndexFast(lv, hProc, remoteMem, remoteTextPtr, textBufBytes, textBuf, totalCount, dp.Item1, dp.Item2, dPlaced, ref liveMap);
                                if (liveIdx < 0) continue;
                                dPlaced.Add(liveIdx);
                                SendMessageSafe(lv, LVM_SETITEMPOSITION, new IntPtr(liveIdx), new IntPtr((dp.Item4 << 16) | (dp.Item3 & 0xFFFF)));
                            }
                            SendMessageSafe(lv, LVM_SETEXTENDEDLISTVIEWSTYLE, new IntPtr(LVS_EX_SNAPTOGRID), new IntPtr(LVS_EX_SNAPTOGRID));
                        }
                    }
                }
                finally
                {
                    VirtualFreeEx(hProc, remoteMem, UIntPtr.Zero, MEM_RELEASE);
                    CloseHandle(hProc);
                }
            }
            finally
            {
                if (hadSnap)
                {
                    SendMessageSafe(lv, LVM_SETEXTENDEDLISTVIEWSTYLE, new IntPtr(LVS_EX_SNAPTOGRID), new IntPtr(LVS_EX_SNAPTOGRID));
                }
                if (didModifyAnyPosition)
                {
                    InvalidateRect(lv, IntPtr.Zero, true);
                }
            }
            return moved;
        }
    }
}
