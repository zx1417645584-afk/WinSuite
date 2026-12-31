using System;
using System.Collections.Concurrent;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Threading;
using System.Threading.Tasks;
using Microsoft.Win32;

namespace DeskPilot
{
    /// <summary>
    /// Unified Event-Driven Incremental Desktop Auto-Watcher Architecture:
    /// 1. Performance (True 0.00% Idle CPU / 0 Syscalls / 0 Disk Wake):
    ///    - Single One-Shot Timer (Timeout.Infinite whenever idle -> ZERO periodic polling!).
    ///    - OS lifecycle hooks: Startup Sweep + PowerModeChanged (Sleep/Wake) + SessionSwitch (Unlock) + FSW Error auto-recovery.
    ///    - Exclusive D3D full-screen game/video deferral (QUNS_RUNNING_D3D_FULL_SCREEN == 3 ONLY).
    /// 2. Unified Truth & Collision-Free Placement:
    ///    - Single source of truth via DesktopEngine.FindStrayDesktopItems() covering BOTH disk entries AND Shell virtual icons.
    ///    - Strict FileSystemWatcher semantics: Created/Renamed trigger icons & loose files; Changed ONLY triggers loose files;
    ///      Deleted/Renamed atomically prune LatestSnapshot (ZERO ghost slots, ZERO spurious icon relayouts!).
    ///    - Collision-aware PlaceItemsIncrementally: O(1) single-zone move when clear, auto-escalates to collision-free layout on intruder conflict.
    /// 3. Atomic Cancellation & Transparent Feedback:
    ///    - Monotonic _runGeneration token checked across every background callback and every await boundary (Stop/Restart never leaks stale moves).
    ///    - 4-stage file readiness state machine (temp filter -> sliding cooldown -> 350ms size stability -> exclusive lock backoff retry).
    ///    - Anti-Tug-of-War 30-min DND when user drags a recently-archived file back to Desktop.
    ///    - Live _onStatusChanged callback keeps MainWindow always in sync even on clean sweeps.
    /// </summary>
    public class AutoWatcherDaemon : IDisposable
    {
        private sealed class PendingWorkItem
        {
            public string FullPath;
            public DateTime LastEventAt;
            public DateTime NextDueAt;
            public int RetryCount;
            public long LastObservedSize;
        }

        private static readonly int[] RetryBackoffSeconds = new[] { 5, 15, 30, 60, 120 };

        private readonly DesktopEngine _engine;
        private readonly Action<string> _onNotify;
        private readonly Action _onSyncAfterWork;
        private readonly Action<string> _onStatusChanged;

        private FileSystemWatcher _watcher;
        private FileSystemWatcher _publicWatcher;
        private bool _osHooksAttached;

        private readonly ConcurrentDictionary<string, PendingWorkItem> _pending =
            new ConcurrentDictionary<string, PendingWorkItem>(StringComparer.OrdinalIgnoreCase);

        // Anti-Tug-of-War: filenames recently archived by DeskPilot + paths user explicitly pulled back to Desktop
        private readonly ConcurrentDictionary<string, DateTime> _recentlyArchivedNames =
            new ConcurrentDictionary<string, DateTime>(StringComparer.OrdinalIgnoreCase);
        private readonly ConcurrentDictionary<string, DateTime> _userPulledBackUntil =
            new ConcurrentDictionary<string, DateTime>(StringComparer.OrdinalIgnoreCase);

        private readonly HashSet<string> _knownEntries = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        private readonly HashSet<string> _protectedSkip = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        private readonly object _stateLock = new object();

        // Pending stray Shell virtual icons (e.g. 此电脑 / 回收站 / NameSpace CLSID apps with no disk file)
        private volatile bool _pendingVirtualRelayout;
        private DateTime _virtualRelayoutDueAt = DateTime.MaxValue;
        private int _pendingVirtualCount;

        // Monotonic generation token: incremented on every Stop()/StartOrRestart() to cleanly cancel in-flight async work!
        private int _runGeneration;

        // True One-Shot Timer: Timeout.Infinite when idle -> 0 wakes, 0 syscalls, 0.00% CPU!
        private Timer _oneShotTimer;
        private int _processingGen;
        private long _processingSeq;
        private long _activeProcessingToken;

        internal int PendingCountForTest { get { return _pending.Count; } }
        internal bool PendingVirtualRelayoutForTest { get { lock (_stateLock) return _pendingVirtualRelayout; } }
        internal int RecentlyArchivedCountForTest { get { return _recentlyArchivedNames.Count; } }
        internal int UserPulledBackCountForTest { get { return _userPulledBackUntil.Count; } }
        internal int ProtectedSkipCountForTest { get { lock (_stateLock) return _protectedSkip.Count; } }

        public string LastActivitySummary { get; private set; }
        public DateTime? LastActivityAt { get; private set; }

        public AutoWatcherDaemon(DesktopEngine engine, Action<string> onNotify, Action onSyncAfterWork, Action<string> onStatusChanged = null)
        {
            _engine = engine;
            _onNotify = onNotify;
            _onSyncAfterWork = onSyncAfterWork;
            _onStatusChanged = onStatusChanged;
            LastActivitySummary = "等待开启";
        }

        public void MarkUserRestoredPaths(IEnumerable<string> paths)
        {
            if (paths == null) return;
            DateTime until = DateTime.Now.AddMinutes(30);
            foreach (string p in paths)
            {
                if (string.IsNullOrWhiteSpace(p)) continue;
                string norm = NormalizePath(p);
                _userPulledBackUntil[norm] = until;
                PendingWorkItem removed;
                _pending.TryRemove(norm, out removed);
                lock (_stateLock) { _knownEntries.Add(norm); }
            }
        }

        public void MarkRecentlyArchivedNames(IEnumerable<string> names)
        {
            if (names == null) return;
            DateTime now = DateTime.Now;
            foreach (string n in names)
            {
                if (!string.IsNullOrWhiteSpace(n))
                    _recentlyArchivedNames[n.Trim()] = now;
            }
        }

        private bool IsGenerationActive(int gen)
        {
            return Thread.VolatileRead(ref _runGeneration) == gen && _engine.Config.AutoWatch.Enabled;
        }

