using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Security.AccessControl;
using System.Security.Principal;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;
using System.Threading.Tasks;
using System.Web.Script.Serialization;
using Microsoft.Win32;

namespace DeskPilot
{
    public static partial class UninstallerEngine
    {
        public static Task<Tuple<int, int, long>> CleanSelectedLeftoversAsync(IEnumerable<LeftoverItem> items)
        {
            return CleanSelectedLeftoversDetailedAsync(items, null, false).ContinueWith(
                t => Tuple.Create(t.Result.DeletedCount, t.Result.FailedCount, t.Result.FreedBytes),
                TaskContinuationOptions.ExecuteSynchronously);
        }

        public static Task<CleanupExecutionSummary> CleanSelectedLeftoversDetailedAsync(
            IEnumerable<LeftoverItem> items,
            InstalledAppInfo targetApp = null,
            bool forceMode = false)
        {
            var copy = items != null ? items.ToList() : new List<LeftoverItem>();
            return Task.Run(delegate { return CleanSelectedLeftoversDetailed(copy, targetApp, forceMode); });
        }

        public static Task<List<StartupEntryInfo>> ScanStartupEntriesAsync()
        {
            return Task.Run(delegate { return ScanStartupEntries(); });
        }

        public static Tuple<int, int, long> CleanSelectedLeftovers(IEnumerable<LeftoverItem> items)
        {
            var copy = items != null ? items.ToList() : new List<LeftoverItem>();
            var summary = CleanSelectedLeftoversDetailed(copy, null, false);
            return Tuple.Create(summary.DeletedCount, summary.FailedCount, summary.FreedBytes);
        }

