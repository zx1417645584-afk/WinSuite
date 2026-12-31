using System;
using System.Collections.Concurrent;
using System.IO;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Threading;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Interop;
using System.Windows.Media.Imaging;

namespace DeskPilot
{
    /// <summary>
    /// Ultra-lightweight async icon & 96x96 thumbnail loader.
    /// NEVER loads raw 31MB PNGs into GPU VRAM: decodes directly at DecodePixelWidth=96 on a background thread and freezes the BitmapSource!
    /// </summary>
    public static class IconService
    {
        private static readonly BitmapCache Cache = ImageResources.Desktop;
        // Limit concurrent Shell/COM icon extractions to 3 threads so opening a 200-app list NEVER causes a CPU/disk storm!
        private static readonly SemaphoreSlim ExtractGate = new SemaphoreSlim(3, 3);
        private static readonly object _staLock = new object();
        private static readonly System.Collections.Generic.Queue<Action> _staQueue = new System.Collections.Generic.Queue<Action>();
        private static Thread _staWorker;

        private static Task<T> EnqueueStaWorkerAsync<T>(Func<T> work)
        {
            var tcs = new TaskCompletionSource<T>();
            lock (_staLock)
            {
                if (_staWorker == null)
                {
                    _staWorker = new Thread(StaWorkerLoop);
                    _staWorker.IsBackground = true;
                    _staWorker.Name = "DeskPilot.ShellIconSTA";
                    _staWorker.SetApartmentState(ApartmentState.STA);
                    _staWorker.Start();
                }
                _staQueue.Enqueue(delegate
                {
                    try { tcs.SetResult(work()); }
                    catch (Exception ex) { tcs.SetException(ex); }
                });
                Monitor.Pulse(_staLock);
            }
            return tcs.Task;
        }

        private static T RunOnShellSta<T>(Func<T> work)
        {
            if (Thread.CurrentThread.GetApartmentState() == ApartmentState.STA)
                return work();
            return EnqueueStaWorkerAsync(work).GetAwaiter().GetResult();
        }

        private static void StaWorkerLoop()
        {
            while (true)
            {
                Action job = null;
                lock (_staLock)
                {
                    while (_staQueue.Count == 0)
                        Monitor.Wait(_staLock);
                    job = _staQueue.Dequeue();
                }
                try { if (job != null) job(); } catch (Exception diagEx) { DiagLog.Swallow("IconService.StaWorkerLoop", diagEx); }
            }
        }

        [DllImport("gdi32.dll")]
        private static extern bool DeleteObject(IntPtr hObject);

        [DllImport("user32.dll", SetLastError = true)]
        private static extern bool DestroyIcon(IntPtr hIcon);

        [DllImport("user32.dll")]
        private static extern int GetSystemMetrics(int nIndex);

        [DllImport("user32.dll", SetLastError = true)]
        private static extern IntPtr CreateIconFromResourceEx(
            byte[] presbits,
            uint dwResSize,
            bool fIcon,
            uint dwVer,
            int cxDesired,
            int cyDesired,
            uint flags);

        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        private static extern IntPtr LoadIconW(IntPtr hInstance, IntPtr lpIconName);