        private void PublishStatus(string summary, bool updateTimestamp = false)
        {
            LastActivitySummary = summary;
            if (updateTimestamp) LastActivityAt = DateTime.Now;
            if (_onStatusChanged != null)
            {
                try { _onStatusChanged(summary); } catch (Exception diagEx) { DiagLog.Swallow("AutoWatcherDaemon.PublishStatus", diagEx); }
            }
        }

        private int GetCooldownSeconds()
        {
            return Math.Max(3, Math.Min(3600, _engine.Config.AutoWatch.CooldownSeconds));
        }

        /// <summary>
        /// Immediately applies a newly edited CooldownSeconds value to any already-queued items without restarting FSW handles.
        /// </summary>
        public void ApplyLiveCooldown()
        {
            if (!_engine.Config.AutoWatch.Enabled) return;
            int cooldown = GetCooldownSeconds();
            foreach (var kv in _pending)
            {
                kv.Value.NextDueAt = kv.Value.LastEventAt.AddSeconds(cooldown);
            }
            lock (_stateLock)
            {
                if (_pendingVirtualRelayout)
                    _virtualRelayoutDueAt = DateTime.Now.AddSeconds(cooldown);
            }
            ArmOneShotTimer();
            PublishStatus(string.Format("纯事件休眠守护中（冷静期 {0} 秒 · 空闲 0% CPU）", cooldown));
        }

        public void StartOrRestart()
        {
            Stop();
            if (!_engine.Config.AutoWatch.Enabled)
            {
                PublishStatus("后台守护已关闭");
                return;
            }
            if (!Directory.Exists(_engine.UserDesktopPath)) return;

            int myGen = Thread.VolatileRead(ref _runGeneration);
            int cooldown = GetCooldownSeconds();
            SeedBaselineEntries();
            InitWatchers(myGen);
            AttachOsLifecycleHooks();

            _oneShotTimer = new Timer(OnOneShotFired, null, Timeout.Infinite, Timeout.Infinite);
            PublishStatus(string.Format("纯事件休眠守护中（冷静期 {0} 秒 · 空闲 0% CPU）", cooldown));

            // Single lightweight startup sweep after 1.5s; any pre-existing stray/loose items still respect the full configured CooldownSeconds!
            ThreadPool.QueueUserWorkItem(delegate
            {
                try
                {
                    Thread.Sleep(1500);
                    if (IsGenerationActive(myGen))
                        RunLifecycleSweep("启动首检", myGen, false);
                }
                catch (Exception diagEx) { DiagLog.Swallow("AutoWatcherDaemon.StartOrRestart", diagEx); }
            });
        }

        public void TriggerCheckNow()
        {
            if (!_engine.Config.AutoWatch.Enabled) return;
            int myGen = Thread.VolatileRead(ref _runGeneration);
            ThreadPool.QueueUserWorkItem(delegate
            {
                if (!IsGenerationActive(myGen)) return;
                // Clear temporary pull-back cooldown when user explicitly triggers an immediate check
                _userPulledBackUntil.Clear();
                RunLifecycleSweep("手动检查", myGen, true);
            });
        }

        public void Stop()
        {
            Interlocked.Increment(ref _runGeneration);
            Interlocked.Exchange(ref _processingGen, 0);
            Interlocked.Exchange(ref _activeProcessingToken, 0);
            DetachOsLifecycleHooks();
            if (_oneShotTimer != null)
            {
                try { _oneShotTimer.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("AutoWatcherDaemon.Stop", diagEx); }
                _oneShotTimer = null;
            }
            DisposeWatchersOnly();
            _pending.Clear();
            lock (_stateLock)
            {
                _protectedSkip.Clear();
                _pendingVirtualRelayout = false;
                _virtualRelayoutDueAt = DateTime.MaxValue;
                _pendingVirtualCount = 0;
            }
        }

        private void AttachOsLifecycleHooks()
        {
            if (_osHooksAttached) return;
            try
            {
                SystemEvents.PowerModeChanged += OnPowerModeChanged;
                SystemEvents.SessionSwitch += OnSessionSwitch;
                _osHooksAttached = true;
            }
            catch (Exception diagEx) { DiagLog.Swallow("AutoWatcherDaemon.AttachOsLifecycleHooks", diagEx); }
        }

        private void DetachOsLifecycleHooks()
        {
            if (!_osHooksAttached) return;
            try
            {
                SystemEvents.PowerModeChanged -= OnPowerModeChanged;
                SystemEvents.SessionSwitch -= OnSessionSwitch;
            }
            catch (Exception diagEx) { DiagLog.Swallow("AutoWatcherDaemon.DetachOsLifecycleHooks", diagEx); }
            _osHooksAttached = false;
        }

        private void OnPowerModeChanged(object sender, PowerModeChangedEventArgs e)
        {
            if (e.Mode != PowerModes.Resume || !_engine.Config.AutoWatch.Enabled) return;
            int myGen = Thread.VolatileRead(ref _runGeneration);
            ThreadPool.QueueUserWorkItem(delegate
            {
                try
                {
                    Thread.Sleep(2500);
                    if (!IsGenerationActive(myGen)) return;
                    InitWatchers(myGen);
                    RunLifecycleSweep("休眠唤醒校对", myGen, false);
                }
                catch (Exception diagEx) { DiagLog.Swallow("AutoWatcherDaemon.OnPowerModeChanged", diagEx); }
            });
        }

        private void OnSessionSwitch(object sender, SessionSwitchEventArgs e)
        {
            if (e.Reason != SessionSwitchReason.SessionUnlock || !_engine.Config.AutoWatch.Enabled) return;
            int myGen = Thread.VolatileRead(ref _runGeneration);
            ThreadPool.QueueUserWorkItem(delegate
            {
                try
                {
                    Thread.Sleep(1500);
                    if (IsGenerationActive(myGen))
                        RunLifecycleSweep("解锁校对", myGen, false);
                }
                catch (Exception diagEx) { DiagLog.Swallow("AutoWatcherDaemon.OnSessionSwitch", diagEx); }
            });
        }

