#nullable enable
using System;
using System.Collections.Generic;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;

namespace DeskPilot
{
    /// <summary>
    /// Source-generated .NET 8 [LibraryImport] bridge to Rust `DeskPilot.NativeScan.dll`:
    /// multi-threaded Win32 `FindFirstFileExW` directory size/timestamp aggregation and local QuickSearch
    /// with zero managed enumeration GC overhead and automatic C# fallback when DLL is absent.
    /// </summary>
    internal static partial class NativeScanInterop
    {
        private const string DllName = "DeskPilot.NativeScan.dll";
        private const uint ExpectedAbiVersion = 0x00010000u;

        [StructLayout(LayoutKind.Sequential)]
        internal struct DpDirStats
        {
            public ulong TotalBytes;
            public ulong FileCount;
            public ulong DirCount;
            public long LatestWriteFileTime;
            public uint Truncated;
            public uint Reserved;
        }

        [LibraryImport(DllName)]
        private static partial uint dp_scan_abi_version();

        [LibraryImport(DllName, StringMarshalling = StringMarshalling.Utf16)]
        private static partial int dp_scan_dir_stats(
            string rootUtf16,
            int maxDepth,
            ulong maxFiles,
            uint timeoutMs,
            out DpDirStats outStats);

        [LibraryImport(DllName)]
        private static unsafe partial int dp_scan_search_local(
            char* rootsMultiUtf16,
            char* queryUtf16,
            byte* categoryUtf8,
            int maxDepth,
            int maxResults,
            uint timeoutMs,
            byte* outUtf8,
            int outCap,
            out int outWritten);

        [LibraryImport(DllName)]
        private static partial int dp_scan_volume_info(
            ushort driveLetter,
            out int outIsNtfs,
            out ulong outTotalBytes,
            out ulong outFreeBytes);

        private static readonly Lazy<bool> _available = new Lazy<bool>(ProbeAvailability);

        public static bool IsAvailable => _available.Value;

        private static bool ProbeAvailability()
        {
            try
            {
                return dp_scan_abi_version() == ExpectedAbiVersion;
            }
            catch
            {
                return false;
            }
        }

        public static bool TryMeasureDirStats(
            string rootDir,
            int maxDepth,
            ulong maxFiles,
            uint timeoutMs,
            out DpDirStats stats)
        {
            stats = default;
            if (!IsAvailable || string.IsNullOrWhiteSpace(rootDir))
                return false;
            try
            {
                return dp_scan_dir_stats(rootDir, maxDepth, maxFiles, timeoutMs, out stats) != 0;
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("NativeScanInterop.TryMeasureDirStats", diagEx);
                return false;
            }
        }

        public static bool TryGetVolumeInfo(char driveLetter, out bool isNtfs, out ulong totalBytes, out ulong freeBytes)
        {
            isNtfs = false;
            totalBytes = 0;
            freeBytes = 0;
            if (!IsAvailable) return false;
            try
            {
                int ntfsFlag;
                if (dp_scan_volume_info((ushort)char.ToUpperInvariant(driveLetter), out ntfsFlag, out totalBytes, out freeBytes) != 0)
                {
                    isNtfs = ntfsFlag != 0;
                    return true;
                }
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("NativeScanInterop.TryGetVolumeInfo", diagEx);
            }
            return false;
        }

        public static bool TrySearchLocal(
            IReadOnlyList<string> roots,
            string query,
            string categoryFilter,
            int maxDepth,
            int maxResults,
            uint timeoutMs,
            out List<QuickSearchResultItem> results)
        {
            results = new List<QuickSearchResultItem>();
            if (!IsAvailable || roots == null || roots.Count == 0 || string.IsNullOrWhiteSpace(query))
                return false;

            try
            {
                var multiSb = new StringBuilder(roots.Count * 64 + 4);
                for (int i = 0; i < roots.Count; i++)
                {
                    string r = roots[i];
                    if (string.IsNullOrWhiteSpace(r)) continue;
                    multiSb.Append(r.Trim());
                    multiSb.Append('\0');
                }
                multiSb.Append('\0');
                char[] rootsBuf = multiSb.ToString().ToCharArray();
                char[] queryBuf = (query.Trim() + "\0").ToCharArray();
                byte[] catBuf = Encoding.UTF8.GetBytes((categoryFilter ?? "all").Trim() + "\0");
                byte[] outBuf = new byte[128 * 1024];

                int written = 0;
                int ok;
                unsafe
                {
                    fixed (char* pRoots = rootsBuf)
                    fixed (char* pQuery = queryBuf)
                    fixed (byte* pCat = catBuf)
                    fixed (byte* pOut = outBuf)
                    {
                        ok = dp_scan_search_local(
                            pRoots,
                            pQuery,
                            pCat,
                            maxDepth,
                            Math.Max(1, Math.Min(200, maxResults)),
                            timeoutMs,
                            pOut,
                            outBuf.Length,
                            out written);
                    }
                }
                if (ok == 0) return false;
                if (written <= 0) return true;

                string tsv = Encoding.UTF8.GetString(outBuf, 0, written);
                string[] lines = tsv.Split('\n', StringSplitOptions.RemoveEmptyEntries);
                for (int i = 0; i < lines.Length; i++)
                {
                    string[] cols = lines[i].Split('\t');
                    if (cols.Length < 6) continue;
                    int.TryParse(cols[0], out int score);
                    bool isFolder = cols[1] == "1";
                    string cat = cols[2];
                    string name = cols[3];
                    string dir = cols[4];
                    string full = cols[5];
                    results.Add(new QuickSearchResultItem
                    {
                        Score = score,
                        IsFolder = isFolder,
                        Category = cat,
                        Name = name,
                        DirectoryPath = dir,
                        FullPath = full,
                        Extension = isFolder ? "" : Path.GetExtension(name),
                        Source = "Local"
                    });
                }
                return true;
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("NativeScanInterop.TrySearchLocal", diagEx);
                return false;
            }
        }
    }
}
