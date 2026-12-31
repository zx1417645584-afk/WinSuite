using System;
using System.Collections.Generic;
using System.Collections.Specialized;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using System.Text.RegularExpressions;
using System.Threading;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Media;
using System.Windows.Media.Imaging;

namespace DeskPilot
{
    public enum ClipboardEntryKind
    {
        Text = 0,
        Image = 1,
        Files = 2
    }

    public sealed class ClipboardHistoryEntry
    {
        public string Id { get; set; }
        public ClipboardEntryKind Kind { get; set; }
        public string TextContent { get; set; }
        public string[] FilePaths { get; set; }
        public byte[] ImagePngBytes { get; set; }
        public int ImageWidth { get; set; }
        public int ImageHeight { get; set; }
        public string PreviewText { get; set; }
        public string SourceApp { get; set; }
        public string ContentHash { get; set; }
        public DateTime CapturedAtUtc { get; set; }
        public bool IsPinned { get; set; }
        public long EstimatedBytes { get; set; }
        internal WeakReference<BitmapSource> FastImageCache { get; set; }
    }

    /// <summary>
    /// Event-driven clipboard history service:
    /// - Zero polling timers (0.000% idle CPU via AddClipboardFormatListener / WM_CLIPBOARDUPDATE)
    /// - Strict LRU memory budget for compressed image payloads + bounded thumbnail BitmapCache
    /// - Automatic credential/secret filtering & Windows clipboard exclusion format honoring
    /// - DPAPI-encrypted (CurrentUser) persistence for non-sensitive text/file history
    /// - Pure WPF WIC imaging (zero System.Windows.Forms, zero gdiplus.dll)
    /// </summary>
    public sealed class ClipboardHistoryService
    {
        private static readonly byte[] DpapiEntropy = Encoding.UTF8.GetBytes("DeskPilot.ClipboardHistory.v1");

        private static readonly Regex[] SensitivePatterns = new[]
        {
            new Regex(@"-----BEGIN\s+[A-Z0-9\s]*PRIVATE KEY-----", RegexOptions.Compiled | RegexOptions.CultureInvariant),
            new Regex(@"\b(sk-[A-Za-z0-9_-]{18,}|ghp_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|AKIA[0-9A-Z]{16}|AIza[0-9A-Za-z_-]{30,}|xox[baprs]-[A-Za-z0-9-]{10,})\b", RegexOptions.Compiled | RegexOptions.CultureInvariant),
            new Regex(@"\bBearer\s+[A-Za-z0-9._\-+/=]{20,}", RegexOptions.Compiled | RegexOptions.IgnoreCase | RegexOptions.CultureInvariant),
            new Regex(@"\beyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\b", RegexOptions.Compiled | RegexOptions.CultureInvariant),
            new Regex(@"(?i)\b(password|passwd|pwd|secret|api[_-]?key|access[_-]?token|private[_-]?key|client[_-]?secret)\b\s*[:=]\s*[^\s""']{4,}", RegexOptions.Compiled | RegexOptions.CultureInvariant)
        };

        [StructLayout(LayoutKind.Sequential)]
        private struct INPUT
        {
            public uint Type;
            public INPUTUNION Data;
        }

        [StructLayout(LayoutKind.Explicit)]
        private struct INPUTUNION
        {
            [FieldOffset(0)] public KEYBDINPUT Keyboard;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct KEYBDINPUT
        {
            public ushort wVk;
            public ushort wScan;
            public uint dwFlags;
            public uint time;
            public IntPtr dwExtraInfo;
        }

        [DllImport("user32.dll")]
        private static extern IntPtr GetForegroundWindow();

        [DllImport("user32.dll")]
        private static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);

        [DllImport("user32.dll")]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static extern bool SetForegroundWindow(IntPtr hWnd);

        [DllImport("user32.dll")]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static extern bool IsWindow(IntPtr hWnd);

        [DllImport("user32.dll", SetLastError = true)]
        private static extern uint SendInput(uint nInputs, INPUT[] pInputs, int cbSize);

        [DllImport("user32.dll")]
        private static extern uint GetClipboardSequenceNumber();

        [DllImport("user32.dll")]
        private static extern short GetAsyncKeyState(int vKey);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern IntPtr OpenProcess(uint dwDesiredAccess, bool bInheritHandle, uint dwProcessId);