        public static CleanupExecutionSummary CleanSelectedLeftoversDetailed(
            IEnumerable<LeftoverItem> items,
            InstalledAppInfo targetApp = null,
            bool forceMode = false)
        {
            var summary = new CleanupExecutionSummary();
            if (items == null) return summary;

            var serviceTargets = new List<LeftoverItem>();
            var forceFileTargets = new List<LeftoverItem>();
            var normalFileTargets = new List<LeftoverItem>();
            var regTargets = new List<LeftoverItem>();

            foreach (var it in items)
            {
                if (it == null || !it.Selected) continue;
                if (string.Equals(it.Kind, "service", StringComparison.OrdinalIgnoreCase))
                {
                    serviceTargets.Add(it);
                }
                else if (it.Kind == "dir" || it.Kind == "file" || it.Kind == "shortcut")
                {
                    if (it.ForcePermanentDelete || forceMode)
                        forceFileTargets.Add(it);
                    else
                        normalFileTargets.Add(it);
                }
                else
                {
                    regTargets.Add(it);
                }
            }

            LeftoverItem mainInstallDir = forceFileTargets.FirstOrDefault(x => x.IsMainInstallDir)
                                          ?? normalFileTargets.FirstOrDefault(x => x.IsMainInstallDir);
            LeftoverItem uninstallRegItem = regTargets.FirstOrDefault(x => x.IsUninstallRegistryKey);

            bool isAdmin = IsRunningAsAdministrator();
            var elevPlan = new ElevatedCleanupPlan
            {
                TargetAppName = targetApp != null ? (targetApp.DisplayName ?? "") : "",
                TargetAppPublisher = targetApp != null ? (targetApp.Publisher ?? "") : "",
                MainInstallDirPath = mainInstallDir != null ? (mainInstallDir.Path ?? "") : "",
                UninstallRegKeyPath = uninstallRegItem != null ? (uninstallRegItem.Path ?? "") : ""
            };
            var elevFileSizes = new Dictionary<string, long>(StringComparer.OrdinalIgnoreCase);

            // 1. Stop, disable, and delete selected Windows services
            if (serviceTargets.Count > 0)
            {
                if (isAdmin)
                {
                    var svcRes = StopDisableAndDeleteServices(serviceTargets.Select(s => s.Path));
                    var handledSvcs = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
                    foreach (string s in svcRes.StoppedServices) handledSvcs.Add(s);
                    foreach (string s in svcRes.DeletedServices) handledSvcs.Add(s);
                    summary.ServicesStopped += handledSvcs.Count;
                    summary.DeletedCount += handledSvcs.Count;
                    foreach (string b in svcRes.BlockedServices)
                    {
                        summary.FailedCount++;
                        AddUniqueCappedPath(summary.BlockedPaths, "服务: " + b);
                    }
                }
                else
                {
                    foreach (var s in serviceTargets)
                    {
                        if (!string.IsNullOrWhiteSpace(s.Path) &&
                            !elevPlan.ServiceNames.Contains(s.Path, StringComparer.OrdinalIgnoreCase))
                        {
                            elevPlan.ServiceNames.Add(s.Path);
                        }
                    }
                }
            }

            // 2. Kill running processes inside target force-delete directories before deleting files
            var forceDirs = forceFileTargets
                .Where(x => x.Kind == "dir" && !string.IsNullOrWhiteSpace(x.Path))
                .Select(x => x.Path)
                .Distinct(StringComparer.OrdinalIgnoreCase)
                .ToList();

            if (forceDirs.Count > 0)
            {
                List<string> localProtProcs;
                int localKilled = KillProcessesInDirectories(forceDirs, out localProtProcs);
                summary.ProcessesKilled += localKilled;
                if (localProtProcs != null && localProtProcs.Count > 0)
                {
                    if (!isAdmin)
                    {
                        foreach (string d in forceDirs)
                        {
                            if (!elevPlan.ProcessDirsToKill.Contains(d, StringComparer.OrdinalIgnoreCase))
                                elevPlan.ProcessDirsToKill.Add(d);
                        }
                    }
                    else
                    {
                        foreach (string pp in localProtProcs)
                            AddUniqueCappedPath(summary.BlockedPaths, "受保护进程: " + pp);
                    }
                }
                if (localKilled > 0)
                    Thread.Sleep(250);
            }

            // 3. Force-delete file/directory items
            bool mainDirLocallyCompletelyBlocked = false;
            bool mainDirQueuedForElevation = false;

            foreach (var it in forceFileTargets)
            {
                if (string.IsNullOrWhiteSpace(it.Path)) continue;
                if (!File.Exists(it.Path) && !Directory.Exists(it.Path))
                {
                    summary.DeletedCount++;
                    continue;
                }

                var fdr = ForceDeletePathTree(
                    it.Path,
                    allowPendingReboot: isAdmin,
                    attemptTakeOwnership: isAdmin);

                summary.FreedBytes += fdr.FreedBytes;
                summary.PendingRebootCount += fdr.PendingRebootCount;
                MergeCappedPaths(summary.PendingRebootPaths, fdr.PendingRebootPaths);

                if (!fdr.StillExistsOnDisk)
                {
                    summary.DeletedCount++;
                }
                else if (!isAdmin)
                {
                    elevPlan.ForceDeletePaths.Add(it.Path);
                    if (it.Kind == "dir" && !elevPlan.ProcessDirsToKill.Contains(it.Path, StringComparer.OrdinalIgnoreCase))
                        elevPlan.ProcessDirsToKill.Add(it.Path);
                    if (it == mainInstallDir)
                        mainDirQueuedForElevation = true;
                }
                else
                {
                    MergeCappedPaths(summary.BlockedPaths, fdr.BlockedPaths);
                    if (fdr.DeletedFiles > 0 || fdr.PendingRebootCount > 0)
                        summary.DeletedCount++;
                    if (fdr.PendingRebootCount == 0)
                        summary.FailedCount++;
                    if (it == mainInstallDir && fdr.DeletedFiles == 0 && fdr.DeletedDirs == 0 && fdr.PendingRebootCount == 0)
                        mainDirLocallyCompletelyBlocked = true;
                }
            }

            // 4. Normal Recycle Bin file/directory items
            if (normalFileTargets.Count > 0)
            {
                var res = Win32Desktop.MoveToRecycleBin(normalFileTargets.Select(x => x.Path));
                for (int i = 0; i < normalFileTargets.Count; i++)
                {
                    var target = normalFileTargets[i];
                    bool reportedOk = i < res.Count && res[i].Ok;
                    bool stillExists = File.Exists(target.Path) || Directory.Exists(target.Path);
                    if (reportedOk && !stillExists)
                    {
                        summary.DeletedCount++;
                        summary.FreedBytes += target.SizeBytes;
                    }
                    else if (!isAdmin)
                    {
                        elevPlan.FilePaths.Add(target.Path);
                        elevFileSizes[target.Path] = target.SizeBytes;
                        if (target == mainInstallDir)
                            mainDirQueuedForElevation = true;
                    }
                    else
                    {
                        try
                        {
                            if (File.Exists(target.Path)) File.SetAttributes(target.Path, FileAttributes.Normal);
                            else if (Directory.Exists(target.Path)) ClearReadOnlyAttributesFast(target.Path);
                        }
                        catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.CleanSelectedLeftoversDetailed", diagEx); }
                        var retry = Win32Desktop.MoveToRecycleBin(new[] { target.Path });
                        bool retryGone = retry.Count > 0 && retry[0].Ok && !File.Exists(target.Path) && !Directory.Exists(target.Path);
                        if (retryGone)
                        {
                            summary.DeletedCount++;
                            summary.FreedBytes += target.SizeBytes;
                        }
                        else
                        {
                            summary.FailedCount++;
                            AddUniqueCappedPath(summary.BlockedPaths, target.Path);
                            if (target == mainInstallDir)
                                mainDirLocallyCompletelyBlocked = true;
                        }
                    }
                }
            }

            // 5. Non-uninstall registry entries first
            foreach (var r in regTargets)
            {
                if (r == uninstallRegItem) continue;
                try
                {
                    if (r.Kind == "reg_run")
                    {
                        if (RemoveStartupValue(r.Path, r.ValueName)) summary.DeletedCount++;
                        else if (!isAdmin && r.Path.StartsWith("HKLM", StringComparison.OrdinalIgnoreCase))
                            elevPlan.RunValues.Add(new ElevatedRunValueSpec { Source = r.Path, ValueName = r.ValueName });
                        else summary.FailedCount++;
                    }
                    else
                    {
                        string hive = (r.Kind == "reg_hkcu") ? "HKCU" : "HKLM";
                        bool denied;
                        if (ForceDeleteRegistrySubKeyTree(hive, r.Path, out denied)) summary.DeletedCount++;
                        else if (denied && !isAdmin)
                            elevPlan.RegKeys.Add(new ElevatedRegKeySpec { Hive = hive, SubPath = r.Path });
                        else summary.FailedCount++;
                    }
                }
                catch { summary.FailedCount++; }
            }

            // 6. Uninstall registry key: NEVER fake-delete if main install directory failed completely!
            bool needsElevation = !isAdmin && (
                elevPlan.ServiceNames.Count > 0 ||
                elevPlan.ProcessDirsToKill.Count > 0 ||
                elevPlan.ForceDeletePaths.Count > 0 ||
                elevPlan.FilePaths.Count > 0 ||
                elevPlan.RegKeys.Count > 0 ||
                elevPlan.RunValues.Count > 0);

            if (uninstallRegItem != null)
            {
                string hive = (uninstallRegItem.Kind == "reg_hkcu") ? "HKCU" : "HKLM";
                if (needsElevation)
                {
                    elevPlan.RegKeys.Add(new ElevatedRegKeySpec { Hive = hive, SubPath = uninstallRegItem.Path });
                    elevPlan.DeferUninstallRegKey = (mainInstallDir != null);
                }
                else if (mainInstallDir != null && mainDirLocallyCompletelyBlocked)
                {
                    summary.RegistryPreservedDueToFileFailure = true;
                }
                else
                {
                    bool denied;
                    if (ForceDeleteRegistrySubKeyTree(hive, uninstallRegItem.Path, out denied))
                    {
                        summary.DeletedCount++;
                    }
                    else if (denied && !isAdmin)
                    {
                        elevPlan.RegKeys.Add(new ElevatedRegKeySpec { Hive = hive, SubPath = uninstallRegItem.Path });
                        elevPlan.DeferUninstallRegKey = (mainInstallDir != null && mainDirQueuedForElevation);
                        needsElevation = true;
                    }
                    else
                    {
                        summary.FailedCount++;
                    }
                }
            }

            // 7. Single zero-restart UAC elevation for all items needing Administrator privileges
            if (needsElevation)
            {
                var elevRes = InvokeElevatedCleanupHelper(elevPlan);
                if (elevRes.UacCancelled)
                {
                    summary.FailedCount += elevPlan.ServiceNames.Count +
                                           elevPlan.ForceDeletePaths.Count +
                                           elevPlan.FilePaths.Count +
                                           elevPlan.RegKeys.Count +
                                           elevPlan.RunValues.Count;
                    if (uninstallRegItem != null && mainInstallDir != null && mainDirQueuedForElevation)
                        summary.RegistryPreservedDueToFileFailure = true;
                }
                else
                {
                    summary.ServicesStopped += elevRes.ServicesStopped;
                    summary.ProcessesKilled += elevRes.ProcessesKilled;
                    summary.DeletedCount += elevRes.ServicesStopped + elevRes.FileOk + elevRes.RegOk + elevRes.RunOk;
                    summary.FailedCount += elevRes.FileFail + elevRes.RegFail + elevRes.RunFail;
                    summary.FreedBytes += elevRes.ForceFreedBytes;
                    summary.PendingRebootCount += elevRes.PendingRebootCount;
                    if (elevRes.RegistryPreservedDueToFileFailure)
                        summary.RegistryPreservedDueToFileFailure = true;

                    MergeCappedPaths(summary.BlockedPaths, elevRes.BlockedPaths);
                    MergeCappedPaths(summary.PendingRebootPaths, elevRes.PendingRebootPaths);
                    if (!string.IsNullOrEmpty(elevRes.SelfProtectionHint))
                        summary.SelfProtectionHint = elevRes.SelfProtectionHint;

                    foreach (var fp in elevPlan.FilePaths)
                    {
                        if (!File.Exists(fp) && !Directory.Exists(fp))
                        {
                            long sz;
                            if (elevFileSizes.TryGetValue(fp, out sz)) summary.FreedBytes += sz;
                        }
                    }
                }
            }

            // 8. Detect kernel self-protection software if anything was blocked
            if (string.IsNullOrEmpty(summary.SelfProtectionHint) &&
                (summary.BlockedPaths.Count > 0 || summary.RegistryPreservedDueToFileFailure))
            {
                summary.SelfProtectionHint = DetectSelfProtectionSoftware(
                    targetApp != null ? targetApp.DisplayName : "",
                    targetApp != null ? targetApp.Publisher : "",
                    mainInstallDir != null ? mainInstallDir.Path : "",
                    serviceTargets.Select(s => s.Path),
                    summary.BlockedPaths);
            }

            return summary;
        }