        private const int SM_CXSMICON = 49;
        private const int SM_CYSMICON = 50;

        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
        private struct SHFILEINFO
        {
            public IntPtr hIcon;
            public int iIcon;
            public uint dwAttributes;
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 260)]
            public string szDisplayName;
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 80)]
            public string szTypeName;
        }

        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
        private struct SHSTOCKICONINFO
        {
            public uint cbSize;
            public IntPtr hIcon;
            public int iSysImageIndex;
            public int iIcon;
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 260)]
            public string szPath;
        }

        [DllImport("shell32.dll", CharSet = CharSet.Unicode)]
        private static extern IntPtr SHGetFileInfoW(string pszPath, uint dwFileAttributes, ref SHFILEINFO psfi, uint cbFileInfo, uint uFlags);

        [DllImport("shell32.dll", CharSet = CharSet.Unicode)]
        private static extern int SHGetStockIconInfo(uint siid, uint uFlags, ref SHSTOCKICONINFO psii);

        [DllImport("shell32.dll")]
        private static extern int SHGetImageList(int iImageList, ref Guid riid, out IImageList ppv);

        [ComImport]
        [Guid("46EB5926-582E-4017-9FDF-E8998DAA0950")]
        [InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        private interface IImageList
        {
            [PreserveSig] int Add(IntPtr hbmImage, IntPtr hbmMask, ref int pi);
            [PreserveSig] int ReplaceIcon(int i, IntPtr hicon, ref int pi);
            [PreserveSig] int SetOverlayImage(int iImage, int iOverlay);
            [PreserveSig] int Replace(int i, IntPtr hbmImage, IntPtr hbmMask);
            [PreserveSig] int AddMasked(IntPtr hbmImage, int crMask, ref int pi);
            [PreserveSig] int Draw(IntPtr pimldp);
            [PreserveSig] int Remove(int i);
            [PreserveSig] int GetIcon(int i, int flags, out IntPtr picon);
        }

        private const uint SHGFI_ICON = 0x000000100;
        private const uint SHGFI_SYSICONINDEX = 0x000004000;
        private const uint SHGFI_LARGEICON = 0x000000000;
        private const uint SHGSI_ICON = 0x000000100;
        private const uint SHGSI_SYSICONINDEX = 0x000004000;
        private const uint SIID_RECYCLER = 31;
        private const uint SIID_RECYCLERFULL = 32;
        private const int SHIL_EXTRALARGE = 0x2; // 48x48
        private const int SHIL_JUMBO = 0x4;      // 256x256
        private const int ILD_TRANSPARENT = 0x1;

        [DllImport("shell32.dll", CharSet = CharSet.Unicode, PreserveSig = false)]
        private static extern void SHCreateItemFromParsingName(
            string pszPath,
            IntPtr pbc,
            [MarshalAs(UnmanagedType.LPStruct)] Guid riid,
            [MarshalAs(UnmanagedType.Interface)] out IShellItemImageFactory ppv);

        [ComImport]
        [InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        [Guid("bcc18b79-ba16-442f-80c4-8a59c30c463b")]
        private interface IShellItemImageFactory
        {
            [PreserveSig]
            int GetImage([In, MarshalAs(UnmanagedType.Struct)] SIZE size, [In] int flags, [Out] out IntPtr phbm);
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct SIZE
        {
            public int cx;
            public int cy;
        }

        private const int SIIGBF_ICONONLY = 0x00000004;
        private const int SIIGBF_BIGGERSIZEOK = 0x00000001;

        private static BitmapSource ExtractViaShellItemImageFactory(string parsingName, int sizePx)
        {
            IShellItemImageFactory factory = null;
            IntPtr hBitmap = IntPtr.Zero;
            try
            {
                Guid iid = new Guid("bcc18b79-ba16-442f-80c4-8a59c30c463b");
                SHCreateItemFromParsingName(parsingName, IntPtr.Zero, iid, out factory);
                if (factory == null) return null;

                var sz = new SIZE { cx = sizePx, cy = sizePx };
                int hr = factory.GetImage(sz, SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK, out hBitmap);
                if (hr != 0 || hBitmap == IntPtr.Zero) return null;

                BitmapSource bs = Imaging.CreateBitmapSourceFromHBitmap(
                    hBitmap,
                    IntPtr.Zero,
                    Int32Rect.Empty,
                    BitmapSizeOptions.FromEmptyOptions());
                bs.Freeze();
                return bs;
            }
            catch
            {
                return null;
            }
            finally
            {
                if (hBitmap != IntPtr.Zero) DeleteObject(hBitmap);
                if (factory != null) { try { Marshal.ReleaseComObject(factory); } catch (Exception diagEx) { DiagLog.Swallow("IconService.ExtractViaShellItemImageFactory", diagEx); } }
            }
        }

        public static int ComputeTargetIconPixelSize(double displayDip, double dpiScale)
        {
            if (displayDip <= 0 || double.IsNaN(displayDip) || double.IsInfinity(displayDip))
                displayDip = 48.0;
            if (dpiScale <= 0.1 || double.IsNaN(dpiScale) || double.IsInfinity(dpiScale))
                dpiScale = 1.0;
            int px = (int)Math.Round(displayDip * dpiScale * 1.25);
            if (px < 48) return 48;
            if (px > 128) return 128;
            return px;
        }

        private static int ClampIconPixelSize(int targetPx)
        {
            if (targetPx < 32) return 32;
            if (targetPx > 256) return 256;
            return targetPx;
        }

        internal static bool TryGetCachedDockIcon(string path, int targetPx, out BitmapSource cached)
        {
            if (string.IsNullOrEmpty(path)) { cached = null; return false; }
            int px = ClampIconPixelSize(targetPx);
            return ImageResources.DockIcons.TryGetValue("dock" + px + "|" + path, out cached) && cached != null;
        }

        internal static bool TryGetCachedShellClsidIcon(string shellParsingName, int targetPx, out BitmapSource cached)
        {
            if (string.IsNullOrEmpty(shellParsingName)) { cached = null; return false; }
            int px = ClampIconPixelSize(targetPx);
            return ImageResources.DockIcons.TryGetValue("sys" + px + "|" + shellParsingName, out cached) && cached != null;
        }

        internal static bool TryGetCachedRecycleBinIcon(int targetPx, out BitmapSource cached)
        {
            int px = ClampIconPixelSize(targetPx);
            return ImageResources.DockIcons.TryGetValue("dock" + px + "|sys:recycle", out cached) && cached != null;
        }

        public static Task<BitmapSource> GetDockIconAsync(string path)
        {
            return GetDockIconAsync(path, 96);
        }

        public static Task<BitmapSource> GetDockIconAsync(string path, int targetPx)
        {
            int px = ClampIconPixelSize(targetPx);
            return GetIconSizedAsync(path, px, "dock" + px + "|");
        }

        /// <summary>
        /// Lightweight 48x48 throttled app icon loader for the Software Uninstaller list (16x less VRAM & zero ThreadPool storm!).
        /// </summary>
        public static Task<BitmapSource> GetSmallAppIconAsync(string path)
        {
            return GetIconSizedAsync(path, 48, "app48|");
        }

        private static Task<BitmapSource> GetIconSizedAsync(string path, int sizePx, string prefix)
        {
            if (string.IsNullOrEmpty(path)) return Task.FromResult<BitmapSource>(null);
            int clampedPx = ClampIconPixelSize(sizePx);
            string key = prefix + path;
            var cache = prefix == "app48|"
                ? ImageResources.Apps
                : (prefix.StartsWith("dock", StringComparison.Ordinal) ? ImageResources.DockIcons : Cache);
            BitmapSource cached;
            if (cache.TryGetValue(key, out cached)) return Task.FromResult(cached);

            return Task.Run(delegate
            {
                BitmapSource existing;
                if (cache.TryGetValue(key, out existing)) return existing;

                ExtractGate.Wait();
                try
                {
                    if (cache.TryGetValue(key, out existing)) return existing;
                    BitmapSource bmp = null;
                    try
                    {
                        string resolved = path;
                        if (path.EndsWith(".lnk", StringComparison.OrdinalIgnoreCase) && File.Exists(path))
                        {
                            var sc = Win32Desktop.ResolveShortcut(path);
                            if (sc.Exists && !string.IsNullOrEmpty(sc.TargetPath) && File.Exists(sc.TargetPath))
                                resolved = sc.TargetPath;
                        }

                        if (File.Exists(resolved) || Directory.Exists(resolved))
                            bmp = RunOnShellSta(delegate { return ExtractViaShellItemImageFactory(resolved, clampedPx); });

                        if (bmp == null && resolved != path && (File.Exists(path) || Directory.Exists(path)))
                            bmp = RunOnShellSta(delegate { return ExtractViaShellItemImageFactory(path, clampedPx); });

                        if (bmp == null) bmp = RunOnShellSta(delegate { return ExtractHighResShellIcon(resolved, clampedPx); });
                        if (bmp == null && resolved != path) bmp = RunOnShellSta(delegate { return ExtractHighResShellIcon(path, clampedPx); });
                        if (bmp == null && File.Exists(resolved)) bmp = ExtractAssociatedIconBitmap(resolved, Math.Min(clampedPx, 48));
                    }
                    catch { bmp = null; }

                    if (bmp != null) cache[key] = bmp;
                    return bmp;
                }
                finally
                {
                    ExtractGate.Release();
                }
            });
        }

        public static BitmapSource GetRecycleBinIcon(bool forceRefresh = false, int targetPx = 96)
        {
            int px = ClampIconPixelSize(targetPx);
            string key = "dock" + px + "|sys:recycle";
            BitmapSource cached;
            if (!forceRefresh && ImageResources.DockIcons.TryGetValue(key, out cached)) return cached;

            BitmapSource bmp = null;
            try
            {
                bmp = RunOnShellSta(delegate
                {
                    // Native DPI-matched HD Recycle Bin icon via Shell CLSID (reflects live Empty/Full state)!
                    BitmapSource extracted = ExtractViaShellItemImageFactory("shell:::{645FF040-5081-101B-9F08-00AA002F954E}", px);
                    if (extracted == null)
                    {
                        var sii = new SHSTOCKICONINFO();
                        sii.cbSize = (uint)Marshal.SizeOf(typeof(SHSTOCKICONINFO));
                        if (SHGetStockIconInfo(SIID_RECYCLER, SHGSI_SYSICONINDEX | SHGSI_ICON, ref sii) == 0)
                        {
                            try
                            {
                                int fbPx = Math.Min(px, 48);
                                extracted = GetIconFromSystemImageList(sii.iSysImageIndex, fbPx);
                                if (extracted == null && sii.hIcon != IntPtr.Zero)
                                    extracted = HIconToBitmapSource(sii.hIcon, fbPx);
                            }
                            finally
                            {
                                if (sii.hIcon != IntPtr.Zero) DestroyIcon(sii.hIcon);
                            }
                        }
                    }
                    return extracted;
                });
            }
            catch { bmp = null; }

            if (bmp != null) ImageResources.DockIcons[key] = bmp;
            return bmp;
        }

        public static BitmapSource GetShellClsidIcon(string shellParsingName, uint fallbackStockIconId, int sizePx = 96)
        {
            if (string.IsNullOrEmpty(shellParsingName)) return null;
            int px = ClampIconPixelSize(sizePx);
            string key = "sys" + px + "|" + shellParsingName;
            BitmapSource cached;
            if (ImageResources.DockIcons.TryGetValue(key, out cached)) return cached;

            BitmapSource bmp = null;
            try
            {
                bmp = RunOnShellSta(delegate
                {
                    BitmapSource extracted = ExtractViaShellItemImageFactory(shellParsingName, px);
                    if (extracted == null && fallbackStockIconId > 0)
                    {
                        var sii = new SHSTOCKICONINFO();
                        sii.cbSize = (uint)Marshal.SizeOf(typeof(SHSTOCKICONINFO));
                        if (SHGetStockIconInfo(fallbackStockIconId, SHGSI_SYSICONINDEX | SHGSI_ICON, ref sii) == 0)
                        {
                            try
                            {
                                int fbPx = Math.Min(px, 48);
                                extracted = GetIconFromSystemImageList(sii.iSysImageIndex, fbPx);
                                if (extracted == null && sii.hIcon != IntPtr.Zero)
                                    extracted = HIconToBitmapSource(sii.hIcon, fbPx);
                            }
                            finally
                            {
                                if (sii.hIcon != IntPtr.Zero) DestroyIcon(sii.hIcon);
                            }
                        }
                    }
                    return extracted;
                });
            }
            catch { bmp = null; }

            if (bmp != null) ImageResources.DockIcons[key] = bmp;
            return bmp;
        }

        private static BitmapSource ExtractHighResShellIcon(string path, int targetPx = 96)
        {
            if (string.IsNullOrEmpty(path) || (!File.Exists(path) && !Directory.Exists(path))) return null;
            int px = ClampIconPixelSize(targetPx);
            var shfi = new SHFILEINFO();
            IntPtr res = SHGetFileInfoW(path, 0, ref shfi, (uint)Marshal.SizeOf(shfi), SHGFI_SYSICONINDEX | SHGFI_ICON | SHGFI_LARGEICON);
            BitmapSource bmp = null;
            try
            {
                if (res != IntPtr.Zero)
                {
                    bmp = GetIconFromSystemImageList(shfi.iIcon, px);
                    if (bmp == null && shfi.hIcon != IntPtr.Zero)
                    {
                        bmp = HIconToBitmapSource(shfi.hIcon, Math.Min(px, 64));
                    }
                }
            }
            finally
            {
                if (shfi.hIcon != IntPtr.Zero) DestroyIcon(shfi.hIcon);
            }
            return bmp;
        }

        private static BitmapSource GetIconFromSystemImageList(int iconIndex, int targetPx)
        {
            // Try 48x48 EXTRALARGE first (always crisp & never has tiny 32px icon padded inside 256x256 JUMBO box!)
            Guid iid = new Guid("46EB5926-582E-4017-9FDF-E8998DAA0950");
            IImageList imgList;
            if (SHGetImageList(SHIL_EXTRALARGE, ref iid, out imgList) == 0 && imgList != null)
            {
                IntPtr hIcon = IntPtr.Zero;
                try
                {
                    if (imgList.GetIcon(iconIndex, ILD_TRANSPARENT, out hIcon) == 0 && hIcon != IntPtr.Zero)
                    {
                        return HIconToBitmapSource(hIcon, targetPx);
                    }
                }
                finally
                {
                    if (hIcon != IntPtr.Zero) DestroyIcon(hIcon);
                    Marshal.ReleaseComObject(imgList);
                }
            }
            return null;
        }

        private static BitmapSource HIconToBitmapSource(IntPtr hIcon, int sizePx)
        {
            if (hIcon == IntPtr.Zero) return null;
            try
            {
                BitmapSource bs = Imaging.CreateBitmapSourceFromHIcon(
                    hIcon,
                    Int32Rect.Empty,
                    BitmapSizeOptions.FromWidthAndHeight(sizePx, sizePx));
                bs.Freeze();
                return bs;
            }
            catch
            {
                return null;
            }
        }

        public static BitmapSource TryGetCached(DesktopItem item)
        {
            string key = MakeKey(item);
            BitmapSource cached;
            if (Cache.TryGetValue(key, out cached)) return cached;
            return null;
        }

        public static Task<BitmapSource> GetVisualAsync(DesktopItem item)
        {
            string key = MakeKey(item);
            BitmapSource cached;
            if (Cache.TryGetValue(key, out cached))
            {
                return Task.FromResult(cached);
            }

            return Task.Run(delegate
            {
                BitmapSource bmp = null;
                try
                {
                    if (item.HasThumbnail && File.Exists(item.FullPath))
                    {
                        bmp = LoadDownscaledThumbnail(item.FullPath, 96);
                    }
                    else if (item.Kind != "directory")
                    {
                        string src = item.FullPath;
                        if (item.Extension == ".lnk" && !string.IsNullOrEmpty(item.ShortcutTarget) && item.ShortcutExists && File.Exists(item.ShortcutTarget))
                        {
                            src = item.ShortcutTarget;
                        }
                        bmp = ExtractAssociatedIconBitmap(src);
                    }
                }
                catch
                {
                    bmp = null;
                }

                if (bmp != null)
                {
                    Cache[key] = bmp;
                }
                return bmp;
            });
        }

        private static string MakeKey(DesktopItem item)
        {
            return item.FullPath.ToLowerInvariant() + "|" + item.ModifiedAt.Ticks;
        }

        private static BitmapSource LoadDownscaledThumbnail(string filePath, int decodeWidth)
        {
            using (var fs = new FileStream(filePath, FileMode.Open, FileAccess.Read, FileShare.ReadWrite))
            {
                var bi = new BitmapImage();
                bi.BeginInit();
                bi.DecodePixelWidth = decodeWidth;
                bi.CacheOption = BitmapCacheOption.OnLoad;
                bi.CreateOptions = BitmapCreateOptions.IgnoreColorProfile;
                bi.StreamSource = fs;
                bi.EndInit();
                bi.Freeze();
                return bi;
            }
        }

        private static readonly ConcurrentDictionary<int, BitmapSource> BrandIconCache = new ConcurrentDictionary<int, BitmapSource>();

        /// <summary>
        /// Loads the crisp embedded minimalist geek DeskPilot brand icon frame closest to preferredSize (16..256px).
        /// </summary>
        public static BitmapSource GetDeskPilotBrandIcon(int preferredSize)
        {
            BitmapSource cached;
            if (BrandIconCache.TryGetValue(preferredSize, out cached)) return cached;

            try
            {
                var asm = Assembly.GetExecutingAssembly();
                using (Stream s = asm.GetManifestResourceStream("deskpilot.ico"))
                {
                    if (s != null)
                    {
                        var decoder = new IconBitmapDecoder(s, BitmapCreateOptions.PreservePixelFormat, BitmapCacheOption.OnLoad);
                        BitmapFrame best = null;
                        int bestScore = int.MaxValue;
                        foreach (var frame in decoder.Frames)
                        {
                            int w = frame.PixelWidth;
                            int diff = Math.Abs(w - preferredSize);
                            // Prefer equal or slightly larger frame over upscaling a smaller frame
                            int score = (w >= preferredSize) ? diff : (diff + 1000);
                            if (score < bestScore)
                            {
                                bestScore = score;
                                best = frame;
                            }
                        }
                        if (best != null)
                        {
                            if (best.CanFreeze) best.Freeze();
                            BrandIconCache[preferredSize] = best;
                            return best;
                        }
                    }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("IconService.GetDeskPilotBrandIcon", diagEx); }
            return null;
        }

        /// <summary>
        /// Loads the exact DPI-matched native Win32 HICON from embedded multi-res deskpilot.ico (ZERO System.Drawing/WinForms!).
        /// Caller owns the returned HICON when ownsIcon == true and must release via DestroyIcon.
        /// </summary>
        public static IntPtr GetDeskPilotTrayHIcon(out bool ownsIcon)
        {
            ownsIcon = false;
            try
            {
                int targetW = Math.Max(16, GetSystemMetrics(SM_CXSMICON));
                int targetH = Math.Max(16, GetSystemMetrics(SM_CYSMICON));
                var asm = Assembly.GetExecutingAssembly();
                using (Stream s = asm.GetManifestResourceStream("deskpilot.ico"))
                {
                    if (s != null && s.Length > 22)
                    {
                        byte[] ico = new byte[s.Length];
                        int read = 0;
                        while (read < ico.Length)
                        {
                            int n = s.Read(ico, read, ico.Length - read);
                            if (n <= 0) break;
                            read += n;
                        }
                        if (read >= 22)
                        {
                            int count = BitConverter.ToUInt16(ico, 4);
                            int bestIdx = -1;
                            int bestScore = int.MaxValue;
                            for (int i = 0; i < count; i++)
                            {
                                int entOff = 6 + i * 16;
                                if (entOff + 16 > read) break;
                                int w = ico[entOff] == 0 ? 256 : ico[entOff];
                                int diff = Math.Abs(w - targetW);
                                int score = (w >= targetW) ? diff : (diff + 1000);
                                if (score < bestScore)
                                {
                                    bestScore = score;
                                    bestIdx = i;
                                }
                            }
                            if (bestIdx >= 0)
                            {
                                int entOff = 6 + bestIdx * 16;
                                int bytesInRes = BitConverter.ToInt32(ico, entOff + 8);
                                int imageOff = BitConverter.ToInt32(ico, entOff + 12);
                                if (bytesInRes > 0 && imageOff > 0 && imageOff + bytesInRes <= read)
                                {
                                    byte[] frameBytes = new byte[bytesInRes];
                                    Buffer.BlockCopy(ico, imageOff, frameBytes, 0, bytesInRes);
                                    IntPtr hIcon = CreateIconFromResourceEx(frameBytes, (uint)bytesInRes, true, 0x00030000u, targetW, targetH, 0u);
                                    if (hIcon != IntPtr.Zero)
                                    {
                                        ownsIcon = true;
                                        return hIcon;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("IconService.GetDeskPilotTrayHIcon", diagEx); }

            return LoadIconW(IntPtr.Zero, (IntPtr)32512 /* IDI_APPLICATION */);
        }

        public sealed class NativeShellEntryInfo
        {
            public string Id;
            public string Label;
            public string ShellPath;
            public uint FallbackStockIconId;
            public string LaunchTarget;
            public string LaunchArgs;
            public bool IsRecycleBin;
        }

        public static System.Collections.Generic.List<NativeShellEntryInfo> GetNativeSystemShellEntries()
        {
            string userName = string.IsNullOrWhiteSpace(Environment.UserName) ? "用户文件夹" : Environment.UserName;
            string userProfile = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
            return new System.Collections.Generic.List<NativeShellEntryInfo>
            {
                new NativeShellEntryInfo
                {
                    Id = "thispc",
                    Label = "此电脑",
                    ShellPath = "shell:::{20D04FE0-3AEA-1069-A2D8-08002B30309D}",
                    FallbackStockIconId = 94,
                    LaunchTarget = "explorer.exe",
                    LaunchArgs = "shell:MyComputerFolder"
                },
                new NativeShellEntryInfo
                {
                    Id = "user",
                    Label = userName,
                    ShellPath = "shell:::{59031a47-3f72-44a7-89c5-5595fe6b30ee}",
                    FallbackStockIconId = 123,
                    LaunchTarget = "explorer.exe",
                    LaunchArgs = "\"" + userProfile + "\""
                },
                new NativeShellEntryInfo
                {
                    Id = "recycle",
                    Label = "回收站",
                    ShellPath = "shell:::{645FF040-5081-101B-9F08-00AA002F954E}",
                    FallbackStockIconId = 31,
                    LaunchTarget = "explorer.exe",
                    LaunchArgs = "shell:RecycleBinFolder",
                    IsRecycleBin = true
                },
                new NativeShellEntryInfo
                {
                    Id = "control",
                    Label = "控制面板",
                    ShellPath = "shell:::{5399E694-6CE5-4D6C-8FCE-1D8870FDCBA0}",
                    FallbackStockIconId = 106,
                    LaunchTarget = "control.exe",
                    LaunchArgs = ""
                },
                new NativeShellEntryInfo
                {
                    Id = "network",
                    Label = "网络",
                    ShellPath = "shell:::{F02C1A0D-BE21-4350-88B0-7367FC96EF3C}",
                    FallbackStockIconId = 17,
                    LaunchTarget = "explorer.exe",
                    LaunchArgs = "shell:NetworkPlacesFolder"
                }
            };
        }

        public static Task<BitmapSource> GetNativeShellEntryIconAsync(NativeShellEntryInfo entry)
        {
            return GetNativeShellEntryIconAsync(entry, 64);
        }

        public static Task<BitmapSource> GetNativeShellEntryIconAsync(NativeShellEntryInfo entry, int targetPx)
        {
            if (entry == null) return Task.FromResult<BitmapSource>(null);
            int px = ClampIconPixelSize(targetPx);
            BitmapSource cached;
            if (!entry.IsRecycleBin && TryGetCachedShellClsidIcon(entry.ShellPath, px, out cached))
                return Task.FromResult(cached);
            if (entry.IsRecycleBin && TryGetCachedRecycleBinIcon(px, out cached))
                return Task.FromResult(cached);

            return EnqueueStaWorkerAsync(delegate
            {
                return entry.IsRecycleBin
                    ? GetRecycleBinIcon(false, px)
                    : GetShellClsidIcon(entry.ShellPath, entry.FallbackStockIconId, px);
            });
        }

        private static BitmapSource ExtractAssociatedIconBitmap(string filePath, int targetPx = 48)
        {
            if (string.IsNullOrEmpty(filePath) || !File.Exists(filePath)) return null;
            int px = Math.Max(16, Math.Min(128, targetPx));
            var shfi = new SHFILEINFO();
            IntPtr res = SHGetFileInfoW(filePath, 0, ref shfi, (uint)Marshal.SizeOf(shfi), SHGFI_ICON | SHGFI_LARGEICON);
            if (res == IntPtr.Zero || shfi.hIcon == IntPtr.Zero) return null;
            try
            {
                return HIconToBitmapSource(shfi.hIcon, px);
            }
            finally
            {
                DestroyIcon(shfi.hIcon);
            }
        }
    }
}
