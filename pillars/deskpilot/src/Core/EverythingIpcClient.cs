using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Windows.Interop;

namespace DeskPilot
{
    public sealed class QuickSearchResultItem
    {
        public string Name { get; set; }
        public string DirectoryPath { get; set; }
        public string FullPath { get; set; }
        public string Extension { get; set; }
        public bool IsFolder { get; set; }
        public string Category { get; set; } // "folder" | "app" | "doc" | "media" | "other"
        public string Source { get; set; }   // "Everything" | "Local"
        public int Score { get; set; }
    }

    public sealed class QuickSearchQueryOutcome
    {
        public bool UsedEverything { get; set; }
        public bool EverythingRunning { get; set; }
        public int TotalMatched { get; set; }
        public string Error { get; set; }
        public List<QuickSearchResultItem> Items { get; set; } = new List<QuickSearchResultItem>();
    }

    /// <summary>
    /// Zero-dependency pure Win32 WM_COPYDATA client for Voidtools Everything (1.4 / 1.5a),
    /// with fast local Desktop / Start Menu / Documents / Downloads fallback when Everything is absent.
    /// Zero external SDK DLLs, zero background indexing threads, bounded timeout so UI never blocks.
    /// </summary>
    public static class EverythingIpcClient
    {
        public const int WM_COPYDATA = 0x004A;
        public const int EVERYTHING_IPC_COPYDATAQUERYW = 2;
        public const uint EVERYTHING_IPC_FOLDER = 0x00000001;
        public const uint EVERYTHING_IPC_DRIVE = 0x00000002;
        public const uint EVERYTHING_IPC_MATCHPATH = 0x00000004;

        private const uint SMTO_BLOCK = 0x0001;
        private const uint SMTO_ABORTIFHUNG = 0x0002;
        private static readonly IntPtr HWND_MESSAGE = new IntPtr(-3);

        private static readonly string[] EverythingWndClasses = new[]
        {
            "EVERYTHING_TASKBAR_NOTIFICATION",
            "EVERYTHING_TASKBAR_NOTIFICATION_(1.5a)"
        };

        private static readonly HashSet<string> AppExts = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            ".exe", ".lnk", ".url", ".bat", ".cmd", ".msi", ".appref-ms"
        };