        private static bool RegistrySubKeyExists(string hive, string subPath)
        {
            try
            {
                using (var root = OpenBaseKey64(hive))
                using (var k = root.OpenSubKey(subPath, false))
                {
                    return k != null;
                }
            }
            catch { return false; }
        }

        private static bool LooksLikeSharedOrHugeFolder(string dir, long dirSizeBytes)
        {
            if (dirSizeBytes > 2L * 1024L * 1024L * 1024L) return true; // > 2 GB -> require explicit user check
            try
            {
                // If top-level folder has > 5 unrelated subdirectories with their own exes, it's likely a shared root like D:\Games
                int subCount = 0;
                foreach (var sub in Directory.EnumerateDirectories(dir))
                {
                    subCount++;
                    if (subCount > 12) return true;
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.LooksLikeSharedOrHugeFolder", diagEx); }
            return false;
        }

        private static readonly HashSet<string> SharedContainerNames = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            "program files", "program files (x86)", "programdata", "windows", "users",
            "software", "soft", "apps", "games", "tools", "downloads", "documents",
            "desktop", "pictures", "videos", "music", "backup", "temp", "cache", "steamlibrary",
            "common files", "windowsapps", "appdata", "roaming", "local", "locallow",
            "programs", "application data", "steam", "steamapps", "common"
        };

        private static readonly HashSet<string> SystemRootProtectedTopDirs = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            "windows", "users", "program files", "program files (x86)", "programdata",
            "perflogs", "recovery", "boot", "$recycle.bin", "system volume information",
            "intel", "amd", "nvidia", "msocache", "inetpub", "onedrivetemp",
            "documents and settings", "config.msi", "system32", "syswow64"
        };