        [DllImport("kernel32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static extern bool CloseHandle(IntPtr hObject);

        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static extern bool QueryFullProcessImageNameW(IntPtr hProcess, uint dwFlags, StringBuilder lpExeName, ref uint lpdwSize);

        private const uint PROCESS_QUERY_LIMITED_INFORMATION = 0x1000;
        private const uint INPUT_KEYBOARD = 1;
        private const uint KEYEVENTF_KEYUP = 0x0002;
        private const ushort VK_CONTROL = 0x11;
        private const ushort VK_MENU = 0x12;
        private const ushort VK_V = 0x56;
        private const int LargeTextOffloadThreshold = 16_384;

        private sealed class PersistedItem
        {
            public string Id { get; set; }
            public int Kind { get; set; }
            public string TextContent { get; set; }
            public string[] FilePaths { get; set; }
            public string PreviewText { get; set; }
            public string SourceApp { get; set; }
            public string ContentHash { get; set; }
            public long CapturedUtcTicks { get; set; }
            public bool IsPinned { get; set; }
        }

        private readonly object _sync = new object();
        private readonly List<ClipboardHistoryEntry> _entries = new List<ClipboardHistoryEntry>();
        private readonly BitmapCache _thumbCache = new BitmapCache(8 << 20);

        private string _storagePath;
        private int _maxItems = 60;
        private long _maxImageMemoryBytes = 16L << 20;
        private bool _filterSensitive = true;
        private bool _persistHistory = true;
        private string _suppressedHash;
        private long _suppressedTickMs;
        private uint _suppressedSeq;
        private uint _lastObservedSeq;
        private int _captureRetryGeneration;
        private int _savePending;

        private static uint _cachedAppPid;
        private static long _cachedAppTickMs;
        private static string _cachedAppName = "";

        public event Action HistoryChanged;

        public ClipboardHistoryService()
        {
            ImageResources.HiddenTrimRequested += ClearThumbnailCache;
        }

        public int Count
        {
            get { lock (_sync) return _entries.Count; }
        }

        public long TotalImageBytes
        {
            get
            {
                lock (_sync)
                {
                    long sum = 0;
                    for (int i = 0; i < _entries.Count; i++)
                    {
                        if (_entries[i].ImagePngBytes != null)
                            sum += _entries[i].ImagePngBytes.Length;
                    }
                    return sum;
                }
            }
        }

        public long ThumbnailCacheBytes => _thumbCache.Bytes;

        public void Configure(ClipboardHistoryConfig cfg, string dataDir)
        {
            bool loadNeeded = false;
            lock (_sync)
            {
                if (cfg != null)
                {
                    _maxItems = Math.Max(10, Math.Min(300, cfg.MaxItems));
                    int mb = Math.Max(2, Math.Min(64, cfg.MaxImageMemoryMb));
                    _maxImageMemoryBytes = (long)mb << 20;
                    _filterSensitive = cfg.FilterSensitive;
                    _persistHistory = cfg.PersistHistory;
                }

                string nextPath = string.IsNullOrEmpty(dataDir)
                    ? null
                    : Path.Combine(dataDir, "clipboard-history.dat");
                if (!string.Equals(_storagePath, nextPath, StringComparison.OrdinalIgnoreCase))
                {
                    _storagePath = nextPath;
                    loadNeeded = _persistHistory && !string.IsNullOrEmpty(_storagePath) && _entries.Count == 0;
                }

                EnforceBudgetsLocked();
            }

            if (loadNeeded) LoadPersistedFromDisk();
        }

        public void ClearThumbnailCache()
        {
            _thumbCache.Trim(0);
        }

        public static bool IsSensitiveText(string text)
        {
            if (string.IsNullOrWhiteSpace(text)) return false;
            string sample = text.Length > 8192 ? text.Substring(0, 8192) : text;
            for (int i = 0; i < SensitivePatterns.Length; i++)
            {
                if (SensitivePatterns[i].IsMatch(sample))
                    return true;
            }
            return false;
        }

        public bool CaptureFromSystemClipboard()
        {
            return CaptureFromSystemClipboardInternal(0, 0);
        }

        private bool CaptureFromSystemClipboardInternal(int retryAttempt, int retryGeneration)
        {
            try
            {
                uint seq = GetClipboardSequenceNumber();
                if (seq != 0)
                {
                    lock (_sync)
                    {
                        if (retryAttempt == 0)
                        {
                            if (seq == _suppressedSeq)
                            {
                                _lastObservedSeq = seq;
                                return false;
                            }
                            if (seq == _lastObservedSeq)
                                return false;
                            _lastObservedSeq = seq;
                            retryGeneration = Interlocked.Increment(ref _captureRetryGeneration);
                        }
                        else if (retryGeneration != Thread.VolatileRead(ref _captureRetryGeneration))
                        {
                            return false;
                        }
                    }
                }

                IDataObject dataObj = Clipboard.GetDataObject();
                if (dataObj == null) return false;

                // Respect Windows / Password Manager clipboard exclusion markers
                if (HasClipboardExclusionMarker(dataObj)) return false;

                string sourceApp = TryGetActiveProcessLabel();

                if (dataObj.GetDataPresent(DataFormats.FileDrop))
                {
                    var files = dataObj.GetData(DataFormats.FileDrop) as string[];
                    if (files != null && files.Length > 0)
                        return TryAddFiles(files, sourceApp);
                }

                if (dataObj.GetDataPresent(DataFormats.UnicodeText) || dataObj.GetDataPresent(DataFormats.Text))
                {
                    string text = dataObj.GetData(DataFormats.UnicodeText) as string
                        ?? dataObj.GetData(DataFormats.Text) as string;
                    if (!string.IsNullOrEmpty(text))
                    {
                        // Offload large text (>16 KB) regex + SHA256 off the UI thread so Ctrl+C never stalls.
                        if (text.Length > LargeTextOffloadThreshold)
                        {
                            string capturedText = text;
                            string capturedApp = sourceApp;
                            Task.Run(delegate { TryAddText(capturedText, capturedApp); });
                            return true;
                        }
                        return TryAddText(text, sourceApp);
                    }
                }

                if (Clipboard.ContainsImage())
                {
                    BitmapSource bmp = Clipboard.GetImage();
                    if (bmp != null)
                    {
                        if (!bmp.IsFrozen) bmp.Freeze();
                        string capturedApp = sourceApp;
                        // Offload heavy WIC PNG compression + SHA256 completely off the UI thread (0ms UI block!).
                        Task.Run(delegate
                        {
                            try
                            {
                                byte[] pngBytes = EncodePngBytes(bmp, out int w, out int h);
                                if (pngBytes != null && pngBytes.Length > 0)
                                    TryAddImageBytesInternal(pngBytes, w, h, capturedApp, bmp);
                            }
                            catch (Exception imgEx)
                            {
                                DiagLog.Swallow("ClipboardHistoryService.AsyncImageCapture", imgEx);
                            }
                        });
                        return true;
                    }
                }
            }
            catch (COMException)
            {
                // Source app briefly holds OpenClipboard (e.g. large copy from Excel/Chrome/Photoshop):
                // schedule a fast non-blocking UI retry instead of blocking WndProc or dropping the copy.
                if (retryAttempt < 2 && Application.Current != null)
                {
                    int nextAttempt = retryAttempt + 1;
                    int delayMs = nextAttempt == 1 ? 15 : 40;
                    int gen = retryGeneration;
                    Task.Run(async delegate
                    {
                        await Task.Delay(delayMs).ConfigureAwait(false);
                        if (gen != Thread.VolatileRead(ref _captureRetryGeneration) || Application.Current == null)
                            return;
                        var op = Application.Current.Dispatcher.BeginInvoke(new Action(delegate
                        {
                            CaptureFromSystemClipboardInternal(nextAttempt, gen);
                        }));
                        _ = op;
                    });
                }
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("ClipboardHistoryService.CaptureFromSystemClipboard", diagEx);
            }
            return false;
        }

        public bool TryAddText(string text, string sourceApp = null)
        {
            if (string.IsNullOrWhiteSpace(text)) return false;
            if (_filterSensitive && IsSensitiveText(text)) return false;

            string trimmed = text.Length > 200_000 ? text.Substring(0, 200_000) : text;
            string hash = ComputeHashHex(Encoding.UTF8.GetBytes("T:" + trimmed));
            if (ConsumeSuppressedIfMatches(hash)) return false;

            var entry = new ClipboardHistoryEntry
            {
                Id = Guid.NewGuid().ToString("N").Substring(0, 12),
                Kind = ClipboardEntryKind.Text,
                TextContent = trimmed,
                PreviewText = BuildTextPreview(trimmed),
                SourceApp = SanitizeAppLabel(sourceApp),
                ContentHash = hash,
                CapturedAtUtc = DateTime.UtcNow,
                EstimatedBytes = trimmed.Length * 2L
            };
            InsertOrBumpEntry(entry);
            return true;
        }

        public bool TryAddFiles(string[] paths, string sourceApp = null)
        {
            if (paths == null || paths.Length == 0) return false;
            var valid = new List<string>(paths.Length);
            for (int i = 0; i < paths.Length; i++)
            {
                if (!string.IsNullOrWhiteSpace(paths[i]))
                    valid.Add(paths[i].Trim());
            }
            if (valid.Count == 0) return false;

            string joined = string.Join("\n", valid);
            string hash = ComputeHashHex(Encoding.UTF8.GetBytes("F:" + joined));
            if (ConsumeSuppressedIfMatches(hash)) return false;

            string firstName = Path.GetFileName(valid[0]);
            if (string.IsNullOrEmpty(firstName)) firstName = valid[0];
            string preview = valid.Count == 1
                ? firstName + "  ·  " + (Path.GetDirectoryName(valid[0]) ?? "")
                : string.Format("{0} 等 {1} 个文件/文件夹", firstName, valid.Count);

            var entry = new ClipboardHistoryEntry
            {
                Id = Guid.NewGuid().ToString("N").Substring(0, 12),
                Kind = ClipboardEntryKind.Files,
                FilePaths = valid.ToArray(),
                TextContent = joined,
                PreviewText = preview,
                SourceApp = SanitizeAppLabel(sourceApp),
                ContentHash = hash,
                CapturedAtUtc = DateTime.UtcNow,
                EstimatedBytes = joined.Length * 2L
            };
            InsertOrBumpEntry(entry);
            return true;
        }

        public bool TryAddImageBytes(byte[] pngBytes, int width, int height, string sourceApp = null)
        {
            return TryAddImageBytesInternal(pngBytes, width, height, sourceApp, null);
        }

        private bool TryAddImageBytesInternal(byte[] pngBytes, int width, int height, string sourceApp, BitmapSource fastCache)
        {
            if (pngBytes == null || pngBytes.Length == 0) return false;
            if (pngBytes.Length > _maxImageMemoryBytes) return false;

            string hash = ComputeHashHex(pngBytes);
            if (ConsumeSuppressedIfMatches(hash)) return false;

            var entry = new ClipboardHistoryEntry
            {
                Id = Guid.NewGuid().ToString("N").Substring(0, 12),
                Kind = ClipboardEntryKind.Image,
                ImagePngBytes = pngBytes,
                ImageWidth = Math.Max(1, width),
                ImageHeight = Math.Max(1, height),
                PreviewText = string.Format("图片 {0}×{1} ({2})", Math.Max(1, width), Math.Max(1, height), FormatUtil.FormatBytes(pngBytes.Length)),
                SourceApp = SanitizeAppLabel(sourceApp),
                ContentHash = hash,
                CapturedAtUtc = DateTime.UtcNow,
                EstimatedBytes = pngBytes.Length,
                FastImageCache = fastCache != null ? new WeakReference<BitmapSource>(fastCache) : null
            };
            InsertOrBumpEntry(entry);
            return true;
        }

        public List<ClipboardHistoryEntry> GetSnapshot(string filterMode = "all", string query = null)
        {
            string mode = string.IsNullOrEmpty(filterMode) ? "all" : filterMode.Trim().ToLowerInvariant();
            string q = (query ?? "").Trim();

            lock (_sync)
            {
                var result = new List<ClipboardHistoryEntry>(_entries.Count);
                for (int i = 0; i < _entries.Count; i++)
                {
                    var e = _entries[i];
                    if (mode == "text" && e.Kind != ClipboardEntryKind.Text) continue;
                    if (mode == "image" && e.Kind != ClipboardEntryKind.Image) continue;
                    if (mode == "files" && e.Kind != ClipboardEntryKind.Files) continue;
                    if (mode == "pinned" && !e.IsPinned) continue;

                    if (!string.IsNullOrEmpty(q))
                    {
                        bool match = (!string.IsNullOrEmpty(e.PreviewText) && e.PreviewText.IndexOf(q, StringComparison.OrdinalIgnoreCase) >= 0)
                            || (!string.IsNullOrEmpty(e.TextContent) && e.TextContent.IndexOf(q, StringComparison.OrdinalIgnoreCase) >= 0)
                            || (!string.IsNullOrEmpty(e.SourceApp) && e.SourceApp.IndexOf(q, StringComparison.OrdinalIgnoreCase) >= 0);
                        if (!match) continue;
                    }
                    result.Add(e);
                }

                // Pinned items float cleanly to top while preserving recency within each group
                return result
                    .OrderByDescending(x => x.IsPinned)
                    .ThenByDescending(x => x.CapturedAtUtc)
                    .ToList();
            }
        }

        public void TogglePin(string id)
        {
            if (string.IsNullOrEmpty(id)) return;
            bool changed = false;
            lock (_sync)
            {
                for (int i = 0; i < _entries.Count; i++)
                {
                    if (string.Equals(_entries[i].Id, id, StringComparison.Ordinal))
                    {
                        _entries[i].IsPinned = !_entries[i].IsPinned;
                        changed = true;
                        break;
                    }
                }
            }
            if (changed)
            {
                SchedulePersist();
                RaiseHistoryChanged();
            }
        }

        public void Remove(string id)
        {
            if (string.IsNullOrEmpty(id)) return;
            bool changed = false;
            lock (_sync)
            {
                for (int i = _entries.Count - 1; i >= 0; i--)
                {
                    if (string.Equals(_entries[i].Id, id, StringComparison.Ordinal))
                    {
                        _entries.RemoveAt(i);
                        changed = true;
                        break;
                    }
                }
            }
            if (changed)
            {
                SchedulePersist();
                RaiseHistoryChanged();
            }
        }

        public void ClearUnpinned()
        {
            lock (_sync)
            {
                _entries.RemoveAll(e => !e.IsPinned);
            }
            ClearThumbnailCache();
            SchedulePersist();
            RaiseHistoryChanged();
        }

        public void ClearAll()
        {
            lock (_sync)
            {
                _entries.Clear();
            }
            ClearThumbnailCache();
            SchedulePersist();
            RaiseHistoryChanged();
        }

        public BitmapSource GetOrDecodeThumbnail(ClipboardHistoryEntry entry, int maxHeightPx = 68)
        {
            if (entry == null || entry.Kind != ClipboardEntryKind.Image || entry.ImagePngBytes == null)
                return null;

            string key = entry.ContentHash + "_" + maxHeightPx;
            if (_thumbCache.TryGetValue(key, out BitmapSource cached))
                return cached;

            try
            {
                using var ms = new MemoryStream(entry.ImagePngBytes, writable: false);
                var bi = new BitmapImage();
                bi.BeginInit();
                bi.CacheOption = BitmapCacheOption.OnLoad;
                bi.DecodePixelHeight = Math.Max(24, Math.Min(160, maxHeightPx));
                bi.StreamSource = ms;
                bi.EndInit();
                bi.Freeze();
                _thumbCache[key] = bi;
                return bi;
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("ClipboardHistoryService.GetOrDecodeThumbnail", diagEx);
                return null;
            }
        }

        public bool ApplyEntryToClipboard(ClipboardHistoryEntry entry)
        {
            if (entry == null) return false;
            try
            {
                lock (_sync)
                {
                    _suppressedHash = entry.ContentHash;
                    _suppressedTickMs = Environment.TickCount & 0x7FFFFFFF;
                    entry.CapturedAtUtc = DateTime.UtcNow;
                }

                bool written = false;
                if (entry.Kind == ClipboardEntryKind.Text)
                {
                    string payload = entry.TextContent ?? "";
                    written = TrySetClipboardWithFastRetry(delegate
                    {
                        Clipboard.SetDataObject(payload, true);
                    });
                }
                else if (entry.Kind == ClipboardEntryKind.Files && entry.FilePaths != null && entry.FilePaths.Length > 0)
                {
                    var list = new StringCollection();
                    for (int i = 0; i < entry.FilePaths.Length; i++)
                        list.Add(entry.FilePaths[i]);
                    var data = new DataObject();
                    data.SetFileDropList(list);
                    written = TrySetClipboardWithFastRetry(delegate
                    {
                        Clipboard.SetDataObject(data, true);
                    });
                }
                else if (entry.Kind == ClipboardEntryKind.Image && entry.ImagePngBytes != null)
                {
                    BitmapSource frame = null;
                    if (entry.FastImageCache != null && entry.FastImageCache.TryGetTarget(out BitmapSource cachedBmp) && cachedBmp != null)
                    {
                        frame = cachedBmp;
                    }
                    else
                    {
                        using var ms = new MemoryStream(entry.ImagePngBytes, writable: false);
                        var decoder = new PngBitmapDecoder(ms, BitmapCreateOptions.PreservePixelFormat, BitmapCacheOption.OnLoad);
                        if (decoder.Frames.Count == 0) return false;
                        frame = decoder.Frames[0];
                        if (!frame.IsFrozen) frame.Freeze();
                        entry.FastImageCache = new WeakReference<BitmapSource>(frame);
                    }
                    written = TrySetClipboardWithFastRetry(delegate
                    {
                        Clipboard.SetImage(frame);
                    });
                }
                else
                {
                    return false;
                }

                if (!written) return false;

                uint seqAfter = GetClipboardSequenceNumber();
                lock (_sync)
                {
                    if (seqAfter != 0)
                    {
                        _suppressedSeq = seqAfter;
                        _lastObservedSeq = seqAfter;
                    }
                }

                SchedulePersist();
                RaiseHistoryChanged();
                return true;
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("ClipboardHistoryService.ApplyEntryToClipboard", diagEx);
                return false;
            }
        }

        private static bool TrySetClipboardWithFastRetry(Action writeAction)
        {
            for (int attempt = 0; attempt < 4; attempt++)
            {
                try
                {
                    writeAction();
                    return true;
                }
                catch (COMException) when (attempt < 3)
                {
                    Thread.Sleep(6);
                }
            }
            return false;
        }

        public static IntPtr CaptureExternalForegroundWindow()
        {
            try
            {
                IntPtr fg = GetForegroundWindow();
                if (fg == IntPtr.Zero) return IntPtr.Zero;
                GetWindowThreadProcessId(fg, out uint pid);
                if (pid == (uint)Environment.ProcessId) return IntPtr.Zero;
                return fg;
            }
            catch { return IntPtr.Zero; }
        }

        public static async Task PasteToTargetWindowAsync(IntPtr targetHwnd)
        {
            if (targetHwnd == IntPtr.Zero || !IsWindow(targetHwnd)) return;
            try
            {
                SetForegroundWindow(targetHwnd);
                // Adaptive low-latency focus poll (fires in ~12-18ms instead of fixed 55ms sleep)
                for (int i = 0; i < 10; i++)
                {
                    if (GetForegroundWindow() == targetHwnd) break;
                    await Task.Delay(5).ConfigureAwait(false);
                }
                await Task.Delay(8).ConfigureAwait(false);
                if (!IsWindow(targetHwnd)) return;

                bool altHeld = (GetAsyncKeyState(VK_MENU) & 0x8000) != 0;
                var inputs = altHeld ? new INPUT[5] : new INPUT[4];
                int idx = 0;
                if (altHeld) inputs[idx++] = MakeKeyInput(VK_MENU, true);
                inputs[idx++] = MakeKeyInput(VK_CONTROL, false);
                inputs[idx++] = MakeKeyInput(VK_V, false);
                inputs[idx++] = MakeKeyInput(VK_V, true);
                inputs[idx++] = MakeKeyInput(VK_CONTROL, true);
                SendInput((uint)inputs.Length, inputs, Marshal.SizeOf(typeof(INPUT)));
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("ClipboardHistoryService.PasteToTargetWindowAsync", diagEx);
            }
        }

        private static INPUT MakeKeyInput(ushort vk, bool keyUp)
        {
            return new INPUT
            {
                Type = INPUT_KEYBOARD,
                Data = new INPUTUNION
                {
                    Keyboard = new KEYBDINPUT
                    {
                        wVk = vk,
                        dwFlags = keyUp ? KEYEVENTF_KEYUP : 0
                    }
                }
            };
        }

        private void InsertOrBumpEntry(ClipboardHistoryEntry entry)
        {
            lock (_sync)
            {
                for (int i = 0; i < _entries.Count; i++)
                {
                    if (string.Equals(_entries[i].ContentHash, entry.ContentHash, StringComparison.Ordinal))
                    {
                        _entries[i].CapturedAtUtc = entry.CapturedAtUtc;
                        if (!string.IsNullOrEmpty(entry.SourceApp))
                            _entries[i].SourceApp = entry.SourceApp;
                        goto Done;
                    }
                }
                _entries.Insert(0, entry);
                EnforceBudgetsLocked();
            }

        Done:
            SchedulePersist();
            RaiseHistoryChanged();
        }

        private void EnforceBudgetsLocked()
        {
            // 1. Enforce strict image LRU byte budget (non-pinned first, then oldest pinned if still over budget)
            long imageTotal = 0;
            for (int i = 0; i < _entries.Count; i++)
            {
                if (_entries[i].ImagePngBytes != null)
                    imageTotal += _entries[i].ImagePngBytes.Length;
            }
            if (imageTotal > _maxImageMemoryBytes)
            {
                for (int pass = 0; pass < 2 && imageTotal > _maxImageMemoryBytes; pass++)
                {
                    bool includePinned = pass == 1;
                    for (int i = _entries.Count - 1; i >= 0 && imageTotal > _maxImageMemoryBytes; i--)
                    {
                        var e = _entries[i];
                        if (e.Kind != ClipboardEntryKind.Image || e.ImagePngBytes == null) continue;
                        if (!includePinned && e.IsPinned) continue;
                        imageTotal -= e.ImagePngBytes.Length;
                        _entries.RemoveAt(i);
                    }
                }
            }

            // 2. Enforce total item count cap (evict oldest unpinned first)
            while (_entries.Count > _maxItems)
            {
                int victim = -1;
                for (int i = _entries.Count - 1; i >= 0; i--)
                {
                    if (!_entries[i].IsPinned)
                    {
                        victim = i;
                        break;
                    }
                }
                if (victim < 0) victim = _entries.Count - 1;
                _entries.RemoveAt(victim);
            }
        }

        private bool ConsumeSuppressedIfMatches(string hash)
        {
            lock (_sync)
            {
                if (string.IsNullOrEmpty(_suppressedHash)) return false;
                long now = Environment.TickCount & 0x7FFFFFFF;
                bool within = now >= _suppressedTickMs && (now - _suppressedTickMs) < 1500;
                if (within && string.Equals(_suppressedHash, hash, StringComparison.Ordinal))
                {
                    _suppressedHash = null;
                    return true;
                }
                _suppressedHash = null;
                return false;
            }
        }

        private void SchedulePersist()
        {
            if (!_persistHistory || string.IsNullOrEmpty(_storagePath)) return;
            if (Interlocked.CompareExchange(ref _savePending, 1, 0) != 0) return;

            Task.Run(async delegate
            {
                await Task.Delay(250).ConfigureAwait(false);
                Interlocked.Exchange(ref _savePending, 0);
                SavePersistedToDisk();
            });
        }

        public void SavePersistedToDisk()
        {
            string path;
            List<PersistedItem> payload;
            lock (_sync)
            {
                if (!_persistHistory || string.IsNullOrEmpty(_storagePath)) return;
                path = _storagePath;
                payload = new List<PersistedItem>(_entries.Count);
                for (int i = 0; i < _entries.Count; i++)
                {
                    var e = _entries[i];
                    if (e.Kind == ClipboardEntryKind.Image) continue; // Images remain in strict bounded RAM LRU only
                    if (_filterSensitive && e.Kind == ClipboardEntryKind.Text && IsSensitiveText(e.TextContent)) continue;
                    payload.Add(new PersistedItem
                    {
                        Id = e.Id,
                        Kind = (int)e.Kind,
                        TextContent = e.TextContent,
                        FilePaths = e.FilePaths,
                        PreviewText = e.PreviewText,
                        SourceApp = e.SourceApp,
                        ContentHash = e.ContentHash,
                        CapturedUtcTicks = e.CapturedAtUtc.Ticks,
                        IsPinned = e.IsPinned
                    });
                }
            }

            try
            {
                string dir = Path.GetDirectoryName(path);
                if (!string.IsNullOrEmpty(dir)) Directory.CreateDirectory(dir);
                byte[] raw = Encoding.UTF8.GetBytes(JsonSerializer.Serialize(payload));
                byte[] protectedBytes = ProtectedData.Protect(raw, DpapiEntropy, DataProtectionScope.CurrentUser);
                string tmp = path + ".tmp";
                File.WriteAllBytes(tmp, protectedBytes);
                if (File.Exists(path)) File.Replace(tmp, path, null, true);
                else File.Move(tmp, path);
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("ClipboardHistoryService.SavePersistedToDisk", diagEx);
            }
        }

        private void LoadPersistedFromDisk()
        {
            string path;
            lock (_sync) { path = _storagePath; }
            if (string.IsNullOrEmpty(path) || !File.Exists(path)) return;

            try
            {
                byte[] enc = File.ReadAllBytes(path);
                if (enc == null || enc.Length == 0) return;
                byte[] raw = ProtectedData.Unprotect(enc, DpapiEntropy, DataProtectionScope.CurrentUser);
                var list = JsonSerializer.Deserialize<List<PersistedItem>>(Encoding.UTF8.GetString(raw));
                if (list == null || list.Count == 0) return;

                lock (_sync)
                {
                    var seen = new HashSet<string>(_entries.Select(x => x.ContentHash), StringComparer.Ordinal);
                    for (int i = 0; i < list.Count; i++)
                    {
                        var p = list[i];
                        if (p == null || string.IsNullOrEmpty(p.ContentHash) || !seen.Add(p.ContentHash)) continue;
                        if (_filterSensitive && p.Kind == (int)ClipboardEntryKind.Text && IsSensitiveText(p.TextContent)) continue;
                        _entries.Add(new ClipboardHistoryEntry
                        {
                            Id = string.IsNullOrEmpty(p.Id) ? Guid.NewGuid().ToString("N").Substring(0, 12) : p.Id,
                            Kind = (ClipboardEntryKind)p.Kind,
                            TextContent = p.TextContent,
                            FilePaths = p.FilePaths,
                            PreviewText = p.PreviewText,
                            SourceApp = p.SourceApp,
                            ContentHash = p.ContentHash,
                            CapturedAtUtc = p.CapturedUtcTicks > 0 ? new DateTime(p.CapturedUtcTicks, DateTimeKind.Utc) : DateTime.UtcNow,
                            IsPinned = p.IsPinned,
                            EstimatedBytes = p.TextContent != null ? p.TextContent.Length * 2L : 128L
                        });
                    }
                    EnforceBudgetsLocked();
                }
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("ClipboardHistoryService.LoadPersistedFromDisk", diagEx);
            }
        }

        private void RaiseHistoryChanged()
        {
            Action cb = HistoryChanged;
            if (cb != null)
            {
                try { cb(); } catch (Exception diagEx) { DiagLog.Swallow("ClipboardHistoryService.HistoryChanged", diagEx); }
            }
        }

        private static bool HasClipboardExclusionMarker(IDataObject dataObj)
        {
            try
            {
                if (dataObj.GetDataPresent("ExcludeClipboardContentFromMonitorProcessing", false))
                    return true;
                if (dataObj.GetDataPresent("Clipboard Viewer Ignore", false))
                    return true;
                if (dataObj.GetDataPresent("CanIncludeInClipboardHistory", false))
                {
                    object val = dataObj.GetData("CanIncludeInClipboardHistory", false);
                    if (val is MemoryStream ms && ms.Length >= 4)
                    {
                        byte[] buf = ms.ToArray();
                        if (BitConverter.ToInt32(buf, 0) == 0) return true;
                    }
                    else if (val is int iv && iv == 0)
                    {
                        return true;
                    }
                }
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("ClipboardHistoryService.HasClipboardExclusionMarker", diagEx);
            }
            return false;
        }

        private static byte[] EncodePngBytes(BitmapSource src, out int width, out int height)
        {
            width = 0;
            height = 0;
            if (src == null) return null;
            try
            {
                BitmapSource normalized = src;
                if (src.Format != PixelFormats.Pbgra32 && src.Format != PixelFormats.Bgra32 && src.Format != PixelFormats.Bgr32)
                {
                    normalized = new FormatConvertedBitmap(src, PixelFormats.Bgra32, null, 0);
                }
                if (!normalized.IsFrozen) normalized.Freeze();
                width = normalized.PixelWidth;
                height = normalized.PixelHeight;
                var enc = new PngBitmapEncoder();
                enc.Frames.Add(BitmapFrame.Create(normalized));
                using var ms = new MemoryStream();
                enc.Save(ms);
                return ms.ToArray();
            }
            catch { return null; }
        }

        internal static string BuildTextPreview(string text)
        {
            if (string.IsNullOrEmpty(text)) return "";
            const int MaxPreview = 140;
            char[] buf = new char[MaxPreview + 1];
            int count = 0;
            bool prevSpace = true; // trim leading whitespace automatically
            bool truncated = false;

            for (int i = 0; i < text.Length; i++)
            {
                char c = text[i];
                bool isWs = c == ' ' || c == '\t' || c == '\r' || c == '\n';
                if (isWs)
                {
                    if (!prevSpace)
                    {
                        if (count >= MaxPreview)
                        {
                            truncated = true;
                            break;
                        }
                        buf[count++] = ' ';
                        prevSpace = true;
                    }
                }
                else
                {
                    if (count >= MaxPreview)
                    {
                        truncated = true;
                        break;
                    }
                    buf[count++] = c;
                    prevSpace = false;
                }
            }

            while (count > 0 && buf[count - 1] == ' ') count--;
            if (count == 0) return "";
            if (truncated)
            {
                buf[count++] = '…';
            }
            return new string(buf, 0, count);
        }

        private static string TryGetActiveProcessLabel()
        {
            try
            {
                IntPtr fg = GetForegroundWindow();
                if (fg == IntPtr.Zero) return "";
                GetWindowThreadProcessId(fg, out uint pid);
                if (pid == 0 || pid == (uint)Environment.ProcessId) return "";

                long now = Environment.TickCount & 0x7FFFFFFF;
                if (pid == _cachedAppPid && now >= _cachedAppTickMs && (now - _cachedAppTickMs) < 3000)
                    return _cachedAppName;

                IntPtr hProc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid);
                if (hProc == IntPtr.Zero) return "";
                try
                {
                    var sb = new StringBuilder(260);
                    uint len = (uint)sb.Capacity;
                    if (!QueryFullProcessImageNameW(hProc, 0, sb, ref len) || len == 0)
                        return "";
                    string full = sb.ToString(0, (int)len);
                    string name = Path.GetFileNameWithoutExtension(full) ?? "";
                    _cachedAppPid = pid;
                    _cachedAppTickMs = now;
                    _cachedAppName = name;
                    return name;
                }
                finally
                {
                    CloseHandle(hProc);
                }
            }
            catch { return ""; }
        }

        private static string SanitizeAppLabel(string app)
        {
            if (string.IsNullOrWhiteSpace(app)) return "";
            string s = app.Trim();
            return s.Length > 28 ? s.Substring(0, 28) : s;
        }

        private static string ComputeHashHex(byte[] data)
        {
            byte[] hash = SHA256.HashData(data);
            return Convert.ToHexString(hash);
        }
    }
}