        private void InitWatchers(int myGen)
        {
            DisposeWatchersOnly();
            if (!IsGenerationActive(myGen)) return;

            try { _watcher = CreateWatcher(_engine.UserDesktopPath, myGen); } catch (Exception diagEx) { DiagLog.Swallow("AutoWatcherDaemon.InitWatchers", diagEx); }

            if (!string.IsNullOrEmpty(_engine.PublicDesktopPath) &&
                Directory.Exists(_engine.PublicDesktopPath) &&
                !_engine.PublicDesktopPath.Equals(_engine.UserDesktopPath, StringComparison.OrdinalIgnoreCase))
            {
                try { _publicWatcher = CreateWatcher(_engine.PublicDesktopPath, myGen); } catch (Exception diagEx) { DiagLog.Swallow("AutoWatcherDaemon.InitWatchers", diagEx); }
            }
        }

        private FileSystemWatcher CreateWatcher(string dir, int myGen)
        {
            var w = new FileSystemWatcher(dir)
            {
                IncludeSubdirectories = false,
                InternalBufferSize = 65536,
                NotifyFilter = NotifyFilters.FileName | NotifyFilters.DirectoryName | NotifyFilters.LastWrite,
                EnableRaisingEvents = true
            };
            w.Created += delegate(object s, FileSystemEventArgs e) { OnFsEvent(e.FullPath, true, myGen); };
            w.Changed += delegate(object s, FileSystemEventArgs e) { OnFsEvent(e.FullPath, false, myGen); };
            w.Renamed += delegate(object s, RenamedEventArgs e) { OnFsRenamed(e.OldFullPath, e.FullPath, myGen); };
            w.Deleted += delegate(object s, FileSystemEventArgs e) { OnFsDeleted(e.FullPath); };
            w.Error += delegate
            {
                ThreadPool.QueueUserWorkItem(delegate
                {
                    try
                    {
                        Thread.Sleep(1500);
                        if (!IsGenerationActive(myGen)) return;
                        InitWatchers(myGen);
                        RunLifecycleSweep("断联自愈校对", myGen, false);
                    }
                    catch (Exception diagEx) { DiagLog.Swallow("AutoWatcherDaemon.CreateWatcher", diagEx); }
                });
            };
            return w;
        }

        private void DisposeWatchersOnly()
        {
            if (_watcher != null)
            {
                try { _watcher.EnableRaisingEvents = false; _watcher.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("AutoWatcherDaemon.DisposeWatchersOnly", diagEx); }
                _watcher = null;
            }
            if (_publicWatcher != null)
            {
                try { _publicWatcher.EnableRaisingEvents = false; _publicWatcher.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("AutoWatcherDaemon.DisposeWatchersOnly", diagEx); }
                _publicWatcher = null;
            }
        }

        private void SeedBaselineEntries()
        {
            lock (_stateLock)
            {
                _knownEntries.Clear();
                foreach (string dir in GetWatchedDirs())
                {
                    try
                    {
                        var di = new DirectoryInfo(dir);
                        foreach (var fsi in di.EnumerateFileSystemInfos())
                            _knownEntries.Add(NormalizePath(fsi.FullName));
                    }
                    catch (Exception diagEx) { DiagLog.Swallow("AutoWatcherDaemon.SeedBaselineEntries", diagEx); }
                }
            }
        }

        private string[] GetWatchedDirs()
        {
            if (!string.IsNullOrEmpty(_engine.PublicDesktopPath) &&
                Directory.Exists(_engine.PublicDesktopPath) &&
                !_engine.PublicDesktopPath.Equals(_engine.UserDesktopPath, StringComparison.OrdinalIgnoreCase))
            {
                return new[] { _engine.UserDesktopPath, _engine.PublicDesktopPath };
            }
            return new[] { _engine.UserDesktopPath };
        }

        private static string NormalizePath(string p)
        {
            try { return Path.GetFullPath(p).TrimEnd('\\').ToLowerInvariant(); }
            catch { return (p ?? "").Trim().ToLowerInvariant(); }
        }

        private static bool IsIconShortcutOrExecutableExt(string ext)
        {
            return DesktopEngine.IsDesktopAppOrShortcutExt(ext);
        }

        private bool ShouldIgnorePath(string fullPath)
        {
            if (string.IsNullOrEmpty(fullPath)) return true;
            string name = Path.GetFileName(fullPath);
            if (string.IsNullOrEmpty(name)) return true;
            string lower = name.ToLowerInvariant();
            if (lower == "desktop.ini" || lower == "thumbs.db" || lower.StartsWith("~$") ||
                lower.EndsWith(".crdownload") || lower.EndsWith(".part") || lower.EndsWith(".tmp") ||
                lower.EndsWith(".download") || lower.EndsWith(".opdownload"))
                return true;
            if (_engine.IsSelfProject(fullPath)) return true;
            return false;
        }

        private void OnFsDeleted(string fullPath)
        {
            if (string.IsNullOrEmpty(fullPath)) return;
            string norm = NormalizePath(fullPath);
            PendingWorkItem dummy;
            _pending.TryRemove(norm, out dummy);
            lock (_stateLock)
            {
                _knownEntries.Remove(norm);
                _protectedSkip.Remove(norm);
            }
            // Keep LatestSnapshot free of deleted ghost entries (O(1) immutable prune!)
            _engine.PruneDeletedPath(fullPath);
        }

        private void OnFsRenamed(string oldFullPath, string newFullPath, int myGen)
        {
            if (!string.IsNullOrEmpty(oldFullPath))
            {
                OnFsDeleted(oldFullPath);
            }
            OnFsEvent(newFullPath, true, myGen);
        }

