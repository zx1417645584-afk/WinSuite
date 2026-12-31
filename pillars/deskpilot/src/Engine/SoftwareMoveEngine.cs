using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;
using System.Threading.Tasks;
using System.Web.Script.Serialization;

namespace DeskPilot
{
    public class MoveDriveInfo
    {
        public string RootPath { get; set; }     // e.g. "D:\"
        public string VolumeLabel { get; set; }
        public string DriveFormat { get; set; }  // e.g. "NTFS"
        public long TotalBytes { get; set; }
        public long FreeBytes { get; set; }
        public bool IsSystemDrive { get; set; }
    }

    public class MovableAppInfo
    {
        public string AppId { get; set; }
        public string DisplayName { get; set; }
        public string DisplayVersion { get; set; }
        public string Publisher { get; set; }
        public string DisplayIcon { get; set; }
        public bool HasIconFile { get; set; }
        public string SourceDir { get; set; }
        public string SourceDrive { get; set; }
        public long SizeBytes { get; set; }
        public int FileCount { get; set; }
        public bool RequiresAdmin { get; set; }
        public InstalledAppInfo SourceApp { get; set; }
    }

    public class SoftwareMoveRecord
    {
        public string Id { get; set; }
        public string AppId { get; set; }
        public string AppName { get; set; }
        public string Publisher { get; set; }
        public string DisplayIcon { get; set; }
        public string SourceDir { get; set; }
        public string TargetDir { get; set; }
        public long SizeBytes { get; set; }
        public int FileCount { get; set; }
        public string MovedAtUtc { get; set; }
        public bool JunctionHealthy { get; set; }
    }

    public class SoftwareMoveProgress
    {
        public string Stage { get; set; }
        public int FilesDone { get; set; }
        public int TotalFiles { get; set; }
        public long BytesDone { get; set; }
        public long TotalBytes { get; set; }
    }

    public class SoftwareMoveResult
    {
        public bool Ok { get; set; }
        public bool UacCancelled { get; set; }
        public string ErrorMessage { get; set; }
        public string WarningMessage { get; set; }
        public int FilesMoved { get; set; }
        public long BytesMoved { get; set; }
        public SoftwareMoveRecord Record { get; set; }
    }

    public class ElevatedMovePlan
    {
        public string Action { get; set; }       // "move" | "undo"
        public string AppId { get; set; }
        public string AppName { get; set; }
        public string Publisher { get; set; }
        public string DisplayIcon { get; set; }
        public string SourceDir { get; set; }
        public string TargetDir { get; set; }
        public string RecordId { get; set; }
        public string LedgerPath { get; set; }
        public List<int> ProcessIdsToKill { get; set; }

        public ElevatedMovePlan()
        {
            ProcessIdsToKill = new List<int>();
        }
    }

    /// <summary>
    /// Transactional NTFS Software Relocation Engine ("软件搬家 + 一键回退"):
    /// - Strictly filters out OS components, drivers, security software, UWP, shared parent folders & DeskPilot itself.
    /// - Copies with full file-count & byte-size verification before touching the source folder.
    /// - Atomically renames source -> backup, creates a native Win32 NTFS Directory Junction (zero cmd.exe black window),
    ///   verifies resolution, then cleans up backup and records the move in %AppData%\DeskPilot\software-moves.json.
    /// - Automatically rolls back on ANY failure so the original software is never left broken.
    /// - Delegates Program Files / ACL-protected moves to zero-restart --elevated-move UAC helper.
    /// </summary>
    public static partial class SoftwareMoveEngine
    {
        private const string MovedFolderContainerName = "DeskPilotMovedApps";
        private const long MinSafetyFreeMarginBytes = 256L * 1024L * 1024L; // 256 MB safety margin

        private static readonly string[] ProtectedAppKeywords = new[]
        {
            "windows defender", "microsoft visual c++", "microsoft .net", "windows sdk",
            "windows driver", "nvidia graphics", "nvidia physx", "amd software", "intel graphics",
            "realtek", "360", "火绒", "huorong", "kaspersky", "eset", "bitdefender", "avast",
            "mcafee", "norton", "malwarebytes", "vmware", "virtualbox", "docker", "wsl",
            "onedrive", "microsoft edge", "microsoft office", "microsoft 365", "deskpilot",
            "antivirus", "security", "杀毒", "卫士", "安全中心", "驱动", "hyper-v", "vanguard", "easyanticheat"
        };