        public static bool IsSharedContainerDir(string dir)
        {
            if (string.IsNullOrWhiteSpace(dir)) return true;
            try
            {
                string full = Path.GetFullPath(dir).TrimEnd('\\');
                if (full.Length <= 3) return true;
                if (IsCriticalSystemPath(full)) return true;
                string[] parts = full.Split('\\');
                string leaf = parts[parts.Length - 1];
                if (SharedContainerNames.Contains(leaf)) return true;
                return false;
            }
            catch { return true; }
        }

        public static bool IsSafeRemovableDir(string dir)
        {
            if (string.IsNullOrWhiteSpace(dir)) return false;
            try
            {
                string full = Path.GetFullPath(dir).TrimEnd('\\');
                if (full.Length <= 3) return false; // Drive root like C:\
                if (IsCriticalSystemPath(full)) return false;

                string[] parts = full.Split('\\');
                if (parts.Length < 2) return false;

                string leaf = parts[parts.Length - 1];
                if (UnsafeGenericFolderNames.Contains(leaf)) return false;
                if (SharedContainerNames.Contains(leaf)) return false;

                if (parts.Length == 2 && SystemRootProtectedTopDirs.Contains(parts[1]))
                    return false;

                return true;
            }
            catch { return false; }
        }

        private static string FormatBytesBrief(long bytes)
        {
            if (bytes >= 1024L * 1024L * 1024L)
                return (bytes / (1024.0 * 1024.0 * 1024.0)).ToString("0.00") + " GB";
            if (bytes >= 1024L * 1024L)
                return (bytes / (1024.0 * 1024.0)).ToString("0.0") + " MB";
            if (bytes >= 1024L)
                return (bytes / 1024.0).ToString("0.0") + " KB";
            return bytes + " B";
        }