        private void OnFsEvent(string fullPath, bool isCreateOrRename, int myGen)
        {
            if (!IsGenerationActive(myGen) || ShouldIgnorePath(fullPath)) return;
            string norm = NormalizePath(fullPath);
            string fileName = Path.GetFileName(fullPath) ?? "";

            // Strict Event Semantics for Changed events:
            // ONLY genuine whitelisted loose user-desktop data files trigger on Changed (to coalesce saves/downloads);
            // Directories, shortcuts, launchers, scripts, remote connections, and specialized files NEVER trigger spurious relayouts!
            if (!isCreateOrRename)
            {
                try
                {
                    if (!_engine.Config.AutoWatch.AutoFolderLooseFiles) return;
                    if (!DesktopEngine.IsLooseCandidatePath(fullPath)) return;
                    string parentDir = Path.GetDirectoryName(Path.GetFullPath(fullPath)) ?? "";
                    if (!parentDir.TrimEnd('\\').Equals(Path.GetFullPath(_engine.UserDesktopPath).TrimEnd('\\'), StringComparison.OrdinalIgnoreCase))
                        return;
                }
                catch { return; }
            }

            // Anti-Tug-of-War check: if user dragged a file DeskPilot archived within the last 30 min BACK to Desktop, respect their intent!
            if (isCreateOrRename)
            {
                DateTime archivedAt;
                if (_recentlyArchivedNames.TryGetValue(fileName, out archivedAt) &&
                    (DateTime.Now - archivedAt).TotalMinutes <= 30.0)
                {
                    DateTime pulledUntil = DateTime.Now.AddMinutes(30);
                    _userPulledBackUntil[norm] = pulledUntil;
                    DateTime removed;
                    _recentlyArchivedNames.TryRemove(fileName, out removed);
                    PublishStatus(string.Format("{0:HH:mm:ss} 检测到手动拖回「{1}」，30 分钟内免打扰", DateTime.Now, fileName), true);
                    return;
                }
            }

            // Respect active Anti-Tug-of-War cooldown
            DateTime dndUntil;
            if (_userPulledBackUntil.TryGetValue(norm, out dndUntil))
            {
                if (DateTime.Now < dndUntil) return;
                DateTime expired;
                _userPulledBackUntil.TryRemove(norm, out expired);
            }

            int cooldown = GetCooldownSeconds();
            DateTime now = DateTime.Now;
            DateTime due = now.AddSeconds(cooldown);

            _pending.AddOrUpdate(
                norm,
                delegate
                {
                    return new PendingWorkItem
                    {
                        FullPath = fullPath,
                        LastEventAt = now,
                        NextDueAt = due,
                        RetryCount = 0,
                        LastObservedSize = TryGetFileLength(fullPath)
                    };
                },
                delegate(string k, PendingWorkItem existing)
                {
                    existing.FullPath = fullPath;
                    existing.LastEventAt = now;
                    existing.NextDueAt = due; // Sliding cooldown coalescing window
                    existing.LastObservedSize = TryGetFileLength(fullPath);
                    return existing;
                });

            ArmOneShotTimer();
        }

        internal void PruneExpiredTrackingMaps(DateTime? nowOverride = null, HashSet<string> liveNorm = null)
        {
            DateTime now = nowOverride.HasValue ? nowOverride.Value : DateTime.Now;
            foreach (var kv in _recentlyArchivedNames.ToArray())
            {
                if ((now - kv.Value).TotalMinutes > 30.0)
                {
                    DateTime removed;
                    _recentlyArchivedNames.TryRemove(kv.Key, out removed);
                }
            }
            foreach (var kv in _userPulledBackUntil.ToArray())
            {
                if (now >= kv.Value)
                {
                    DateTime removed;
                    _userPulledBackUntil.TryRemove(kv.Key, out removed);
                }
            }
            lock (_stateLock)
            {
                if (liveNorm != null)
                {
                    _knownEntries.RemoveWhere(k => !liveNorm.Contains(k));
                    _protectedSkip.RemoveWhere(k => !liveNorm.Contains(k));
                }
                else if (_protectedSkip.Count > 0)
                {
                    _protectedSkip.RemoveWhere(k => !File.Exists(k) && !Directory.Exists(k));
                }
            }
        }

        internal void SeedExpiredTrackingForTest(string archivedName, DateTime archivedAt, string pulledPath, DateTime pulledUntil, string missingProtectedPath)
        {
            if (!string.IsNullOrEmpty(archivedName)) _recentlyArchivedNames[archivedName] = archivedAt;
            if (!string.IsNullOrEmpty(pulledPath)) _userPulledBackUntil[NormalizePath(pulledPath)] = pulledUntil;
            if (!string.IsNullOrEmpty(missingProtectedPath))
            {
                lock (_stateLock) { _protectedSkip.Add(NormalizePath(missingProtectedPath)); }
            }
        }