        private static readonly HashSet<string> DocExts = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            ".txt", ".md", ".pdf", ".doc", ".docx", ".xls", ".xlsx", ".ppt", ".pptx", ".csv", ".json", ".xml", ".cs", ".cpp", ".h", ".py", ".js", ".ts", ".ps1"
        };

        private static readonly HashSet<string> MediaExts = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            ".png", ".jpg", ".jpeg", ".webp", ".gif", ".bmp", ".svg", ".mp4", ".mkv", ".mov", ".avi", ".mp3", ".flac", ".wav"
        };

        [StructLayout(LayoutKind.Sequential)]
        public struct COPYDATASTRUCT
        {
            public IntPtr dwData;
            public int cbData;
            public IntPtr lpData;
        }

        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        private static extern IntPtr FindWindowW(string lpClassName, string lpWindowName);

        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        private static extern IntPtr SendMessageTimeoutW(
            IntPtr hWnd,
            uint Msg,
            IntPtr wParam,
            ref COPYDATASTRUCT lParam,
            uint fuFlags,
            uint uTimeout,
            out IntPtr lpdwResult);

        public static IntPtr FindEverythingWindow()
        {
            for (int i = 0; i < EverythingWndClasses.Length; i++)
            {
                IntPtr h = FindWindowW(EverythingWndClasses[i], null);
                if (h != IntPtr.Zero) return h;
            }
            return IntPtr.Zero;
        }

        public static bool IsEverythingRunning()
        {
            return FindEverythingWindow() != IntPtr.Zero;
        }

        /// <summary>
        /// Builds raw binary payload for EVERYTHING_IPC_QUERYW:
        /// [DWORD reply_hwnd][DWORD reply_copydata_message][DWORD search_flags][DWORD offset][DWORD max_results][UTF-16LE query\0].
        /// </summary>
        public static byte[] BuildQueryWBuffer(
            IntPtr replyHwnd,
            uint replyMessageTag,
            string query,
            uint searchFlags,
            uint offset,
            uint maxResults)
        {
            string q = query ?? "";
            byte[] strBytes = Encoding.Unicode.GetBytes(q + "\0");
            byte[] buf = new byte[20 + strBytes.Length];
            uint hwnd32 = unchecked((uint)replyHwnd.ToInt64());
            WriteUInt32(buf, 0, hwnd32);
            WriteUInt32(buf, 4, replyMessageTag);
            WriteUInt32(buf, 8, searchFlags);
            WriteUInt32(buf, 12, offset);
            WriteUInt32(buf, 16, maxResults);
            Buffer.BlockCopy(strBytes, 0, buf, 20, strBytes.Length);
            return buf;
        }

        /// <summary>
        /// Parses raw EVERYTHING_IPC_LISTW response buffer safely with full bounds validation.
        /// Header = 7 * DWORD (28 bytes), followed by numitems * EVERYTHING_IPC_ITEMW (3 * DWORD = 12 bytes each).
        /// </summary>
        public static List<QuickSearchResultItem> ParseListWBuffer(
            IntPtr dataPtr,
            int byteLength,
            int maxItems,
            out int totalMatched)
        {
            totalMatched = 0;
            var results = new List<QuickSearchResultItem>();
            if (dataPtr == IntPtr.Zero || byteLength < 28) return results;

            byte[] raw = new byte[byteLength];
            Marshal.Copy(dataPtr, raw, 0, byteLength);
            return ParseListWBytes(raw, maxItems, out totalMatched);
        }

        public static List<QuickSearchResultItem> ParseListWBytes(
            byte[] raw,
            int maxItems,
            out int totalMatched)
        {
            totalMatched = 0;
            var results = new List<QuickSearchResultItem>();
            if (raw == null || raw.Length < 28) return results;

            totalMatched = (int)Math.Min(int.MaxValue, BitConverter.ToUInt32(raw, 8)); // totitems
            uint numItemsU = BitConverter.ToUInt32(raw, 20); // numitems
            int cap = Math.Max(0, Math.Min(maxItems, (int)Math.Min(500u, numItemsU)));

            int itemsOffset = 28;
            for (int i = 0; i < cap; i++)
            {
                int entryOff = itemsOffset + i * 12;
                if (entryOff + 12 > raw.Length) break;

                uint flags = BitConverter.ToUInt32(raw, entryOff);
                int nameOff = (int)BitConverter.ToUInt32(raw, entryOff + 4);
                int pathOff = (int)BitConverter.ToUInt32(raw, entryOff + 8);

                string name = ReadNullTerminatedUtf16(raw, nameOff);
                string dir = ReadNullTerminatedUtf16(raw, pathOff);
                if (string.IsNullOrEmpty(name) && string.IsNullOrEmpty(dir)) continue;

                bool isFolder = (flags & (EVERYTHING_IPC_FOLDER | EVERYTHING_IPC_DRIVE)) != 0;
                string fullPath = string.IsNullOrEmpty(dir) ? name : Path.Combine(dir, name);
                string ext = isFolder ? "" : Path.GetExtension(name);
                results.Add(new QuickSearchResultItem
                {
                    Name = name,
                    DirectoryPath = dir,
                    FullPath = fullPath,
                    Extension = ext,
                    IsFolder = isFolder,
                    Category = ClassifyCategory(isFolder, ext),
                    Source = "Everything",
                    Score = 1000 - i
                });
            }
            return results;
        }

        public static QuickSearchQueryOutcome Search(
            string query,
            string categoryFilter,
            bool useEverythingIpc,
            bool allowFallbackLocal,
            int maxResults,
            CancellationToken ct)
        {
            string q = (query ?? "").Trim();
            int cap = Math.Max(10, Math.Min(200, maxResults));
            var outcome = new QuickSearchQueryOutcome();

            IntPtr evHwnd = useEverythingIpc ? FindEverythingWindow() : IntPtr.Zero;
            outcome.EverythingRunning = evHwnd != IntPtr.Zero;

            if (string.IsNullOrEmpty(q))
                return outcome;

            if (evHwnd != IntPtr.Zero)
            {
                int fetchLimit = string.IsNullOrEmpty(categoryFilter) || categoryFilter == "all"
                    ? cap
                    : Math.Min(200, cap * 3);
                List<QuickSearchResultItem> evItems = QueryEverythingCore(evHwnd, q, fetchLimit, 350, out int totalMatched, out string err);
                if (string.IsNullOrEmpty(err) && evItems != null)
                {
                    outcome.UsedEverything = true;
                    outcome.TotalMatched = totalMatched;
                    outcome.Items = FilterByCategory(evItems, categoryFilter, cap);
                    return outcome;
                }
                outcome.Error = err;
            }

            if (allowFallbackLocal && !ct.IsCancellationRequested)
            {
                List<QuickSearchResultItem> local = SearchLocalFallback(q, categoryFilter, cap, ct);
                outcome.Items = local;
                outcome.TotalMatched = local.Count;
            }
            return outcome;
        }

        private static List<QuickSearchResultItem> QueryEverythingCore(
            IntPtr everythingHwnd,
            string query,
            int maxResults,
            int timeoutMs,
            out int totalMatched,
            out string error)
        {
            totalMatched = 0;
            error = "";
            List<QuickSearchResultItem> parsed = null;
            int localTotal = 0;
            string localErr = "";

            // Run on an isolated STA message-window thread so UI thread never blocks and zero persistent HWNDs leak
            var done = new ManualResetEventSlim(false);
            var th = new Thread(delegate()
            {
                HwndSource replySource = null;
                IntPtr unmanagedBuf = IntPtr.Zero;
                try
                {
                    const uint replyTag = 0x44505352u; // 'DPSR'
                    var ps = new HwndSourceParameters("DeskPilot.EverythingReply")
                    {
                        WindowStyle = 0,
                        ParentWindow = HWND_MESSAGE,
                        Width = 0,
                        Height = 0
                    };
                    replySource = new HwndSource(ps);
                    replySource.AddHook(delegate(IntPtr hwnd, int msg, IntPtr wParam, IntPtr lParam, ref bool handled)
                    {
                        if (msg == WM_COPYDATA && lParam != IntPtr.Zero)
                        {
                            var cdsReply = Marshal.PtrToStructure<COPYDATASTRUCT>(lParam);
                            if (unchecked((uint)cdsReply.dwData.ToInt64()) == replyTag)
                            {
                                parsed = ParseListWBuffer(cdsReply.lpData, cdsReply.cbData, maxResults, out localTotal);
                                handled = true;
                                return new IntPtr(1);
                            }
                        }
                        return IntPtr.Zero;
                    });

                    byte[] payload = BuildQueryWBuffer(replySource.Handle, replyTag, query, 0u, 0u, (uint)maxResults);
                    unmanagedBuf = Marshal.AllocHGlobal(payload.Length);
                    Marshal.Copy(payload, 0, unmanagedBuf, payload.Length);

                    var cds = new COPYDATASTRUCT
                    {
                        dwData = new IntPtr(EVERYTHING_IPC_COPYDATAQUERYW),
                        cbData = payload.Length,
                        lpData = unmanagedBuf
                    };

                    IntPtr sendRes = SendMessageTimeoutW(
                        everythingHwnd,
                        WM_COPYDATA,
                        replySource.Handle,
                        ref cds,
                        SMTO_BLOCK | SMTO_ABORTIFHUNG,
                        (uint)Math.Max(100, timeoutMs),
                        out _);

                    if (sendRes == IntPtr.Zero && parsed == null)
                        localErr = "Everything IPC 响应超时或被拒绝";
                }
                catch (Exception ex)
                {
                    localErr = ex.Message;
                }
                finally
                {
                    if (unmanagedBuf != IntPtr.Zero) Marshal.FreeHGlobal(unmanagedBuf);
                    if (replySource != null) replySource.Dispose();
                    done.Set();
                }
            });
            th.IsBackground = true;
            th.SetApartmentState(ApartmentState.STA);
            th.Start();

            if (!done.Wait(Math.Max(200, timeoutMs + 250)))
            {
                totalMatched = 0;
                error = "Everything IPC 查询超时";
                return null;
            }
            done.Dispose();

            totalMatched = localTotal;
            error = localErr;
            return parsed;
        }

        public static List<QuickSearchResultItem> SearchLocalFallback(
            string query,
            string categoryFilter,
            int maxResults,
            CancellationToken ct,
            IEnumerable<string> overrideRoots = null)
        {
            string q = (query ?? "").Trim();
            if (string.IsNullOrEmpty(q)) return new List<QuickSearchResultItem>();

            string[] tokens = q.Split(new[] { ' ' }, StringSplitOptions.RemoveEmptyEntries);
            var roots = new List<string>();
            if (overrideRoots != null)
            {
                roots.AddRange(overrideRoots);
            }
            else
            {
                AddIfExists(roots, Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory));
                AddIfExists(roots, Environment.GetFolderPath(Environment.SpecialFolder.CommonDesktopDirectory));
                AddIfExists(roots, Environment.GetFolderPath(Environment.SpecialFolder.StartMenu));
                AddIfExists(roots, Environment.GetFolderPath(Environment.SpecialFolder.CommonStartMenu));
                AddIfExists(roots, Environment.GetFolderPath(Environment.SpecialFolder.MyDocuments));
                string userProf = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
                if (!string.IsNullOrEmpty(userProf))
                    AddIfExists(roots, Path.Combine(userProf, "Downloads"));
            }

            if (roots.Count > 0 && !ct.IsCancellationRequested
                && NativeScanInterop.TrySearchLocal(roots, query, categoryFilter, 2, Math.Max(1, maxResults), 140, out List<QuickSearchResultItem> nativeMatches))
            {
                return nativeMatches;
            }

            var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            var matches = new List<QuickSearchResultItem>();
            long deadlineTicks = Environment.TickCount64 + 140;
            int visited = 0;

            for (int r = 0; r < roots.Count && !ct.IsCancellationRequested; r++)
            {
                ScanDirBounded(roots[r], 0, 2, tokens, categoryFilter, seen, matches, ref visited, deadlineTicks, ct);
                if (Environment.TickCount64 > deadlineTicks || visited > 2500) break;
            }

            return matches
                .OrderByDescending(m => m.Score)
                .ThenBy(m => m.Name.Length)
                .ThenBy(m => m.Name, StringComparer.OrdinalIgnoreCase)
                .Take(Math.Max(1, maxResults))
                .ToList();
        }

        private static void ScanDirBounded(
            string dir,
            int depth,
            int maxDepth,
            string[] tokens,
            string categoryFilter,
            HashSet<string> seen,
            List<QuickSearchResultItem> matches,
            ref int visited,
            long deadlineTicks,
            CancellationToken ct)
        {
            if (string.IsNullOrEmpty(dir) || !Directory.Exists(dir) || ct.IsCancellationRequested) return;
            if (Environment.TickCount64 > deadlineTicks || visited > 2500) return;

            try
            {
                foreach (string file in Directory.EnumerateFiles(dir))
                {
                    if (ct.IsCancellationRequested || (++visited > 2500) || Environment.TickCount64 > deadlineTicks) return;
                    if (!seen.Add(file)) continue;
                    string name = Path.GetFileName(file);
                    if (name.StartsWith(".", StringComparison.Ordinal) || string.Equals(name, "desktop.ini", StringComparison.OrdinalIgnoreCase))
                        continue;

                    string ext = Path.GetExtension(name);
                    string cat = ClassifyCategory(false, ext);
                    if (!MatchesCategory(cat, categoryFilter)) continue;

                    int score = ScoreMatch(name, file, tokens);
                    if (score > 0)
                    {
                        matches.Add(new QuickSearchResultItem
                        {
                            Name = name,
                            DirectoryPath = dir,
                            FullPath = file,
                            Extension = ext,
                            IsFolder = false,
                            Category = cat,
                            Source = "Local",
                            Score = score + (cat == "app" ? 25 : 0)
                        });
                    }
                }

                foreach (string sub in Directory.EnumerateDirectories(dir))
                {
                    if (ct.IsCancellationRequested || (++visited > 2500) || Environment.TickCount64 > deadlineTicks) return;
                    if (!seen.Add(sub)) continue;
                    string name = Path.GetFileName(sub);
                    if (string.IsNullOrEmpty(name) || name.StartsWith(".", StringComparison.Ordinal)) continue;

                    if (MatchesCategory("folder", categoryFilter))
                    {
                        int score = ScoreMatch(name, sub, tokens);
                        if (score > 0)
                        {
                            matches.Add(new QuickSearchResultItem
                            {
                                Name = name,
                                DirectoryPath = dir,
                                FullPath = sub,
                                Extension = "",
                                IsFolder = true,
                                Category = "folder",
                                Source = "Local",
                                Score = score
                            });
                        }
                    }

                    if (depth < maxDepth)
                        ScanDirBounded(sub, depth + 1, maxDepth, tokens, categoryFilter, seen, matches, ref visited, deadlineTicks, ct);
                }
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("EverythingIpcClient.ScanDirBounded", diagEx);
            }
        }

        private static List<QuickSearchResultItem> FilterByCategory(List<QuickSearchResultItem> items, string categoryFilter, int cap)
        {
            if (items == null) return new List<QuickSearchResultItem>();
            string cat = string.IsNullOrEmpty(categoryFilter) ? "all" : categoryFilter.Trim().ToLowerInvariant();
            if (cat == "all") return items.Take(cap).ToList();

            var filtered = new List<QuickSearchResultItem>(Math.Min(cap, items.Count));
            for (int i = 0; i < items.Count && filtered.Count < cap; i++)
            {
                if (MatchesCategory(items[i].Category, cat))
                    filtered.Add(items[i]);
            }
            return filtered;
        }

        private static bool MatchesCategory(string itemCategory, string filter)
        {
            if (string.IsNullOrEmpty(filter) || filter == "all") return true;
            return string.Equals(itemCategory, filter, StringComparison.OrdinalIgnoreCase);
        }

        private static int ScoreMatch(string name, string fullPath, string[] tokens)
        {
            if (tokens == null || tokens.Length == 0) return 0;
            int total = 0;
            for (int i = 0; i < tokens.Length; i++)
            {
                string t = tokens[i];
                int idxName = name.IndexOf(t, StringComparison.OrdinalIgnoreCase);
                if (idxName == 0) total += 120;
                else if (idxName > 0) total += 80;
                else if (fullPath.IndexOf(t, StringComparison.OrdinalIgnoreCase) >= 0) total += 35;
                else return 0;
            }
            if (string.Equals(Path.GetFileNameWithoutExtension(name), tokens[0], StringComparison.OrdinalIgnoreCase))
                total += 60;
            return total;
        }

        public static string ClassifyCategory(bool isFolder, string ext)
        {
            if (isFolder) return "folder";
            if (string.IsNullOrEmpty(ext)) return "other";
            if (AppExts.Contains(ext)) return "app";
            if (DocExts.Contains(ext)) return "doc";
            if (MediaExts.Contains(ext)) return "media";
            return "other";
        }

        private static void AddIfExists(List<string> list, string path)
        {
            if (!string.IsNullOrEmpty(path) && Directory.Exists(path) && !list.Contains(path, StringComparer.OrdinalIgnoreCase))
                list.Add(path);
        }

        private static void WriteUInt32(byte[] buf, int offset, uint value)
        {
            buf[offset] = (byte)(value & 0xFF);
            buf[offset + 1] = (byte)((value >> 8) & 0xFF);
            buf[offset + 2] = (byte)((value >> 16) & 0xFF);
            buf[offset + 3] = (byte)((value >> 24) & 0xFF);
        }

        private static string ReadNullTerminatedUtf16(byte[] raw, int byteOffset)
        {
            if (byteOffset < 0 || byteOffset + 1 >= raw.Length) return "";
            int end = byteOffset;
            while (end + 1 < raw.Length)
            {
                if (raw[end] == 0 && raw[end + 1] == 0) break;
                end += 2;
            }
            if (end <= byteOffset) return "";
            return Encoding.Unicode.GetString(raw, byteOffset, end - byteOffset);
        }
    }
}