        private static long ComputeDirSizeFast(string dir)
        {
            if (NativeScanInterop.TryMeasureDirStats(dir, -1, 4000, 1500, out NativeScanInterop.DpDirStats nativeStats))
            {
                return (long)Math.Min((ulong)long.MaxValue, nativeStats.TotalBytes);
            }
            long total = 0;
            int count = 0;
            var sw = Stopwatch.StartNew();
            try
            {
                var stack = new Stack<DirectoryInfo>();
                stack.Push(new DirectoryInfo(dir));
                while (stack.Count > 0 && count < 4000 && sw.ElapsedMilliseconds < 1500)
                {
                    var cur = stack.Pop();
                    IEnumerable<FileSystemInfo> entries;
                    try { entries = cur.EnumerateFileSystemInfos(); } catch { continue; }
                    foreach (var fsi in entries)
                    {
                        try
                        {
                            if ((fsi.Attributes & FileAttributes.ReparsePoint) != 0) continue; // NEVER enter symlink/junction loops!
                            var fi = fsi as FileInfo;
                            if (fi != null)
                            {
                                count++;
                                total += fi.Length;
                                if (count >= 4000 || sw.ElapsedMilliseconds >= 1500) break;
                            }
                            else
                            {
                                var di = fsi as DirectoryInfo;
                                if (di != null) stack.Push(di);
                            }
                        }
                        catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.ComputeDirSizeFast", diagEx); }
                    }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.ComputeDirSizeFast", diagEx); }
            return total;
        }

        // =========================================================================
        // 3. STARTUP MANAGER + DESKPILOT AUTO-START TOGGLE
        // =========================================================================

        public static bool IsDeskPilotAutoStartEnabled()
        {
            try
            {
                using (var k = Registry.CurrentUser.OpenSubKey(RunSubKey, false))
                {
                    if (k == null) return false;
                    string val = Convert.ToString(k.GetValue(DeskPilotRunName) ?? "");
                    return !string.IsNullOrWhiteSpace(val);
                }
            }
            catch { return false; }
        }

        public static bool SetDeskPilotAutoStart(bool enable)
        {
            try
            {
                using (var k = Registry.CurrentUser.OpenSubKey(RunSubKey, true))
                {
                    if (k == null) return false;
                    if (enable)
                    {
                        k.SetValue(DeskPilotRunName, ConsoleHostIpc.BuildAutoStartCommandLine(AppContext.BaseDirectory));
                    }
                    else
                    {
                        k.DeleteValue(DeskPilotRunName, false);
                    }
                    return true;
                }
            }
            catch { return false; }
        }

        public static List<StartupEntryInfo> ScanStartupEntries()
        {
            var list = new List<StartupEntryInfo>();
            ScanRunKey(Registry.CurrentUser, RunSubKey, "HKCU_Run", "当前用户自启", list);
            ScanRunKey(Registry.LocalMachine, RunSubKey, "HKLM_Run", "系统全局自启", list);
            ScanRunKey(Registry.LocalMachine, @"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Run", "HKLM32_Run", "系统32位自启", list);

            ScanStartupFolder(Environment.GetFolderPath(Environment.SpecialFolder.Startup), "UserStartup", "用户启动文件夹", list);
            ScanStartupFolder(Environment.GetFolderPath(Environment.SpecialFolder.CommonStartup), "CommonStartup", "公共启动文件夹", list);

            return list;
        }

        private static void ScanRunKey(RegistryKey root, string subKey, string src, string label, List<StartupEntryInfo> list)
        {
            try
            {
                using (var k = root.OpenSubKey(subKey, false))
                {
                    if (k == null) return;
                    foreach (string valName in k.GetValueNames())
                    {
                        string cmd = Convert.ToString(k.GetValue(valName) ?? "").Trim();
                        if (string.IsNullOrEmpty(cmd)) continue;
                        string exe, args;
                        SplitCommandLine(cmd, out exe, out args);
                        string expanded = Environment.ExpandEnvironmentVariables(exe);
                        bool missing = !string.IsNullOrEmpty(expanded) && expanded.Contains("\\") && !File.Exists(expanded);

                        list.Add(new StartupEntryInfo
                        {
                            Name = valName,
                            Command = cmd,
                            Source = src,
                            SourceLabel = label,
                            ResolvedExe = expanded,
                            TargetMissing = missing
                        });
                    }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.ScanRunKey", diagEx); }
        }

        private static void ScanStartupFolder(string dir, string src, string label, List<StartupEntryInfo> list)
        {
            if (string.IsNullOrEmpty(dir) || !Directory.Exists(dir)) return;
            try
            {
                foreach (string f in Directory.GetFiles(dir))
                {
                    string name = Path.GetFileName(f);
                    if (name.Equals("desktop.ini", StringComparison.OrdinalIgnoreCase)) continue;
                    string resolved = f;
                    bool missing = false;
                    if (f.EndsWith(".lnk", StringComparison.OrdinalIgnoreCase))
                    {
                        var sc = Win32Desktop.ResolveShortcut(f);
                        if (!string.IsNullOrEmpty(sc.TargetPath)) resolved = sc.TargetPath;
                        missing = !sc.Exists;
                    }
                    list.Add(new StartupEntryInfo
                    {
                        Name = Path.GetFileNameWithoutExtension(name),
                        Command = f,
                        Source = src,
                        SourceLabel = label,
                        ResolvedExe = resolved,
                        TargetMissing = missing
                    });
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.ScanStartupFolder", diagEx); }
        }

        public static bool RemoveStartupEntry(StartupEntryInfo entry)
        {
            if (entry.Source == "UserStartup" || entry.Source == "CommonStartup")
            {
                var res = Win32Desktop.MoveToRecycleBin(new[] { entry.Command });
                return res.Count > 0 && res[0].Ok;
            }
            return RemoveStartupValue(entry.Source, entry.Name);
        }

        private static bool RemoveStartupValue(string src, string valueName)
        {
            try
            {
                RegistryKey root = (src == "HKCU_Run") ? Registry.CurrentUser : Registry.LocalMachine;
                string sub = (src == "HKLM32_Run")
                    ? @"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Run"
                    : RunSubKey;
                using (var k = root.OpenSubKey(sub, true))
                {
                    if (k == null) return false;
                    k.DeleteValue(valueName, false);
                    return true;
                }
            }
            catch { return false; }
        }

        // =========================================================================
        // 4. SAFE SYSTEM JUNK CLEANER (Expanded Big-Ticket Rules + Pattern & UAC Support)
        // =========================================================================

        public static Task<List<JunkCategoryInfo>> ScanSystemJunkAsync(CancellationToken token = default(CancellationToken))
        {
            return Task.Run(delegate
            {
                var cats = BuildSystemJunkCategories();

                var parallelOpts = new ParallelOptions
                {
                    MaxDegreeOfParallelism = 4,
                    CancellationToken = token
                };

                try
                {
                    Parallel.ForEach(cats, parallelOpts, delegate(JunkCategoryInfo c)
                    {
                        token.ThrowIfCancellationRequested();
                        if (c.Id == "recycle_bin")
                        {
                            var info = new SHQUERYRBINFO { cbSize = Marshal.SizeOf(typeof(SHQUERYRBINFO)) };
                            if (SHQueryRecycleBinW(null, ref info) == 0)
                            {
                                c.SizeBytes = info.i64Size;
                                c.FileCount = (int)Math.Min(int.MaxValue, info.i64NumItems);
                            }
                            return;
                        }

                        long bytes = 0;
                        int files = 0;
                        bool hasPatterns = c.FilePatterns != null && c.FilePatterns.Count > 0;
                        foreach (string dir in c.Directories)
                        {
                            if (string.IsNullOrEmpty(dir) || !Directory.Exists(dir)) continue;
                            MeasureJunkDir(dir, hasPatterns ? c.FilePatterns : null, ref files, ref bytes, token);
                            token.ThrowIfCancellationRequested();
                        }
                        c.FileCount = files;
                        c.SizeBytes = bytes;
                    });
                }
                catch (OperationCanceledException)
                {
                    token.ThrowIfCancellationRequested();
                }

                // Append unreferenced orphan app directories (Program Files / AppData / ProgramData)
                token.ThrowIfCancellationRequested();
                try
                {
                    var orphanCats = ScanOrphanAppCategories(token);
                    if (orphanCats != null && orphanCats.Count > 0)
                        cats.AddRange(orphanCats);
                }
                catch (OperationCanceledException)
                {
                    token.ThrowIfCancellationRequested();
                }
                catch (Exception diagEx)
                {
                    DiagLog.Swallow("UninstallerEngine.ScanSystemJunkAsync.Orphans", diagEx);
                }

                return cats;
            });
        }

        private static void MeasureJunkDir(string root, List<string> filePatterns, ref int fileCount, ref long sizeBytes, CancellationToken token)
        {
            if (token.IsCancellationRequested) return;
            const int MaxFilesPerCategory = 40000;
            int remainingFiles = Math.Max(0, MaxFilesPerCategory - fileCount);
            if (remainingFiles == 0) return;

            bool hasPatterns = filePatterns != null && filePatterns.Count > 0;
            if (!hasPatterns && NativeScanInterop.TryMeasureDirStats(root, -1, (ulong)remainingFiles, 2500, out NativeScanInterop.DpDirStats nativeStats))
            {
                fileCount += (int)Math.Min((ulong)remainingFiles, nativeStats.FileCount);
                sizeBytes += (long)Math.Min((ulong)(long.MaxValue - sizeBytes), nativeStats.TotalBytes);
                return;
            }
            var sw = Stopwatch.StartNew();
            try
            {
                var stack = new Stack<DirectoryInfo>();
                stack.Push(new DirectoryInfo(root));
                while (!token.IsCancellationRequested && stack.Count > 0 && fileCount < MaxFilesPerCategory && sw.ElapsedMilliseconds < 2500)
                {
                    var cur = stack.Pop();
                    IEnumerable<FileSystemInfo> entries;
                    try { entries = cur.EnumerateFileSystemInfos(); } catch { continue; }
                    foreach (var fsi in entries)
                    {
                        if (token.IsCancellationRequested) return;
                        try
                        {
                            if ((fsi.Attributes & FileAttributes.ReparsePoint) != 0) continue; // Skip junctions/symlinks!
                            var fi = fsi as FileInfo;
                            if (fi != null)
                            {
                                if (hasPatterns && !MatchesAnyFilePattern(fi.Name, filePatterns)) continue;
                                fileCount++;
                                sizeBytes += fi.Length; // Zero extra syscall — read directly from WIN32_FIND_DATA!
                                if (fileCount >= MaxFilesPerCategory || sw.ElapsedMilliseconds >= 2500) break;
                            }
                            else
                            {
                                var di = fsi as DirectoryInfo;
                                if (di != null) stack.Push(di);
                            }
                        }
                        catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.MeasureJunkDir", diagEx); }
                    }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.MeasureJunkDir", diagEx); }
        }

        public static Task<Tuple<int, long>> CleanSelectedJunkAsync(List<JunkCategoryInfo> categories, Action<int, long> onProgress = null)
        {
            return CleanSelectedJunkDetailedAsync(categories, onProgress, CancellationToken.None).ContinueWith(
                t => Tuple.Create(t.Result.DeletedCount, t.Result.FreedBytes),
                TaskContinuationOptions.ExecuteSynchronously);
        }

        public static Task<CleanupExecutionSummary> CleanSelectedJunkDetailedAsync(
            IEnumerable<JunkCategoryInfo> categories,
            Action<int, long> onProgress = null,
            CancellationToken ct = default)
        {
            var copy = categories != null ? categories.ToList() : new List<JunkCategoryInfo>();
            return Task.Run(delegate
            {
                var summary = new CleanupExecutionSummary();
                var progressSw = Stopwatch.StartNew();
                bool isAdmin = IsRunningAsAdministrator();
                var elevPlan = new ElevatedCleanupPlan();

                foreach (var c in copy)
                {
                    ct.ThrowIfCancellationRequested();
                    if (c == null || !c.Selected) continue;

                    if (c.Id == "recycle_bin")
                    {
                        try
                        {
                            long prev = c.SizeBytes;
                            int prevCnt = c.FileCount;
                            // SHERB_NOCONFIRMATION (1) | SHERB_NOPROGRESSUI (2) | SHERB_NOSOUND (4)
                            if (SHEmptyRecycleBinW(IntPtr.Zero, null, 7) == 0)
                            {
                                summary.FreedBytes += prev;
                                summary.DeletedCount += prevCnt;
                                if (onProgress != null) onProgress(summary.DeletedCount, summary.FreedBytes);
                            }
                        }
                        catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.CleanSelectedJunkDetailedAsync", diagEx); }
                        continue;
                    }

                    if (c.RemoveTargetDirs)
                    {
                        var targetDirs = c.Directories != null
                            ? c.Directories.Where(d => !string.IsNullOrWhiteSpace(d) && Directory.Exists(d)).ToList()
                            : new List<string>();
                        if (targetDirs.Count == 0) continue;

                        List<string> protProcs;
                        int killed = KillProcessesInDirectories(targetDirs, out protProcs);
                        summary.ProcessesKilled += killed;
                        if (isAdmin && protProcs != null)
                        {
                            foreach (string pp in protProcs)
                                AddUniqueCappedPath(summary.BlockedPaths, "受保护进程: " + pp);
                        }
                        if (killed > 0) Thread.Sleep(200);

                        foreach (string dir in targetDirs)
                        {
                            ct.ThrowIfCancellationRequested();
                            var fdr = ForceDeletePathTree(
                                dir,
                                allowPendingReboot: isAdmin,
                                attemptTakeOwnership: isAdmin,
                                ct: ct);

                            summary.DeletedCount += fdr.DeletedFiles;
                            summary.FreedBytes += fdr.FreedBytes;
                            summary.PendingRebootCount += fdr.PendingRebootCount;
                            MergeCappedPaths(summary.PendingRebootPaths, fdr.PendingRebootPaths);

                            if (onProgress != null && (fdr.DeletedFiles > 0 || fdr.FreedBytes > 0))
                                onProgress(summary.DeletedCount, summary.FreedBytes);

                            if (fdr.StillExistsOnDisk)
                            {
                                if (!isAdmin)
                                {
                                    elevPlan.RemoveJunkDirs.Add(dir);
                                    if (!elevPlan.ProcessDirsToKill.Contains(dir, StringComparer.OrdinalIgnoreCase))
                                        elevPlan.ProcessDirsToKill.Add(dir);
                                }
                                else
                                {
                                    MergeCappedPaths(summary.BlockedPaths, fdr.BlockedPaths);
                                    if (fdr.PendingRebootCount == 0)
                                        summary.FailedCount += Math.Max(1, fdr.BlockedPaths.Count);
                                }
                            }
                        }
                        continue;
                    }

                    var patterns = (c.FilePatterns != null && c.FilePatterns.Count > 0) ? c.FilePatterns : null;
                    int catDeleted = summary.DeletedCount;
                    long catFreed = summary.FreedBytes;
                    foreach (string dir in c.Directories)
                    {
                        ct.ThrowIfCancellationRequested();
                        if (string.IsNullOrEmpty(dir) || !Directory.Exists(dir)) continue;
                        bool hadAccessDenied = false;
                        CleanDirContentsSafely(new DirectoryInfo(dir), false, patterns, ref catDeleted, ref catFreed, ref hadAccessDenied, progressSw, onProgress);

                        if (!isAdmin && (hadAccessDenied || (c.RequiresAdmin && c.SizeBytes > 0)))
                        {
                            elevPlan.JunkDirs.Add(new ElevatedJunkDirSpec
                            {
                                DirectoryPath = dir,
                                FilePatterns = patterns != null ? new List<string>(patterns) : new List<string>()
                            });
                        }
                    }
                    summary.DeletedCount = catDeleted;
                    summary.FreedBytes = catFreed;
                }

                // Single zero-restart UAC prompt for protected system cache or orphan app directories
                if (!isAdmin && (elevPlan.JunkDirs.Count > 0 || elevPlan.RemoveJunkDirs.Count > 0))
                {
                    var elevRes = InvokeElevatedCleanupHelper(elevPlan);
                    if (elevRes.UacCancelled)
                    {
                        summary.FailedCount += elevPlan.RemoveJunkDirs.Count + elevPlan.JunkDirs.Count;
                    }
                    else
                    {
                        summary.DeletedCount += elevRes.JunkFilesOk;
                        summary.FreedBytes += elevRes.JunkBytesFreed;
                        summary.PendingRebootCount += elevRes.PendingRebootCount;
                        summary.ProcessesKilled += elevRes.ProcessesKilled;
                        summary.FailedCount += elevRes.JunkSkipped;
                        MergeCappedPaths(summary.BlockedPaths, elevRes.BlockedPaths);
                        MergeCappedPaths(summary.PendingRebootPaths, elevRes.PendingRebootPaths);
                        if (!string.IsNullOrEmpty(elevRes.SelfProtectionHint))
                            summary.SelfProtectionHint = elevRes.SelfProtectionHint;
                        if (onProgress != null) onProgress(summary.DeletedCount, summary.FreedBytes);
                    }
                }

                if (string.IsNullOrEmpty(summary.SelfProtectionHint) && summary.BlockedPaths.Count > 0)
                {
                    summary.SelfProtectionHint = DetectSelfProtectionSoftware("", "", "", null, summary.BlockedPaths);
                }

                return summary;
            }, ct);
        }

        internal static void CleanDirContentsSafely(
            DirectoryInfo dir,
            bool removeSelf,
            List<string> filePatterns,
            ref int deletedFiles,
            ref long freedBytes,
            ref bool hadAccessDenied,
            Stopwatch progressSw,
            Action<int, long> onProgress)
        {
            bool hasPatterns = filePatterns != null && filePatterns.Count > 0;
            try
            {
                if ((dir.Attributes & FileAttributes.ReparsePoint) != 0) return; // NEVER recurse into junctions/symlinks!

                var subDirs = new List<DirectoryInfo>();
                IEnumerable<FileSystemInfo> entries;
                try
                {
                    entries = dir.EnumerateFileSystemInfos();
                }
                catch (UnauthorizedAccessException)
                {
                    hadAccessDenied = true;
                    return;
                }

                foreach (var fsi in entries)
                {
                    try
                    {
                        if ((fsi.Attributes & FileAttributes.ReparsePoint) != 0) continue;
                        var fi = fsi as FileInfo;
                        if (fi != null)
                        {
                            if (hasPatterns && !MatchesAnyFilePattern(fi.Name, filePatterns)) continue;
                            long len = fi.Length;
                            if ((fi.Attributes & FileAttributes.ReadOnly) != 0)
                            {
                                try { fi.Attributes &= ~FileAttributes.ReadOnly; } catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.ClearReadOnly", diagEx); }
                            }
                            fi.Delete();
                            deletedFiles++;
                            freedBytes += len;
                            // Gentle I/O yield so older disks & UI stay 100% responsive during large temp cleanups!
                            if ((deletedFiles & 0xFF) == 0)
                            {
                                System.Threading.Thread.Sleep(1);
                            }
                            if (onProgress != null && progressSw.ElapsedMilliseconds >= 220)
                            {
                                progressSw.Restart();
                                onProgress(deletedFiles, freedBytes);
                            }
                        }
                        else
                        {
                            var di = fsi as DirectoryInfo;
                            if (di != null) subDirs.Add(di);
                        }
                    }
                    catch (UnauthorizedAccessException)
                    {
                        hadAccessDenied = true;
                    }
                    catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.CleanDirContentsSafely", diagEx); } // Gracefully skip in-use locked files
                }

                foreach (var sub in subDirs)
                {
                    CleanDirContentsSafely(sub, !hasPatterns, filePatterns, ref deletedFiles, ref freedBytes, ref hadAccessDenied, progressSw, onProgress);
                }

                if (removeSelf && !hasPatterns)
                {
                    try
                    {
                        if (!dir.EnumerateFileSystemInfos().Any())
                            dir.Delete(false);
                    }
                    catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.CleanDirContentsSafely", diagEx); }
                }
            }
            catch (UnauthorizedAccessException)
            {
                hadAccessDenied = true;
            }
            catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.CleanDirContentsSafely", diagEx); }
        }

        private static void SplitCommandLine(string cmd, out string exe, out string args)
        {
            exe = "";
            args = "";
            if (string.IsNullOrWhiteSpace(cmd)) return;
            string s = cmd.Trim();
            if (s.StartsWith("\""))
            {
                int endQ = s.IndexOf('"', 1);
                if (endQ > 1)
                {
                    exe = s.Substring(1, endQ - 1);
                    args = s.Substring(endQ + 1).Trim();
                    return;
                }
            }
            int exeIdx = s.IndexOf(".exe", StringComparison.OrdinalIgnoreCase);
            if (exeIdx > 0)
            {
                exe = s.Substring(0, exeIdx + 4).Trim('"');
                args = s.Substring(exeIdx + 4).Trim();
                return;
            }
            int sp = s.IndexOf(' ');
            if (sp > 0)
            {
                exe = s.Substring(0, sp);
                args = s.Substring(sp + 1).Trim();
            }
            else
            {
                exe = s;
            }
        }
    }
}