        /// <summary>
        /// Runs ONLY on OS lifecycle events (startup, sleep-resume, unlock, FSW error, or manual trigger) — NEVER on a periodic poll!
        /// Uses DesktopEngine.FindStrayDesktopItems() as the SINGLE source of truth for BOTH disk items AND Shell virtual icons.
        /// </summary>
        private void RunLifecycleSweep(string reason, int myGen, bool forceImmediate)
        {
            if (!IsGenerationActive(myGen)) return;
            PruneExpiredTrackingMaps();

            int cooldown = GetCooldownSeconds();
            DateTime now = DateTime.Now;
            // Subtract ~1s for startup sweep delay so total wall-clock wait equals the user's exact configured CooldownSeconds!
            int sweepWaitSec = Math.Max(1, reason == "启动首检" ? (cooldown - 1) : cooldown);
            var liveNorm = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            bool queuedAny = false;
            string[] watchedDirs = GetWatchedDirs();

            // 1. Scan desktop directories for new entries & existing loose files
            foreach (string dir in watchedDirs)
            {
                if (!IsGenerationActive(myGen)) return;
                bool isUserDir = dir.Equals(_engine.UserDesktopPath, StringComparison.OrdinalIgnoreCase);
                IEnumerable<FileSystemInfo> entries;
                try { entries = new DirectoryInfo(dir).EnumerateFileSystemInfos(); }
                catch { continue; }

                foreach (var fsi in entries)
                {
                    string full = fsi.FullName;
                    if (ShouldIgnorePath(full)) continue;
                    string norm = NormalizePath(full);
                    liveNorm.Add(norm);

                    DateTime dndUntil;
                    if (_userPulledBackUntil.TryGetValue(norm, out dndUntil) && now < dndUntil) continue;

                    bool isProtectedSkipped;
                    bool isNewEntry;
                    lock (_stateLock)
                    {
                        isProtectedSkipped = _protectedSkip.Contains(norm);
                        isNewEntry = !_knownEntries.Contains(norm);
                    }
                    if (isProtectedSkipped) continue;

                    if (isNewEntry)
                    {
                        DateTime due = forceImmediate ? now : now.AddSeconds(cooldown);
                        if (_pending.TryAdd(norm, new PendingWorkItem
                        {
                            FullPath = full,
                            LastEventAt = now,
                            NextDueAt = due,
                            RetryCount = 0,
                            LastObservedSize = (fsi is FileInfo) ? ((FileInfo)fsi).Length : 0
                        }))
                        {
                            queuedAny = true;
                        }
                        continue;
                    }

                    if ((fsi.Attributes & FileAttributes.Hidden) != 0) continue;

                    bool isDir = (fsi.Attributes & FileAttributes.Directory) != 0;
                    bool isLooseCandidate = isUserDir && !isDir && DesktopEngine.IsLooseCandidatePath(full);

                    if (isLooseCandidate && _engine.Config.AutoWatch.AutoFolderLooseFiles && !_pending.ContainsKey(norm))
                    {
                        try
                        {
                            // Use Max(CreationTime, LastWriteTime) because copying an old file onto Desktop preserves its old LastWriteTime!
                            DateTime latestTouch = fsi.CreationTime > fsi.LastWriteTime ? fsi.CreationTime : fsi.LastWriteTime;
                            double ageSec = (now - latestTouch).TotalSeconds;
                            DateTime due = forceImmediate
                                ? now
                                : (ageSec >= cooldown ? now.AddSeconds(sweepWaitSec) : latestTouch.AddSeconds(cooldown));
                            if (_pending.TryAdd(norm, new PendingWorkItem
                            {
                                FullPath = full,
                                LastEventAt = latestTouch,
                                NextDueAt = due,
                                RetryCount = 0,
                                LastObservedSize = (fsi is FileInfo) ? ((FileInfo)fsi).Length : 0
                            }))
                            {
                                queuedAny = true;
                            }
                        }
                        catch (Exception diagEx) { DiagLog.Swallow("AutoWatcherDaemon.RunLifecycleSweep", diagEx); }
                    }
                }
            }

            // 2. Unified single-source-of-truth stray-icon detection (BOTH disk icons AND Shell virtual icons!)
            if (_engine.Config.AutoWatch.AutoPositionNewIcons && IsGenerationActive(myGen))
            {
                try
                {
                    var strayReport = _engine.FindStrayDesktopItems(watchedDirs);
                    foreach (string full in strayReport.StrayDiskPaths)
                    {
                        if (ShouldIgnorePath(full)) continue;
                        string norm = NormalizePath(full);
                        DateTime dndUntil;
                        if (_userPulledBackUntil.TryGetValue(norm, out dndUntil) && now < dndUntil) continue;

                        bool isProtectedSkipped;
                        lock (_stateLock) { isProtectedSkipped = _protectedSkip.Contains(norm); }
                        if (isProtectedSkipped || _pending.ContainsKey(norm)) continue;

                        DateTime lastWrite = now;
                        long len = 0;
                        try
                        {
                            if (File.Exists(full)) { var fi = new FileInfo(full); lastWrite = fi.LastWriteTime; len = fi.Length; }
                            else if (Directory.Exists(full)) { lastWrite = new DirectoryInfo(full).LastWriteTime; }
                        }
                        catch (Exception diagEx) { DiagLog.Swallow("AutoWatcherDaemon.RunLifecycleSweep", diagEx); }

                        if (_pending.TryAdd(norm, new PendingWorkItem
                        {
                            FullPath = full,
                            LastEventAt = now,
                            NextDueAt = forceImmediate ? now : now.AddSeconds(sweepWaitSec),
                            RetryCount = 0,
                            LastObservedSize = len
                        }))
                        {
                            queuedAny = true;
                        }
                    }

                    if (strayReport.StrayVirtualLabels.Count > 0)
                    {
                        lock (_stateLock)
                        {
                            _pendingVirtualRelayout = true;
                            _pendingVirtualCount = strayReport.StrayVirtualLabels.Count;
                            _virtualRelayoutDueAt = forceImmediate ? now : now.AddSeconds(sweepWaitSec);
                        }
                        queuedAny = true;
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("AutoWatcherDaemon.RunLifecycleSweep", diagEx); }
            }

            PruneExpiredTrackingMaps(now, liveNorm);

            if (!IsGenerationActive(myGen)) return;

            if (queuedAny || !_pending.IsEmpty || _pendingVirtualRelayout)
            {
                if (forceImmediate)
                {
                    PublishStatus(string.Format("{0:HH:mm:ss} {1}发现待归位项目，正在整理...", DateTime.Now, reason), true);
                }
                ArmOneShotTimer();
            }
            else
            {
                // Transparent status update even when 0 items needed moving -> user always gets immediate confirmation!
                PublishStatus(string.Format("{0:HH:mm:ss} {1}完成：桌面全部就位 · 空闲休眠 (0% CPU)", DateTime.Now, reason), true);
            }
        }

        /// <summary>
        /// Arms the single One-Shot Timer strictly to the earliest due timestamp across _pending & virtual relayout.
        /// When completely empty, disarms to Timeout.Infinite -> ZERO idle wakes!
        /// </summary>
        private void ArmOneShotTimer(int minDelayMs = 0)
        {
            var t = _oneShotTimer;
            if (t == null || !_engine.Config.AutoWatch.Enabled) return;

            DateTime earliest = DateTime.MaxValue;
            foreach (var kv in _pending)
            {
                if (kv.Value.NextDueAt < earliest) earliest = kv.Value.NextDueAt;
            }
            lock (_stateLock)
            {
                if (_pendingVirtualRelayout && _virtualRelayoutDueAt < earliest)
                    earliest = _virtualRelayoutDueAt;
            }

            if (earliest == DateTime.MaxValue)
            {
                if (minDelayMs > 0)
                {
                    try { t.Change(minDelayMs, Timeout.Infinite); } catch (Exception diagEx) { DiagLog.Swallow("AutoWatcherDaemon.ArmOneShotTimer", diagEx); }
                    return;
                }
                try { t.Change(Timeout.Infinite, Timeout.Infinite); } catch (Exception diagEx) { DiagLog.Swallow("AutoWatcherDaemon.ArmOneShotTimer", diagEx); }
                return;
            }

            int delayMs = (int)Math.Ceiling((earliest - DateTime.Now).TotalMilliseconds);
            if (delayMs < 150) delayMs = 150;
            if (minDelayMs > delayMs) delayMs = minDelayMs;
            if (delayMs > 600000) delayMs = 600000;
            try { t.Change(delayMs, Timeout.Infinite); } catch (Exception diagEx) { DiagLog.Swallow("AutoWatcherDaemon.ArmOneShotTimer", diagEx); }
        }

        private static long TryGetFileLength(string path)
        {
            try { return File.Exists(path) ? new FileInfo(path).Length : 0; }
            catch { return 0; }
        }

        internal void DeferPendingItemsForZoneInteraction(List<DesktopItem> icons, bool virtualRelayout, int virtualCount, int delaySeconds = 3)
        {
            DateTime now = DateTime.Now;
            DateTime deferUntil = now.AddSeconds(Math.Max(1, delaySeconds));
            if (icons != null)
            {
                for (int i = 0; i < icons.Count; i++)
                {
                    var it = icons[i];
                    if (it == null || string.IsNullOrEmpty(it.FullPath)) continue;
                    string norm = NormalizePath(it.FullPath);
                    _pending.AddOrUpdate(
                        norm,
                        delegate
                        {
                            return new PendingWorkItem
                            {
                                FullPath = it.FullPath,
                                LastEventAt = now,
                                NextDueAt = deferUntil,
                                RetryCount = 0,
                                LastObservedSize = TryGetFileLength(it.FullPath)
                            };
                        },
                        delegate(string k, PendingWorkItem existing)
                        {
                            if (existing.NextDueAt < deferUntil) existing.NextDueAt = deferUntil;
                            return existing;
                        });
                }
            }
            if (virtualRelayout)
            {
                lock (_stateLock)
                {
                    _pendingVirtualRelayout = true;
                    if (virtualCount > _pendingVirtualCount) _pendingVirtualCount = virtualCount;
                    if (_virtualRelayoutDueAt == DateTime.MaxValue || _virtualRelayoutDueAt < deferUntil)
                        _virtualRelayoutDueAt = deferUntil;
                }
            }
        }

        private void DeferAllQueuedDueTo(DateTime deferUntil)
        {
            foreach (var kv in _pending)
            {
                if (kv.Value.NextDueAt < deferUntil) kv.Value.NextDueAt = deferUntil;
            }
            lock (_stateLock)
            {
                if (_pendingVirtualRelayout && _virtualRelayoutDueAt < deferUntil)
                    _virtualRelayoutDueAt = deferUntil;
            }
        }

        private void OnOneShotFired(object state)
        {
            OnOneShotFiredAsync(state).SafeFireAndForget("AutoWatcherDaemon.OnOneShotFired");
        }

        private async Task OnOneShotFiredAsync(object state)
        {
            int myGen = Thread.VolatileRead(ref _runGeneration);
            if (!IsGenerationActive(myGen) || (_pending.IsEmpty && !_pendingVirtualRelayout))
            {
                ArmOneShotTimer();
                return;
            }

            long myToken = 0;
            while (true)
            {
                int curGen = Thread.VolatileRead(ref _processingGen);
                if (curGen == 0 || curGen != myGen)
                {
                    if (Interlocked.CompareExchange(ref _processingGen, myGen, curGen) == curGen)
                    {
                        myToken = Interlocked.Increment(ref _processingSeq);
                        Interlocked.Exchange(ref _activeProcessingToken, myToken);
                        break;
                    }
                }
                else
                {
                    // Same generation already processing: re-arm instead of dropping trigger
                    ArmOneShotTimer(250);
                    return;
                }
            }

            try
            {
                if (!IsGenerationActive(myGen)) return;
                PruneExpiredTrackingMaps();

                // Full-screen exclusive D3D game/movie deferral
                if (Win32Desktop.IsFullScreenBusy())
                {
                    DeferAllQueuedDueTo(DateTime.Now.AddSeconds(15));
                    PublishStatus("检测到独占全屏游戏/视频，已静默暂缓守护（退出后自动执行）");
                    return;
                }

                // Interactive zone drag deferral: never touch SysListView32 while user is dragging/snapping a zone frame
                if (ZoneFrameWindow.AnyInteracting)
                {
                    DeferAllQueuedDueTo(DateTime.Now.AddSeconds(3));
                    PublishStatus("检测到正在拖动桌面分区，已延后 3 秒整理");
                    return;
                }

                DateTime now = DateTime.Now;
                var candidates = new List<PendingWorkItem>();
                foreach (var kv in _pending.ToArray())
                {
                    if (kv.Value.NextDueAt <= now.AddMilliseconds(250))
                    {
                        PendingWorkItem item;
                        if (_pending.TryRemove(kv.Key, out item))
                            candidates.Add(item);
                    }
                }

                bool runVirtualRelayout = false;
                int virtualRelayoutCount = 0;
                lock (_stateLock)
                {
                    if (_pendingVirtualRelayout && _virtualRelayoutDueAt <= now.AddMilliseconds(250))
                    {
                        runVirtualRelayout = true;
                        virtualRelayoutCount = _pendingVirtualCount;
                        _pendingVirtualRelayout = false;
                        _pendingVirtualCount = 0;
                        _virtualRelayoutDueAt = DateTime.MaxValue;
                    }
                }

                if (candidates.Count == 0 && !runVirtualRelayout) return;

                // Stage 3 & 4: Size/MTime stability + Exclusive Lock verification with Exponential Backoff Retry
                var stableReady = new List<PendingWorkItem>();
                foreach (var c in candidates)
                {
                    if (!IsGenerationActive(myGen)) return;
                    if (!File.Exists(c.FullPath) && !Directory.Exists(c.FullPath)) continue;

                    if (File.Exists(c.FullPath))
                    {
                        long sz1 = TryGetFileLength(c.FullPath);
                        if (sz1 != c.LastObservedSize || (DateTime.Now - c.LastEventAt).TotalSeconds < 1.5)
                        {
                            await Task.Delay(350);
                            if (!IsGenerationActive(myGen)) return;
                            long sz2 = TryGetFileLength(c.FullPath);
                            if (sz2 != sz1)
                            {
                                c.LastObservedSize = sz2;
                                c.LastEventAt = DateTime.Now;
                                c.NextDueAt = DateTime.Now.AddSeconds(GetCooldownSeconds());
                                _pending[NormalizePath(c.FullPath)] = c;
                                continue;
                            }
                        }

                        if (DesktopEngine.IsFileLocked(c.FullPath))
                        {
                            ScheduleBackoffRetry(c);
                            continue;
                        }
                    }

                    stableReady.Add(c);
                }

                if (!IsGenerationActive(myGen)) return;
                if (stableReady.Count == 0 && !runVirtualRelayout) return;

                // O(1) Incremental Inspection for disk items
                var looseToMove = new List<LooseFilePlanItem>();
                var looseZoneByPath = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
                var vacatedZoneIds = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
                var newDesktopIcons = new List<DesktopItem>();
                var preExistingCategoryFolders = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

                foreach (var work in stableReady)
                {
                    string norm = NormalizePath(work.FullPath);
                    var item = _engine.InspectSingleDesktopPath(work.FullPath);
                    if (item == null) continue;

                    if (item.IsProtected || item.IsSelfProject)
                    {
                        lock (_stateLock) { _knownEntries.Add(norm); _protectedSkip.Add(norm); }
                        continue;
                    }

                    if (item.IsLooseFile && _engine.Config.AutoWatch.AutoFolderLooseFiles)
                    {
                        string folder = DesktopEngine.GetLooseFileTargetFolder(item);
                        string folderFull = Path.Combine(_engine.UserDesktopPath, folder);
                        if (Directory.Exists(folderFull)) preExistingCategoryFolders.Add(folder);
                        if (!string.IsNullOrEmpty(item.ZoneId)) looseZoneByPath[norm] = item.ZoneId;

                        looseToMove.Add(new LooseFilePlanItem
                        {
                            ItemId = item.Id,
                            ItemName = item.Name,
                            SourcePath = item.FullPath,
                            TargetFolderName = folder,
                            TargetPath = Path.Combine(folderFull, item.Name),
                            SizeBytes = item.SizeBytes,
                            Selected = true
                        });
                    }
                    else if (_engine.Config.AutoWatch.AutoPositionNewIcons)
                    {
                        lock (_stateLock) { _knownEntries.Add(norm); }
                        newDesktopIcons.Add(item);
                    }
                    else
                    {
                        lock (_stateLock) { _knownEntries.Add(norm); }
                    }
                }

                if (!IsGenerationActive(myGen)) return;

                int movedLooseOk = 0;
                int placedIconsCount = 0;
                int zonesTouched = 0;
                bool anyZoneResized = false;

                // Step A: Move loose files cleanly in 1 coalesced batch transaction
                if (looseToMove.Count > 0)
                {
                    var rec = _engine.ExecuteLooseFileMoves(looseToMove, string.Format("自动守护归类 ({0} 个散落文件)", looseToMove.Count));
                    var newlyCreatedCategoryFolders = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

                    for (int i = 0; i < rec.Entries.Count; i++)
                    {
                        var e = rec.Entries[i];
                        if (e.Ok)
                        {
                            movedLooseOk++;
                            _engine.PruneDeletedPath(e.SourcePath);
                            string srcNorm = NormalizePath(e.SourcePath);
                            string zid;
                            if (looseZoneByPath.TryGetValue(srcNorm, out zid) && !string.IsNullOrEmpty(zid))
                                vacatedZoneIds.Add(zid);
                            string fn = Path.GetFileName(e.SourcePath);
                            if (!string.IsNullOrEmpty(fn)) _recentlyArchivedNames[fn] = DateTime.Now;
                            string targetFolderName = "";
                            try
                            {
                                string parentDir = Path.GetDirectoryName(e.TargetPath);
                                if (!string.IsNullOrEmpty(parentDir)) targetFolderName = Path.GetFileName(parentDir);
                            }
                            catch (Exception diagEx) { DiagLog.Swallow("AutoWatcherDaemon.OnOneShotFired", diagEx); }
                            if (!string.IsNullOrEmpty(targetFolderName) && !preExistingCategoryFolders.Contains(targetFolderName))
                                newlyCreatedCategoryFolders.Add(targetFolderName);
                        }
                        else if (!string.IsNullOrEmpty(e.SourcePath) && File.Exists(e.SourcePath))
                        {
                            var prevWork = stableReady.FirstOrDefault(w => NormalizePath(w.FullPath) == NormalizePath(e.SourcePath));
                            if (prevWork != null) ScheduleBackoffRetry(prevWork);
                        }
                    }

                    if (movedLooseOk > 0 && _engine.Config.AutoWatch.AutoPositionNewIcons && newlyCreatedCategoryFolders.Count > 0)
                    {
                        foreach (string cf in newlyCreatedCategoryFolders)
                        {
                            string cfPath = Path.Combine(_engine.UserDesktopPath, cf);
                            string cfNorm = NormalizePath(cfPath);
                            PendingWorkItem dup;
                            _pending.TryRemove(cfNorm, out dup);
                            lock (_stateLock) { _knownEntries.Add(cfNorm); }
                            var cfItem = _engine.InspectSingleDesktopPath(cfPath);
                            if (cfItem != null) newDesktopIcons.Add(cfItem);
                        }
                    }
                }

                if (!IsGenerationActive(myGen)) return;

                // Step B: Place newly arrived / stray disk icons AND/OR stray Shell virtual icons,
                // OR compact vacated zone(s) when loose files moved out into an existing 【...】 folder so ZERO empty holes remain!
                if (_engine.Config.AutoWatch.AutoPositionNewIcons && (newDesktopIcons.Count > 0 || runVirtualRelayout))
                {
                    // Wait up to 2.0s for Explorer SysListView32 to render new disk icon(s) before issuing LVM_SETITEMPOSITION
                    if (newDesktopIcons.Count > 0)
                    {
                        for (int w = 0; w < 8; w++)
                        {
                            if (!IsGenerationActive(myGen)) return;
                            var live = Win32Desktop.ReadNativeDesktopIcons();
                            if (live.Count > 0)
                            {
                                var lblSet = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
                                foreach (var ic in live)
                                {
                                    string l = (ic.Label ?? "").Trim();
                                    if (!string.IsNullOrEmpty(l)) lblSet.Add(l);
                                    string ln = Path.GetFileNameWithoutExtension(l);
                                    if (!string.IsNullOrEmpty(ln)) lblSet.Add(ln.Trim());
                                }
                                bool allRendered = newDesktopIcons.All(x =>
                                    lblSet.Contains((x.DisplayName ?? "").Trim()) ||
                                    lblSet.Contains((x.Name ?? "").Trim()) ||
                                    lblSet.Contains(Path.GetFileNameWithoutExtension(x.Name ?? "").Trim()));
                                if (allRendered) break;
                            }
                            await Task.Delay(250);
                        }
                    }

                    if (!IsGenerationActive(myGen)) return;

                    if (ZoneFrameWindow.AnyInteracting)
                    {
                        DeferPendingItemsForZoneInteraction(newDesktopIcons, runVirtualRelayout, virtualRelayoutCount, 3);
                        PublishStatus("检测到正在拖动桌面分区，已延后 3 秒排布图标");
                    }
                    else if (runVirtualRelayout)
                    {
                        // Stray Shell virtual icons (e.g. 此电脑/回收站/紫鸟) require refreshing virtual items in snapshot + full collision-free layout
                        await _engine.ScanAsync();
                        if (!IsGenerationActive(myGen)) return;
                        if (ZoneFrameWindow.AnyInteracting)
                        {
                            DeferPendingItemsForZoneInteraction(newDesktopIcons, true, virtualRelayoutCount, 3);
                        }
                        else
                        {
                            bool blocked;
                            _engine.ApplyZonesToNativeDesktop(out blocked);
                            placedIconsCount = newDesktopIcons.Count + virtualRelayoutCount;
                            zonesTouched = Math.Max(1, _engine.GetZonesSnapshot().Count);
                        }
                    }
                    else
                    {
                        if (_engine.LatestSnapshot == null)
                        {
                            await _engine.ScanAsync();
                            if (!IsGenerationActive(myGen)) return;
                        }
                        if (ZoneFrameWindow.AnyInteracting)
                        {
                            DeferPendingItemsForZoneInteraction(newDesktopIcons, vacatedZoneIds.Count > 0, 0, 3);
                        }
                        else
                        {
                            zonesTouched = _engine.PlaceItemsIncrementally(newDesktopIcons, out anyZoneResized, vacatedZoneIds.Count > 0 ? vacatedZoneIds : null);
                            if (zonesTouched > 0) placedIconsCount = newDesktopIcons.Count;
                        }
                    }
                }
                else if (movedLooseOk > 0 && _engine.Config.AutoWatch.AutoPositionNewIcons && vacatedZoneIds.Count > 0)
                {
                    // Wait briefly for Explorer to remove the archived file icons from SysListView32, then compact ONLY the vacated zone(s)!
                    await Task.Delay(350);
                    if (!IsGenerationActive(myGen)) return;
                    if (ZoneFrameWindow.AnyInteracting)
                    {
                        DeferPendingItemsForZoneInteraction(null, true, 0, 3);
                    }
                    else
                    {
                        if (_engine.LatestSnapshot == null)
                        {
                            await _engine.ScanAsync();
                            if (!IsGenerationActive(myGen)) return;
                        }
                        if (ZoneFrameWindow.AnyInteracting)
                        {
                            DeferPendingItemsForZoneInteraction(null, true, 0, 3);
                        }
                        else
                        {
                            _engine.CompactZonesAfterRemoval(vacatedZoneIds);
                        }
                    }
                }

                // Unified combined summary & toast covering BOTH loose files AND desktop/virtual icons!
                if (movedLooseOk > 0 || placedIconsCount > 0)
                {
                    var parts = new List<string>();
                    if (movedLooseOk > 0) parts.Add(string.Format("归类 {0} 个散落文件", movedLooseOk));
                    if (placedIconsCount > 0) parts.Add(string.Format("排入 {0} 个桌面图标（更新 {1} 区）", placedIconsCount, Math.Max(1, zonesTouched)));
                    string joined = string.Join("，", parts);

                    PublishStatus(string.Format("{0:HH:mm:ss} 已{1} · 空闲休眠 (0% CPU)", DateTime.Now, joined), true);
                    if (_onNotify != null) _onNotify("后台守护已自动" + joined);
                    if (_onSyncAfterWork != null) _onSyncAfterWork();
                }
            }
            catch (Exception ex)
            {
                PublishStatus("守护检查异常：" + ex.Message, true);
            }
            finally
            {
                if (myToken != 0 && Interlocked.CompareExchange(ref _activeProcessingToken, 0, myToken) == myToken)
                {
                    Interlocked.CompareExchange(ref _processingGen, 0, myGen);
                }
                // Re-arm strictly for remaining items, OR disarm to Timeout.Infinite (0% CPU!) if empty!
                if (IsGenerationActive(myGen))
                {
                    ArmOneShotTimer();
                }
            }
        }

        private void ScheduleBackoffRetry(PendingWorkItem item)
        {
            if (item.RetryCount >= RetryBackoffSeconds.Length)
            {
                PublishStatus(string.Format("「{0}」长期被占用，已暂停自动移动", Path.GetFileName(item.FullPath)), true);
                return;
            }
            int waitSec = Math.Max(GetCooldownSeconds(), RetryBackoffSeconds[item.RetryCount]);
            item.RetryCount++;
            item.NextDueAt = DateTime.Now.AddSeconds(waitSec);
            _pending[NormalizePath(item.FullPath)] = item;
        }

        public void Dispose()
        {
            Stop();
        }
    }
}
