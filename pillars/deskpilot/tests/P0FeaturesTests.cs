using System;
using System.Collections.Generic;
using System.IO;
using System.Text;
using System.Threading;
using System.Windows.Media;
using System.Windows.Media.Imaging;

namespace DeskPilot
{
    internal static partial class PerformanceTests
    {
        private static byte[] MakeTestPng(int w, int h, Color fill)
        {
            byte[] pixels = new byte[w * h * 4];
            for (int i = 0; i < pixels.Length; i += 4)
            {
                pixels[i] = fill.B;
                pixels[i + 1] = fill.G;
                pixels[i + 2] = fill.R;
                pixels[i + 3] = 255;
            }
            var bmp = BitmapSource.Create(w, h, 96, 96, PixelFormats.Bgra32, null, pixels, w * 4);
            bmp.Freeze();
            var enc = new PngBitmapEncoder();
            enc.Frames.Add(BitmapFrame.Create(bmp));
            using var ms = new MemoryStream();
            enc.Save(ms);
            return ms.ToArray();
        }

        private static void TestP0Productivity()
        {
            // 1. Hotkey parser for Alt+V and Alt+D
            uint m1, k1, m2, k2;
            Check(Program.TryParseTranslateHotkey("Alt+V", out m1, out k1) && m1 == 0x0001 && k1 == 'V',
                "Hotkey parser resolves Alt+V cleanly for Clipboard History");
            Check(Program.TryParseTranslateHotkey("Alt+D", out m2, out k2) && m2 == 0x0001 && k2 == 'D',
                "Hotkey parser resolves Alt+D cleanly for Quick Search");

            // 2. Sensitive credential filter
            Check(ClipboardHistoryService.IsSensitiveText("sk-proj-1234567890abcdefghijklmnop"),
                "ClipboardHistoryService filters sk- API keys");
            Check(ClipboardHistoryService.IsSensitiveText("ghp_1234567890abcdefghijklmnopqrstuv"),
                "ClipboardHistoryService filters GitHub PAT tokens");
            Check(ClipboardHistoryService.IsSensitiveText("password=MySuperSecretValue123!"),
                "ClipboardHistoryService filters password= credential pairs");
            Check(ClipboardHistoryService.IsSensitiveText("-----BEGIN RSA PRIVATE KEY-----\nMIIE..."),
                "ClipboardHistoryService filters PEM private keys");
            Check(!ClipboardHistoryService.IsSensitiveText("DeskPilot 桌面整理项目规划笔记 https://example.com"),
                "ClipboardHistoryService allows normal text & URLs");

            // 3. ClipboardHistoryService LRU budget, DPAPI persistence & TrimHidden
            DirectoryInfo sandbox = Directory.CreateDirectory(Path.Combine(Path.GetTempPath(), "DeskPilot_P0Test_" + Guid.NewGuid().ToString("N")));
            try
            {
                string dataDir = Path.Combine(sandbox.FullName, "data");
                var cbSvc = new ClipboardHistoryService();
                var cfg = new ClipboardHistoryConfig
                {
                    Enabled = true,
                    MaxItems = 20,
                    MaxImageMemoryMb = 2, // 2 MiB image cap
                    FilterSensitive = true,
                    PersistHistory = true
                };
                cbSvc.Configure(cfg, dataDir);

                Check(cbSvc.TryAddText("Hello DeskPilot Clip 1", "notepad"), "ClipboardHistoryService records normal text");
                Check(!cbSvc.TryAddText("api_key=sk-1234567890abcdefghijklmnop", "notepad"), "ClipboardHistoryService skips sensitive text");
                Check(cbSvc.TryAddFiles(new[] { Path.Combine(sandbox.FullName, "demo.txt") }, "explorer"),
                    "ClipboardHistoryService records file drop entries");

                // Add small valid PNG and verify thumbnail decode + TrimHidden
                byte[] smallPng = MakeTestPng(96, 64, Color.FromRgb(45, 130, 240));
                Check(cbSvc.TryAddImageBytes(smallPng, 96, 64, "mspaint"), "ClipboardHistoryService records PNG image");
                var snap0 = cbSvc.GetSnapshot("image");
                Check(snap0.Count == 1, "Image filter returns 1 image entry");
                var thumb = cbSvc.GetOrDecodeThumbnail(snap0[0], 64);
                Check(thumb != null && cbSvc.ThumbnailCacheBytes > 0, "GetOrDecodeThumbnail caches frozen thumbnail");
                ImageResources.TrimHidden();
                Check(cbSvc.ThumbnailCacheBytes == 0, "ImageResources.TrimHidden clears clipboard thumbnail cache to 0 B");

                // Verify LRU eviction on oversized total image bytes (> 2 MiB)
                byte[] bigChunk = new byte[1200 * 1024]; // 1.2 MB synthetic payload
                new Random(42).NextBytes(bigChunk);
                cbSvc.TryAddImageBytes(bigChunk, 800, 600, "test1");
                byte[] bigChunk2 = new byte[1200 * 1024];
                new Random(99).NextBytes(bigChunk2);
                cbSvc.TryAddImageBytes(bigChunk2, 800, 600, "test2");
                Check(cbSvc.TotalImageBytes <= (2L << 20),
                    "ClipboardHistoryService enforces strict <= 2 MiB image LRU budget (" + FormatUtil.FormatBytes(cbSvc.TotalImageBytes) + ")");

                // Pinning + DPAPI persistence round-trip (zero plaintext on disk)
                var textEntry = cbSvc.GetSnapshot("text")[0];
                cbSvc.TogglePin(textEntry.Id);
                cbSvc.SavePersistedToDisk();
                string datPath = Path.Combine(dataDir, "clipboard-history.dat");
                Check(File.Exists(datPath), "ClipboardHistoryService persists DPAPI-protected clipboard-history.dat");
                string rawTextOnDisk = Encoding.UTF8.GetString(File.ReadAllBytes(datPath));
                Check(!rawTextOnDisk.Contains("Hello DeskPilot Clip 1"),
                    "Persisted clipboard-history.dat contains zero plaintext content (DPAPI encrypted)");

                var cbSvcReloaded = new ClipboardHistoryService();
                cbSvcReloaded.Configure(cfg, dataDir);
                var reloadedSnap = cbSvcReloaded.GetSnapshot("pinned");
                Check(reloadedSnap.Count == 1 && reloadedSnap[0].TextContent == "Hello DeskPilot Clip 1",
                    "ClipboardHistoryService reloads DPAPI-protected pinned history cleanly");

                // Single-pass O(1) BuildTextPreview speed & whitespace collapsing on 200 KB payload
                string hugePayload = "   Hello   \r\n\t  DeskPilot   " + new string('A', 200_000);
                var swPreview = System.Diagnostics.Stopwatch.StartNew();
                string fastPreview = ClipboardHistoryService.BuildTextPreview(hugePayload);
                swPreview.Stop();
                Check(fastPreview.StartsWith("Hello DeskPilot A", StringComparison.Ordinal)
                    && fastPreview.EndsWith("…", StringComparison.Ordinal)
                    && fastPreview.Length == 141
                    && swPreview.ElapsedMilliseconds < 50,
                    "BuildTextPreview collapses 200 KB text in O(1) (" + swPreview.ElapsedMilliseconds + "ms)");

                // 4. EverythingIpcClient binary query & response parsing + local fallback
                byte[] qBuf = EverythingIpcClient.BuildQueryWBuffer(new IntPtr(0x1234), 0x44505352u, "DeskPilot.csproj", 0, 0, 50);
                Check(qBuf.Length == 20 + ("DeskPilot.csproj\0".Length * 2)
                    && BitConverter.ToUInt32(qBuf, 0) == 0x1234u
                    && BitConverter.ToUInt32(qBuf, 4) == 0x44505352u
                    && BitConverter.ToUInt32(qBuf, 16) == 50u,
                    "EverythingIpcClient.BuildQueryWBuffer serializes valid EVERYTHING_IPC_QUERYW header + UTF-16LE query");

                // Build synthetic EVERYTHING_IPC_LISTW response with 1 folder + 1 file (Unicode CJK)
                byte[] name0 = Encoding.Unicode.GetBytes("桌面自动整理项目\0");
                byte[] dir0 = Encoding.Unicode.GetBytes("D:\\Users\\Demo\0");
                byte[] name1 = Encoding.Unicode.GetBytes("测试文档.pdf\0");
                byte[] dir1 = Encoding.Unicode.GetBytes("D:\\Users\\Demo\\Docs\0");
                int headerBytes = 28 + 2 * 12; // 7 DWORDs + 2 items * 3 DWORDs
                int offN0 = headerBytes;
                int offD0 = offN0 + name0.Length;
                int offN1 = offD0 + dir0.Length;
                int offD1 = offN1 + name1.Length;
                byte[] listBuf = new byte[offD1 + dir1.Length];
                BitConverter.GetBytes(1u).CopyTo(listBuf, 0);  // totfolders
                BitConverter.GetBytes(1u).CopyTo(listBuf, 4);  // totfiles
                BitConverter.GetBytes(2u).CopyTo(listBuf, 8);  // totitems
                BitConverter.GetBytes(1u).CopyTo(listBuf, 12); // numfolders
                BitConverter.GetBytes(1u).CopyTo(listBuf, 16); // numfiles
                BitConverter.GetBytes(2u).CopyTo(listBuf, 20); // numitems
                BitConverter.GetBytes(0u).CopyTo(listBuf, 24); // offset
                // Item 0 (folder)
                BitConverter.GetBytes(EverythingIpcClient.EVERYTHING_IPC_FOLDER).CopyTo(listBuf, 28);
                BitConverter.GetBytes((uint)offN0).CopyTo(listBuf, 32);
                BitConverter.GetBytes((uint)offD0).CopyTo(listBuf, 36);
                // Item 1 (file)
                BitConverter.GetBytes(0u).CopyTo(listBuf, 40);
                BitConverter.GetBytes((uint)offN1).CopyTo(listBuf, 44);
                BitConverter.GetBytes((uint)offD1).CopyTo(listBuf, 48);
                Buffer.BlockCopy(name0, 0, listBuf, offN0, name0.Length);
                Buffer.BlockCopy(dir0, 0, listBuf, offD0, dir0.Length);
                Buffer.BlockCopy(name1, 0, listBuf, offN1, name1.Length);
                Buffer.BlockCopy(dir1, 0, listBuf, offD1, dir1.Length);

                int totMatched;
                var parsedList = EverythingIpcClient.ParseListWBytes(listBuf, 50, out totMatched);
                Check(totMatched == 2 && parsedList.Count == 2
                    && parsedList[0].IsFolder && parsedList[0].Name == "桌面自动整理项目"
                    && !parsedList[1].IsFolder && parsedList[1].Name == "测试文档.pdf" && parsedList[1].Category == "doc",
                    "EverythingIpcClient.ParseListWBytes parses Unicode folders & files with accurate categories");

                // Truncated buffer bounds safety
                int truncTot;
                var truncList = EverythingIpcClient.ParseListWBytes(new byte[12], 50, out truncTot);
                Check(truncList.Count == 0, "EverythingIpcClient.ParseListWBytes safely rejects truncated buffers");

                // Local fallback search in isolated directory
                string searchRoot = Path.Combine(sandbox.FullName, "SearchRoot");
                string subFolder = Path.Combine(searchRoot, "AlphaProj");
                Directory.CreateDirectory(subFolder);
                File.WriteAllText(Path.Combine(subFolder, "AlphaNotes.md"), "note");
                File.WriteAllText(Path.Combine(searchRoot, "AlphaTool.exe"), "mz");
                var localRes = EverythingIpcClient.SearchLocalFallback("Alpha", "all", 20, CancellationToken.None, new[] { searchRoot });
                Check(localRes.Count == 3, "EverythingIpcClient.SearchLocalFallback finds folder, app & doc matches cleanly (count=" + localRes.Count + ")");
                var docOnly = EverythingIpcClient.SearchLocalFallback("Alpha", "doc", 20, CancellationToken.None, new[] { searchRoot });
                Check(docOnly.Count == 1 && docOnly[0].Name == "AlphaNotes.md",
                    "EverythingIpcClient.SearchLocalFallback category filter isolates doc matches cleanly");

                // DesktopQuickHideService mouse-drift guard: unregister Raw Input whenever desktop is covered
                using (var qhSvc = new DesktopQuickHideService(System.Windows.Threading.Dispatcher.CurrentDispatcher, null))
                {
                    qhSvc.ApplyConfig(new DesktopQuickHideConfig { Enabled = true, DoubleClickDesktopToToggle = true, AutoHideIdleEnabled = false });
                    Check(qhSvc.IsMouseHookRunningForTest, "DesktopQuickHideService activates Raw Input while desktop is visible");
                    qhSvc.SetDesktopCovered(true);
                    Check(!qhSvc.IsMouseHookRunningForTest, "DesktopQuickHideService unregisters Raw Input completely when desktop is covered (0Hz mouse overhead)");
                    qhSvc.SetDesktopCovered(false);
                    Check(qhSvc.IsMouseHookRunningForTest, "DesktopQuickHideService restores Raw Input cleanly when desktop becomes visible again");
                }
            }
            finally
            {
                try { sandbox.Delete(true); } catch { }
            }
        }
    }
}