        private static readonly HashSet<string> ProtectedTopDirNames = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            "windows", "system32", "syswow64", "program files", "program files (x86)", "programdata",
            "users", "public", "default", "appdata", "local", "roaming", "locallow", "programs",
            "common files", "windowsapps", "microsoft", "adobe", "google", "tencent", "valve",
            "nvidia corporation", "intel", "amd", "steam", "steamapps", "common", "temp", "tmp",
            "desktop", "documents", "downloads", "pictures", "videos", "music", "system volume information",
            "$recycle.bin", "recovery", "perflogs"
        };

        public static string GetDefaultLedgerPath()
        {
            string roaming = Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData);
            string dir = !string.IsNullOrEmpty(roaming)
                ? Path.Combine(roaming, "DeskPilot")
                : Path.Combine(AppContext.BaseDirectory, "data");
            return Path.Combine(dir, "software-moves.json");
        }

        public static string GetSystemDriveRoot()
        {
            string winDir = Environment.GetFolderPath(Environment.SpecialFolder.Windows);
            string root = !string.IsNullOrEmpty(winDir) ? Path.GetPathRoot(winDir) : "";
            return string.IsNullOrEmpty(root) ? @"C:\" : root;
        }

        public static List<MoveDriveInfo> GetFixedDrives()
        {
            var list = new List<MoveDriveInfo>();
            string sysRoot = GetSystemDriveRoot();
            try
            {
                foreach (var d in DriveInfo.GetDrives())
                {
                    try
                    {
                        if (!d.IsReady || d.DriveType != DriveType.Fixed) continue;
                        list.Add(new MoveDriveInfo
                        {
                            RootPath = d.RootDirectory.FullName,
                            VolumeLabel = string.IsNullOrWhiteSpace(d.VolumeLabel) ? "本地磁盘" : d.VolumeLabel.Trim(),
                            DriveFormat = d.DriveFormat ?? "",
                            TotalBytes = d.TotalSize,
                            FreeBytes = d.AvailableFreeSpace,
                            IsSystemDrive = string.Equals(d.RootDirectory.FullName, sysRoot, StringComparison.OrdinalIgnoreCase)
                        });
                    }
                    catch (Exception diagEx) { DiagLog.Swallow("SoftwareMoveEngine.GetFixedDrives", diagEx); }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("SoftwareMoveEngine.GetFixedDrives", diagEx); }
            return list;
        }

        public static List<SoftwareMoveRecord> LoadMoveRecords(string ledgerPath = null)
        {
            string path = string.IsNullOrEmpty(ledgerPath) ? GetDefaultLedgerPath() : ledgerPath;
            var records = JsonStore.Load<List<SoftwareMoveRecord>>(path) ?? new List<SoftwareMoveRecord>();
            foreach (var r in records)
            {
                r.JunctionHealthy = !string.IsNullOrEmpty(r.SourceDir)
                    && !string.IsNullOrEmpty(r.TargetDir)
                    && IsDirectoryJunction(r.SourceDir)
                    && Directory.Exists(r.TargetDir);
            }
            return records;
        }

        private static void SaveMoveRecords(List<SoftwareMoveRecord> records, string ledgerPath = null)
        {
            string path = string.IsNullOrEmpty(ledgerPath) ? GetDefaultLedgerPath() : ledgerPath;
            string dir = Path.GetDirectoryName(path);
            if (!string.IsNullOrEmpty(dir)) Directory.CreateDirectory(dir);
            JsonStore.Save(path, records ?? new List<SoftwareMoveRecord>());
        }

        public static Task<Tuple<List<MovableAppInfo>, List<SoftwareMoveRecord>, List<MoveDriveInfo>>> ScanMovableAppsAsync(
            List<InstalledAppInfo> cachedInstalledApps = null,
            CancellationToken token = default(CancellationToken),
            string ledgerPath = null)
        {
            return Task.Run(async delegate
            {
                var drives = GetFixedDrives();
                var records = LoadMoveRecords(ledgerPath);
                var movedSourceSet = new HashSet<string>(
                    records.Where(r => !string.IsNullOrEmpty(r.SourceDir))
                           .Select(r => NormalizeDir(r.SourceDir)),
                    StringComparer.OrdinalIgnoreCase);

                var installed = (cachedInstalledApps != null && cachedInstalledApps.Count > 0)
                    ? cachedInstalledApps.ToList()
                    : await UninstallerEngine.ScanInstalledAppsAsync(false, token);

                token.ThrowIfCancellationRequested();

                string sysDrive = GetSystemDriveRoot();
                var candidates = new List<MovableAppInfo>();
                var seenDirs = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

                foreach (var app in installed)
                {
                    if (token.IsCancellationRequested) break;
                    if (app == null || app.IsUwp || app.IsGhostEntry) continue;
                    if (IsProtectedAppName(app.DisplayName, app.Publisher)) continue;

                    string dir = ResolveDedicatedInstallDir(app);
                    if (string.IsNullOrEmpty(dir)) continue;

                    string normDir = NormalizeDir(dir);
                    if (!seenDirs.Add(normDir)) continue;
                    if (movedSourceSet.Contains(normDir)) continue;

                    string reason;
                    if (!IsSafeMovableDirectory(normDir, out reason)) continue;

                    // Prioritize apps currently on the system drive (typically C:\) so users immediately see C-drive hogs
                    string driveRoot = Path.GetPathRoot(normDir) ?? "";
                    if (!string.Equals(driveRoot, sysDrive, StringComparison.OrdinalIgnoreCase))
                        continue;

                    candidates.Add(new MovableAppInfo
                    {
                        AppId = app.Id,
                        DisplayName = app.DisplayName,
                        DisplayVersion = app.DisplayVersion,
                        Publisher = app.Publisher,
                        DisplayIcon = app.DisplayIcon,
                        HasIconFile = app.HasIconFile,
                        SourceDir = normDir,
                        SourceDrive = driveRoot,
                        SizeBytes = app.EstimatedSizeBytes,
                        RequiresAdmin = !CanWriteToParentDirectory(normDir),
                        SourceApp = app
                    });
                }

                // Measure real directory sizes in parallel via Rust NativeScanInterop (bounded to 4 threads)
                var parallelOpts = new ParallelOptions { MaxDegreeOfParallelism = 4, CancellationToken = token };
                try
                {
                    Parallel.ForEach(candidates, parallelOpts, delegate(MovableAppInfo item)
                    {
                        token.ThrowIfCancellationRequested();
                        long bytes;
                        int files;
                        MeasureDirectoryFast(item.SourceDir, out files, out bytes, token);
                        if (bytes > 0) item.SizeBytes = bytes;
                        item.FileCount = files;
                    });
                }
                catch (OperationCanceledException)
                {
                    token.ThrowIfCancellationRequested();
                }

                // Filter out tiny stubs (< 5 MB) and sort largest first
                var result = candidates
                    .Where(c => c.SizeBytes >= 5L * 1024L * 1024L)
                    .OrderByDescending(c => c.SizeBytes)
                    .ToList();

                return Tuple.Create(result, records, drives);
            });
        }

        private static string ResolveDedicatedInstallDir(InstalledAppInfo app)
        {
            if (app == null) return "";
            if (!string.IsNullOrEmpty(app.InstallLocation) && Directory.Exists(app.InstallLocation))
            {
                string r;
                if (IsSafeMovableDirectory(app.InstallLocation, out r))
                    return app.InstallLocation;
            }
            string inferred = UninstallerEngine.InferSafeAppDirectory(app);
            if (!string.IsNullOrEmpty(inferred) && Directory.Exists(inferred))
                return inferred;
            return "";
        }

        public static bool IsProtectedAppName(string displayName, string publisher)
        {
            string combined = ((displayName ?? "") + " " + (publisher ?? "")).ToLowerInvariant();
            if (string.IsNullOrWhiteSpace(combined)) return false;
            for (int i = 0; i < ProtectedAppKeywords.Length; i++)
            {
                if (combined.Contains(ProtectedAppKeywords[i]))
                    return true;
            }
            return false;
        }

        public static bool IsSafeMovableDirectory(string dir, out string rejectReason)
        {
            rejectReason = "";
            if (string.IsNullOrWhiteSpace(dir))
            {
                rejectReason = "目录路径为空";
                return false;
            }
            try
            {
                string full = NormalizeDir(dir);
                if (!Directory.Exists(full))
                {
                    rejectReason = "源目录不存在";
                    return false;
                }
                if (IsDirectoryJunction(full))
                {
                    rejectReason = "该目录已是软链接/已搬家";
                    return false;
                }

                string root = Path.GetPathRoot(full) ?? "";
                if (string.IsNullOrEmpty(root) || full.Length <= root.Length)
                {
                    rejectReason = "禁止迁移磁盘根目录";
                    return false;
                }

                // Source volume MUST be NTFS for Directory Junction support
                try
                {
                    var di = new DriveInfo(root);
                    if (!di.IsReady || !string.Equals(di.DriveFormat, "NTFS", StringComparison.OrdinalIgnoreCase))
                    {
                        rejectReason = "源分区非 NTFS 文件系统，无法创建目录联接";
                        return false;
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("SoftwareMoveEngine.CheckNtfs", diagEx); }

                string[] parts = full.Split(new[] { '\\' }, StringSplitOptions.RemoveEmptyEntries);
                if (parts.Length < 3)
                {
                    rejectReason = "禁止迁移一级顶层目录（如 C:\\Program Files）";
                    return false;
                }

                string leaf = parts[parts.Length - 1];
                if (ProtectedTopDirNames.Contains(leaf))
                {
                    rejectReason = "禁止迁移系统或公共共享父目录：" + leaf;
                    return false;
                }

                string winDir = NormalizeDir(Environment.GetFolderPath(Environment.SpecialFolder.Windows) ?? "");
                if (!string.IsNullOrEmpty(winDir) && IsPathSameOrChild(full, winDir))
                {
                    rejectReason = "禁止迁移 Windows 系统目录";
                    return false;
                }

                string progData = NormalizeDir(Environment.GetFolderPath(Environment.SpecialFolder.CommonApplicationData) ?? "");
                if (!string.IsNullOrEmpty(progData) && IsPathSameOrChild(full, progData))
                {
                    rejectReason = "禁止迁移 ProgramData 系统公共数据目录";
                    return false;
                }

                if (full.IndexOf(@"\WindowsApps", StringComparison.OrdinalIgnoreCase) >= 0)
                {
                    rejectReason = "禁止迁移受系统保护的商店应用目录";
                    return false;
                }

                string selfDir = NormalizeDir(AppContext.BaseDirectory);
                if (!string.IsNullOrEmpty(selfDir) && (IsPathSameOrChild(full, selfDir) || IsPathSameOrChild(selfDir, full)))
                {
                    rejectReason = "禁止迁移 DeskPilot 自身目录";
                    return false;
                }

                return true;
            }
            catch (Exception ex)
            {
                rejectReason = ex.Message;
                return false;
            }
        }

        public static List<Tuple<int, string, string>> FindProcessesUsingDirectory(string dir, InstalledAppInfo app = null)
        {
            var found = new Dictionary<int, Tuple<int, string, string>>();
            if (app != null)
            {
                foreach (var p in UninstallerEngine.FindRunningAppProcesses(app))
                    found[p.Item1] = p;
            }

            if (!string.IsNullOrEmpty(dir))
            {
                string prefix = NormalizeDir(dir).ToLowerInvariant() + "\\";
                int selfPid = Process.GetCurrentProcess().Id;
                try
                {
                    foreach (var p in Process.GetProcesses())
                    {
                        try
                        {
                            if (p.Id <= 4 || p.Id == selfPid || found.ContainsKey(p.Id)) continue;
                            string exe = "";
                            try { exe = p.MainModule != null ? (p.MainModule.FileName ?? "") : ""; } catch (Exception diagEx) { DiagLog.Swallow("SoftwareMoveEngine.ReadMainModule", diagEx); }
                            if (!string.IsNullOrEmpty(exe) && exe.ToLowerInvariant().StartsWith(prefix))
                                found[p.Id] = Tuple.Create(p.Id, p.ProcessName, exe);
                        }
                        catch (Exception diagEx) { DiagLog.Swallow("SoftwareMoveEngine.InspectProcess", diagEx); }
                        finally
                        {
                            try { p.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("SoftwareMoveEngine.DisposeProcess", diagEx); }
                        }
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("SoftwareMoveEngine.FindProcessesUsingDirectory", diagEx); }
            }
            return found.Values.ToList();
        }

        public static string BuildTargetDirectoryPath(string targetDriveRoot, string appName, string sourceDir)
        {
            string drive = (targetDriveRoot ?? "").Trim();
            if (drive.Length == 1) drive += @":\";
            else if (drive.Length == 2 && drive[1] == ':') drive += @"\";

            string baseFolder = Path.Combine(drive, MovedFolderContainerName);
            string rawName = !string.IsNullOrWhiteSpace(appName) ? appName : Path.GetFileName(NormalizeDir(sourceDir));
            string safeName = SanitizeFolderName(rawName);
            string candidate = Path.Combine(baseFolder, safeName);

            int suffix = 2;
            while (Directory.Exists(candidate) || File.Exists(candidate))
            {
                candidate = Path.Combine(baseFolder, safeName + "_" + suffix);
                suffix++;
            }
            return candidate;
        }

        public static Task<SoftwareMoveResult> MoveAppAsync(
            MovableAppInfo app,
            string targetDriveRoot,
            IEnumerable<int> processIdsToKill = null,
            Action<SoftwareMoveProgress> onProgress = null,
            string ledgerPath = null)
        {
            return Task.Run(delegate
            {
                if (app == null) return new SoftwareMoveResult { Ok = false, ErrorMessage = "无效的软件对象" };
                string targetDir = BuildTargetDirectoryPath(targetDriveRoot, app.DisplayName, app.SourceDir);
                return MoveDirectoryTransactional(
                    app.AppId,
                    app.DisplayName,
                    app.Publisher,
                    app.DisplayIcon,
                    app.SourceDir,
                    targetDir,
                    processIdsToKill,
                    onProgress,
                    ledgerPath,
                    requireDifferentDrive: true,
                    freeSpaceMarginBytes: MinSafetyFreeMarginBytes);
            });
        }

        public static Task<SoftwareMoveResult> UndoMoveAsync(
            SoftwareMoveRecord record,
            IEnumerable<int> processIdsToKill = null,
            Action<SoftwareMoveProgress> onProgress = null,
            string ledgerPath = null)
        {
            return Task.Run(delegate
            {
                if (record == null) return new SoftwareMoveResult { Ok = false, ErrorMessage = "无效的搬家记录" };
                return UndoDirectoryTransactional(
                    record,
                    processIdsToKill,
                    onProgress,
                    ledgerPath,
                    freeSpaceMarginBytes: MinSafetyFreeMarginBytes);
            });
        }

        internal static SoftwareMoveResult MoveDirectoryTransactional(
            string appId,
            string appName,
            string publisher,
            string displayIcon,
            string sourceDir,
            string targetDir,
            IEnumerable<int> processIdsToKill,
            Action<SoftwareMoveProgress> onProgress,
            string ledgerPath,
            bool requireDifferentDrive,
            long freeSpaceMarginBytes)
        {
            string reject;
            if (!IsSafeMovableDirectory(sourceDir, out reject))
                return new SoftwareMoveResult { Ok = false, ErrorMessage = reject };

            string normSrc = NormalizeDir(sourceDir);
            string normDst = NormalizeDir(targetDir);

            if (IsPathSameOrChild(normDst, normSrc) || IsPathSameOrChild(normSrc, normDst))
                return new SoftwareMoveResult { Ok = false, ErrorMessage = "目标目录不能与源目录重合或互为父子目录" };

            string srcRoot = Path.GetPathRoot(normSrc) ?? "";
            string dstRoot = Path.GetPathRoot(normDst) ?? "";
            if (requireDifferentDrive && string.Equals(srcRoot, dstRoot, StringComparison.OrdinalIgnoreCase))
                return new SoftwareMoveResult { Ok = false, ErrorMessage = "目标磁盘与软件当前所在磁盘相同，请选择其他盘符" };

            if (Directory.Exists(normDst) || File.Exists(normDst))
                return new SoftwareMoveResult { Ok = false, ErrorMessage = "目标路径已存在：" + normDst };

            // Measure exact source size & verify target free space
            int expectedFiles;
            long expectedBytes;
            MeasureDirectoryExact(normSrc, out expectedFiles, out expectedBytes);
            if (!HasEnoughFreeSpace(dstRoot, expectedBytes + freeSpaceMarginBytes, out long freeBytes))
            {
                return new SoftwareMoveResult
                {
                    Ok = false,
                    ErrorMessage = string.Format("目标磁盘 {0} 剩余空间不足（需要约 {1}，当前仅剩 {2}）",
                        dstRoot, FormatUtil.FormatBytes(expectedBytes + freeSpaceMarginBytes), FormatUtil.FormatBytes(freeBytes))
                };
            }

            // If Program Files / protected parent dir needs admin and we aren't elevated, delegate to --elevated-move helper!
            bool needsAdmin = !CanWriteToParentDirectory(normSrc) || !CanWriteToParentDirectory(normDst);
            if (needsAdmin && !UninstallerEngine.IsRunningAsAdministrator())
            {
                var plan = new ElevatedMovePlan
                {
                    Action = "move",
                    AppId = appId ?? "",
                    AppName = appName ?? Path.GetFileName(normSrc),
                    Publisher = publisher ?? "",
                    DisplayIcon = displayIcon ?? "",
                    SourceDir = normSrc,
                    TargetDir = normDst,
                    LedgerPath = string.IsNullOrEmpty(ledgerPath) ? GetDefaultLedgerPath() : ledgerPath,
                    ProcessIdsToKill = processIdsToKill != null ? processIdsToKill.Distinct().ToList() : new List<int>()
                };
                return InvokeElevatedMoveHelper(plan, onProgress);
            }

            return ExecuteMoveLocalCore(appId, appName, publisher, displayIcon, normSrc, normDst, expectedFiles, expectedBytes, processIdsToKill, onProgress, ledgerPath);
        }

        private static SoftwareMoveResult ExecuteMoveLocalCore(
            string appId,
            string appName,
            string publisher,
            string displayIcon,
            string normSrc,
            string normDst,
            int expectedFiles,
            long expectedBytes,
            IEnumerable<int> processIdsToKill,
            Action<SoftwareMoveProgress> onProgress,
            string ledgerPath)
        {
            // Step 0: Terminate requested running processes cleanly
            if (processIdsToKill != null)
            {
                var pids = processIdsToKill.Distinct().ToList();
                if (pids.Count > 0)
                {
                    ReportProgress(onProgress, "正在关闭占用进程...", 0, expectedFiles, 0, expectedBytes);
                    UninstallerEngine.TerminateAppProcessesAsync(pids).GetAwaiter().GetResult();
                    Thread.Sleep(450);
                }
            }

            string dstParent = Path.GetDirectoryName(normDst);
            if (!string.IsNullOrEmpty(dstParent)) Directory.CreateDirectory(dstParent);

            // Step 1: Copy all files with full byte & count verification
            int copiedFiles = 0;
            long copiedBytes = 0;
            string copyErr;
            var sw = Stopwatch.StartNew();
            if (!CopyDirectoryVerified(normSrc, normDst, expectedFiles, expectedBytes, ref copiedFiles, ref copiedBytes, sw, onProgress, out copyErr))
            {
                TryDeleteDirectoryForce(normDst);
                return new SoftwareMoveResult { Ok = false, ErrorMessage = "文件复制未通过校验（已自动回滚，原软件完好无损）：" + copyErr };
            }

            if (copiedFiles != expectedFiles || copiedBytes != expectedBytes)
            {
                TryDeleteDirectoryForce(normDst);
                return new SoftwareMoveResult
                {
                    Ok = false,
                    ErrorMessage = string.Format("复制完整性校验不一致（预期 {0} 文件 / {1}，实际 {2} 文件 / {3}），已自动取消并清理临时副本。",
                        expectedFiles, FormatUtil.FormatBytes(expectedBytes), copiedFiles, FormatUtil.FormatBytes(copiedBytes))
                };
            }

            // Step 2: Atomic swap (Rename Source -> Backup, then create NTFS Directory Junction Source -> Target)
            ReportProgress(onProgress, "正在建立 NTFS 目录联接...", copiedFiles, expectedFiles, copiedBytes, expectedBytes);
            string backupDir = normSrc + ".dp_move_bak_" + Guid.NewGuid().ToString("N").Substring(0, 8);
            try
            {
                Directory.Move(normSrc, backupDir);
            }
            catch (Exception ex)
            {
                TryDeleteDirectoryForce(normDst);
                return new SoftwareMoveResult
                {
                    Ok = false,
                    ErrorMessage = "源目录仍被后台进程或系统服务锁定，无法切换（已自动回滚，原软件完好无损）：" + ex.Message
                };
            }

            int junctionErrCode;
            if (!CreateDirectoryJunction(normSrc, normDst, out junctionErrCode) || !VerifyJunctionReadable(normSrc))
            {
                // Full rollback: remove broken junction if any, restore original directory immediately, delete target copy
                try { if (IsDirectoryJunction(normSrc)) RemoveJunctionOnly(normSrc); else if (Directory.Exists(normSrc)) Directory.Delete(normSrc, false); } catch (Exception diagEx) { DiagLog.Swallow("SoftwareMoveEngine.RollbackRemoveJunction", diagEx); }
                try { if (Directory.Exists(backupDir) && !Directory.Exists(normSrc)) Directory.Move(backupDir, normSrc); } catch (Exception diagEx) { DiagLog.Swallow("SoftwareMoveEngine.RollbackRestoreBackup", diagEx); }
                TryDeleteDirectoryForce(normDst);
                return new SoftwareMoveResult
                {
                    Ok = false,
                    ErrorMessage = "创建 NTFS 目录联接失败（错误码 " + junctionErrCode + "），已自动还原原目录。"
                };
            }

            // Step 3: Junction is verified live! Clean up backup copy on source drive & persist ledger atomically
            ReportProgress(onProgress, "正在释放原盘空间...", copiedFiles, expectedFiles, copiedBytes, expectedBytes);
            string warning = "";
            if (!TryDeleteDirectoryForce(backupDir))
            {
                warning = "搬家与联接已成功生效，但旧备份目录残留少量锁定文件，重启后可手动删除：" + backupDir;
            }

            var rec = new SoftwareMoveRecord
            {
                Id = Guid.NewGuid().ToString("N"),
                AppId = appId ?? "",
                AppName = string.IsNullOrWhiteSpace(appName) ? Path.GetFileName(normSrc) : appName,
                Publisher = publisher ?? "",
                DisplayIcon = displayIcon ?? "",
                SourceDir = normSrc,
                TargetDir = normDst,
                SizeBytes = copiedBytes,
                FileCount = copiedFiles,
                MovedAtUtc = DateTime.UtcNow.ToString("o"),
                JunctionHealthy = true
            };

            var records = LoadMoveRecords(ledgerPath);
            records.RemoveAll(r => string.Equals(NormalizeDir(r.SourceDir), normSrc, StringComparison.OrdinalIgnoreCase));
            records.Insert(0, rec);
            SaveMoveRecords(records, ledgerPath);

            return new SoftwareMoveResult
            {
                Ok = true,
                FilesMoved = copiedFiles,
                BytesMoved = copiedBytes,
                WarningMessage = warning,
                Record = rec
            };
        }

        internal static SoftwareMoveResult UndoDirectoryTransactional(
            SoftwareMoveRecord record,
            IEnumerable<int> processIdsToKill,
            Action<SoftwareMoveProgress> onProgress,
            string ledgerPath,
            long freeSpaceMarginBytes)
        {
            string normSrc = NormalizeDir(record.SourceDir);
            string normDst = NormalizeDir(record.TargetDir);

            if (!IsDirectoryJunction(normSrc))
                return new SoftwareMoveResult { Ok = false, ErrorMessage = "原路径不再是有效的目录联接，无法自动回退：" + normSrc };
            if (!Directory.Exists(normDst))
                return new SoftwareMoveResult { Ok = false, ErrorMessage = "搬家后的目标目录不存在，无法回退：" + normDst };

            int expectedFiles;
            long expectedBytes;
            MeasureDirectoryExact(normDst, out expectedFiles, out expectedBytes);
            string srcRoot = Path.GetPathRoot(normSrc) ?? "";
            if (!HasEnoughFreeSpace(srcRoot, expectedBytes + freeSpaceMarginBytes, out long freeBytes))
            {
                return new SoftwareMoveResult
                {
                    Ok = false,
                    ErrorMessage = string.Format("原盘 {0} 剩余空间不足以还原（需要约 {1}，当前剩余 {2}）",
                        srcRoot, FormatUtil.FormatBytes(expectedBytes + freeSpaceMarginBytes), FormatUtil.FormatBytes(freeBytes))
                };
            }

            bool needsAdmin = !CanWriteToParentDirectory(normSrc) || !CanWriteToParentDirectory(normDst);
            if (needsAdmin && !UninstallerEngine.IsRunningAsAdministrator())
            {
                var plan = new ElevatedMovePlan
                {
                    Action = "undo",
                    RecordId = record.Id ?? "",
                    AppName = record.AppName ?? "",
                    SourceDir = normSrc,
                    TargetDir = normDst,
                    LedgerPath = string.IsNullOrEmpty(ledgerPath) ? GetDefaultLedgerPath() : ledgerPath,
                    ProcessIdsToKill = processIdsToKill != null ? processIdsToKill.Distinct().ToList() : new List<int>()
                };
                return InvokeElevatedMoveHelper(plan, onProgress);
            }

            return ExecuteUndoLocalCore(record, normSrc, normDst, expectedFiles, expectedBytes, processIdsToKill, onProgress, ledgerPath);
        }

        private static SoftwareMoveResult ExecuteUndoLocalCore(
            SoftwareMoveRecord record,
            string normSrc,
            string normDst,
            int expectedFiles,
            long expectedBytes,
            IEnumerable<int> processIdsToKill,
            Action<SoftwareMoveProgress> onProgress,
            string ledgerPath)
        {
            if (processIdsToKill != null)
            {
                var pids = processIdsToKill.Distinct().ToList();
                if (pids.Count > 0)
                {
                    ReportProgress(onProgress, "正在关闭占用进程...", 0, expectedFiles, 0, expectedBytes);
                    UninstallerEngine.TerminateAppProcessesAsync(pids).GetAwaiter().GetResult();
                    Thread.Sleep(450);
                }
            }

            // Step 1: Copy TargetDir -> StagingDir on original drive first
            string stagingDir = normSrc + ".dp_undo_tmp_" + Guid.NewGuid().ToString("N").Substring(0, 8);
            int copiedFiles = 0;
            long copiedBytes = 0;
            string copyErr;
            var sw = Stopwatch.StartNew();
            if (!CopyDirectoryVerified(normDst, stagingDir, expectedFiles, expectedBytes, ref copiedFiles, ref copiedBytes, sw, onProgress, out copyErr))
            {
                TryDeleteDirectoryForce(stagingDir);
                return new SoftwareMoveResult { Ok = false, ErrorMessage = "回退复制失败（当前搬家状态保持不变）：" + copyErr };
            }

            if (copiedFiles != expectedFiles || copiedBytes != expectedBytes)
            {
                TryDeleteDirectoryForce(stagingDir);
                return new SoftwareMoveResult { Ok = false, ErrorMessage = "回退复制校验不一致，已取消还原以保证数据安全。" };
            }

            // Step 2: Unlink junction ONLY (never deletes target!), then rename StagingDir -> SourceDir
            ReportProgress(onProgress, "正在切换回原盘目录...", copiedFiles, expectedFiles, copiedBytes, expectedBytes);
            if (!RemoveJunctionOnly(normSrc))
            {
                TryDeleteDirectoryForce(stagingDir);
                return new SoftwareMoveResult { Ok = false, ErrorMessage = "移除目录联接失败，请确认软件已彻底退出后重试。" };
            }

            try
            {
                Directory.Move(stagingDir, normSrc);
            }
            catch (Exception ex)
            {
                // Restore junction immediately so software remains 100% functional!
                int dummyErr;
                CreateDirectoryJunction(normSrc, normDst, out dummyErr);
                TryDeleteDirectoryForce(stagingDir);
                return new SoftwareMoveResult { Ok = false, ErrorMessage = "还原目录重命名失败（已自动恢复原联接）：" + ex.Message };
            }

            // Step 3: Remove old target copy & remove ledger record
            ReportProgress(onProgress, "正在清理目标盘副本...", copiedFiles, expectedFiles, copiedBytes, expectedBytes);
            string warning = "";
            if (!TryDeleteDirectoryForce(normDst))
            {
                warning = "软件已成功还原回原盘，但目标盘残留目录未能完全删除：" + normDst;
            }

            var records = LoadMoveRecords(ledgerPath);
            records.RemoveAll(r =>
                (!string.IsNullOrEmpty(record.Id) && string.Equals(r.Id, record.Id, StringComparison.OrdinalIgnoreCase)) ||
                string.Equals(NormalizeDir(r.SourceDir), normSrc, StringComparison.OrdinalIgnoreCase));
            SaveMoveRecords(records, ledgerPath);

            return new SoftwareMoveResult
            {
                Ok = true,
                FilesMoved = copiedFiles,
                BytesMoved = copiedBytes,
                WarningMessage = warning
            };
        }
    }
}
