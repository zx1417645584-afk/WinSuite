using System;
using System.Diagnostics;
using System.Runtime.InteropServices;

namespace DeskPilot
{
    public sealed class MemoryLedgerSnapshot
    {
        public long WorkingSetBytes;
        public long PrivateBytes;
        public long CommittedPrivateBytes;
        public long CommittedMappedBytes;
        public long CommittedImageBytes;
        public long ManagedHeapBytes;
        public long BitmapCacheDesktopBytes;
        public long BitmapCacheDockBytes;
        public long BitmapCacheAppsBytes;
        public long BitmapCacheCoversBytes;
        public long BitmapCacheWorkshopBytes;

        public long TotalBitmapCacheBytes
        {
            get
            {
                return BitmapCacheDesktopBytes + BitmapCacheDockBytes + BitmapCacheAppsBytes
                    + BitmapCacheCoversBytes + BitmapCacheWorkshopBytes;
            }
        }
    }

    /// <summary>
    /// On-demand, zero-overhead process memory &amp; module ledger for diagnostics and regression gates.
    /// Never runs timers or background threads.
    /// </summary>
    public static class MemoryLedger
    {
        [StructLayout(LayoutKind.Sequential)]
        private struct MEMORY_BASIC_INFORMATION
        {
            public IntPtr BaseAddress;
            public IntPtr AllocationBase;
            public uint AllocationProtect;
            public ushort PartitionId;
            public IntPtr RegionSize;
            public uint State;
            public uint Protect;
            public uint Type;
        }

        [DllImport("kernel32.dll", CharSet = CharSet.Unicode)]
        private static extern IntPtr GetModuleHandleW(string lpModuleName);

        [DllImport("kernel32.dll")]
        private static extern IntPtr GetCurrentProcess();

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern IntPtr VirtualQueryEx(IntPtr hProcess, IntPtr lpAddress, out MEMORY_BASIC_INFORMATION lpBuffer, IntPtr dwLength);

        private const uint MEM_COMMIT = 0x1000;
        private const uint MEM_PRIVATE = 0x20000;
        private const uint MEM_MAPPED = 0x40000;
        private const uint MEM_IMAGE = 0x1000000;

        public static bool IsModuleLoaded(string dllName)
        {
            if (string.IsNullOrEmpty(dllName)) return false;
            try { return GetModuleHandleW(dllName) != IntPtr.Zero; }
            catch { return false; }
        }

        public static MemoryLedgerSnapshot CaptureSnapshot()
        {
            var snap = new MemoryLedgerSnapshot
            {
                ManagedHeapBytes = GC.GetTotalMemory(false),
                BitmapCacheDesktopBytes = ImageResources.Desktop.Bytes,
                BitmapCacheDockBytes = ImageResources.DockIcons.Bytes,
                BitmapCacheAppsBytes = ImageResources.Apps.Bytes,
                BitmapCacheCoversBytes = ImageResources.Covers.Bytes,
                BitmapCacheWorkshopBytes = ImageResources.WorkshopCovers.Bytes
            };

            try
            {
                using (var proc = Process.GetCurrentProcess())
                {
                    snap.WorkingSetBytes = proc.WorkingSet64;
                    snap.PrivateBytes = proc.PrivateMemorySize64;
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("MemoryLedger.Process", diagEx); }

            try
            {
                IntPtr hProc = GetCurrentProcess();
                int mbiSize = Marshal.SizeOf(typeof(MEMORY_BASIC_INFORMATION));
                ulong addr = 0;
                while (addr < 0x7FFFFFFFFFFFUL)
                {
                    MEMORY_BASIC_INFORMATION mbi;
                    IntPtr r = VirtualQueryEx(hProc, (IntPtr)addr, out mbi, (IntPtr)mbiSize);
                    if (r == IntPtr.Zero) break;
                    long sz = (long)mbi.RegionSize;
                    if (mbi.State == MEM_COMMIT)
                    {
                        if (mbi.Type == MEM_PRIVATE) snap.CommittedPrivateBytes += sz;
                        else if (mbi.Type == MEM_MAPPED) snap.CommittedMappedBytes += sz;
                        else if (mbi.Type == MEM_IMAGE) snap.CommittedImageBytes += sz;
                    }
                    ulong next = (ulong)mbi.BaseAddress + (ulong)sz;
                    if (next <= addr) break;
                    addr = next;
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("MemoryLedger.VirtualQueryEx", diagEx); }

            return snap;
        }

        public static string FormatSummary(MemoryLedgerSnapshot s)
        {
            if (s == null) return "";
            const double mb = 1048576.0;
            return string.Format(
                "WS={0:0.0}MB Priv={1:0.0}MB Commit(Priv={2:0.0} Map={3:0.0} Img={4:0.0}) Managed={5:0.0}MB BmpCache={6:0.0}MB",
                s.WorkingSetBytes / mb,
                s.PrivateBytes / mb,
                s.CommittedPrivateBytes / mb,
                s.CommittedMappedBytes / mb,
                s.CommittedImageBytes / mb,
                s.ManagedHeapBytes / mb,
                s.TotalBitmapCacheBytes / mb);
        }
    }
}
