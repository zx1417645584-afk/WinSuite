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
        public static bool IsRunningAsAdministrator()
        {
            try
            {
                using (var id = WindowsIdentity.GetCurrent())
                {
                    return new WindowsPrincipal(id).IsInRole(WindowsBuiltInRole.Administrator);
                }
            }
            catch { return false; }
        }

        private static void EnableProcessPrivilege(string privilegeName)
        {
            IntPtr hToken = IntPtr.Zero;
            try
            {
                if (!OpenProcessToken(Process.GetCurrentProcess().Handle, TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, out hToken))
                    return;
                LUID luid;
                if (!LookupPrivilegeValueW(null, privilegeName, out luid))
                    return;
                var tp = new TOKEN_PRIVILEGES
                {
                    PrivilegeCount = 1,
                    Luid = luid,
                    Attributes = SE_PRIVILEGE_ENABLED
                };
                AdjustTokenPrivileges(hToken, false, ref tp, 0, IntPtr.Zero, IntPtr.Zero);
            }
            catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.EnableProcessPrivilege", diagEx); }
            finally
            {
                if (hToken != IntPtr.Zero) CloseHandle(hToken);
            }
        }

        private static RegistryKey OpenBaseKey64(string hive)
        {
            bool isHkcu = string.Equals(hive, "HKCU", StringComparison.OrdinalIgnoreCase) ||
                          string.Equals(hive, "reg_hkcu", StringComparison.OrdinalIgnoreCase);
            return RegistryKey.OpenBaseKey(isHkcu ? RegistryHive.CurrentUser : RegistryHive.LocalMachine, RegistryView.Registry64);
        }

        /// <summary>
        /// Recursively takes ownership (BUILTIN\Administrators), removes explicit Deny ACEs, and grants FullControl
        /// so even SYSTEM-owned / Deny-ACL registry keys (like Adobe Genuine Service!) can be cleanly removed!
        /// </summary>
        private static void UnlockRegistrySubKeyRecursive(RegistryKey baseKey, string subPath, SecurityIdentifier adminSid, int depth)
        {
            if (depth > 8 || string.IsNullOrEmpty(subPath)) return;
            try
            {
                // Step 1: Take ownership on this key
                try
                {
                    using (var kOwn = baseKey.OpenSubKey(subPath, RegistryKeyPermissionCheck.ReadWriteSubTree, RegistryRights.TakeOwnership))
                    {
                        if (kOwn != null)
                        {
                            var sec = new RegistrySecurity();
                            sec.SetOwner(adminSid);
                            kOwn.SetAccessControl(sec);
                        }
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.UnlockRegistrySubKeyRecursive", diagEx); }

                // Step 2: Strip explicit Deny rules + grant Administrators FullControl
                try
                {
                    using (var kDac = baseKey.OpenSubKey(subPath, RegistryKeyPermissionCheck.ReadWriteSubTree, RegistryRights.ChangePermissions | RegistryRights.ReadKey))
                    {
                        if (kDac != null)
                        {
                            var sec = kDac.GetAccessControl(AccessControlSections.Access);
                            var rules = sec.GetAccessRules(true, false, typeof(SecurityIdentifier));
                            foreach (RegistryAccessRule r in rules)
                            {
                                if (r.AccessControlType == AccessControlType.Deny)
                                    sec.RemoveAccessRule(r);
                            }
                            sec.AddAccessRule(new RegistryAccessRule(
                                adminSid,
                                RegistryRights.FullControl,
                                InheritanceFlags.ContainerInherit,
                                PropagationFlags.None,
                                AccessControlType.Allow));
                            kDac.SetAccessControl(sec);
                        }
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.UnlockRegistrySubKeyRecursive", diagEx); }

                // Step 3: Recurse into any child subkeys that might carry their own Deny/SYSTEM ACL
                string[] children = null;
                try
                {
                    using (var kRead = baseKey.OpenSubKey(subPath, false))
                    {
                        if (kRead != null) children = kRead.GetSubKeyNames();
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.UnlockRegistrySubKeyRecursive", diagEx); }

                if (children != null)
                {
                    foreach (string ch in children)
                    {
                        UnlockRegistrySubKeyRecursive(baseKey, subPath + "\\" + ch, adminSid, depth + 1);
                    }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.UnlockRegistrySubKeyRecursive", diagEx); }
        }

        /// <summary>
        /// Verified registry subtree deletion:
        /// 1. Uses explicit 64-bit RegistryView.Registry64.
        /// 2. If blocked by SYSTEM/Deny ACL (e.g. Adobe Genuine Service) while elevated, enables SeTakeOwnershipPrivilege + SeRestorePrivilege
        ///    and recursively takes ownership + strips Deny rules before deleting.
        /// 3. Verifies the key is truly GONE (never falsely reports success!).
        /// </summary>
        public static bool ForceDeleteRegistrySubKeyTree(string hive, string subPath, out bool permissionDenied)
        {
            permissionDenied = false;
            if (string.IsNullOrWhiteSpace(subPath)) return false;

            try
            {
                using (var baseKey = OpenBaseKey64(hive))
                {
                    if (!RegistrySubKeyExists(hive, subPath)) return true;

                    try
                    {
                        baseKey.DeleteSubKeyTree(subPath, false);
                    }
                    catch (UnauthorizedAccessException) { permissionDenied = true; }
                    catch (System.Security.SecurityException) { permissionDenied = true; }
                    catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.ForceDeleteRegistrySubKeyTree", diagEx); }

                    if (!RegistrySubKeyExists(hive, subPath))
                    {
                        permissionDenied = false;
                        return true;
                    }

                    // Key STILL exists! If elevated, perform Ownership + ACL takeover and retry!
                    if (IsRunningAsAdministrator())
                    {
                        EnableProcessPrivilege("SeTakeOwnershipPrivilege");
                        EnableProcessPrivilege("SeBackupPrivilege");
                        EnableProcessPrivilege("SeRestorePrivilege");
                        var adminSid = new SecurityIdentifier(WellKnownSidType.BuiltinAdministratorsSid, null);
                        UnlockRegistrySubKeyRecursive(baseKey, subPath, adminSid, 0);

                        try
                        {
                            baseKey.DeleteSubKeyTree(subPath, false);
                        }
                        catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.ForceDeleteRegistrySubKeyTree", diagEx); }

                        if (!RegistrySubKeyExists(hive, subPath))
                        {
                            permissionDenied = false;
                            return true;
                        }
                    }

                    permissionDenied = true;
                    return false;
                }
            }
            catch (UnauthorizedAccessException) { permissionDenied = true; return false; }
            catch (System.Security.SecurityException) { permissionDenied = true; return false; }
            catch { return !RegistrySubKeyExists(hive, subPath); }
        }

        private static bool KillProcessIdSafe(int pid)
        {
            if (pid <= 4 || pid == Process.GetCurrentProcess().Id) return false;
            try
            {
                using (var p = Process.GetProcessById(pid))
                {
                    if (p.HasExited) return true;
                    try { p.CloseMainWindow(); } catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.KillProcessIdSafe", diagEx); }
                    if (!p.WaitForExit(800))
                    {
                        p.Kill();
                        p.WaitForExit(2000);
                    }
                    return p.HasExited;
                }
            }
            catch (ArgumentException) { return true; } // Already exited
            catch { return false; }
        }

        private static void AddUniqueCappedPath(List<string> dest, string value, int cap = 80)
        {
            if (dest == null || string.IsNullOrWhiteSpace(value) || dest.Count >= cap) return;
            for (int i = 0; i < dest.Count; i++)
            {
                if (string.Equals(dest[i], value, StringComparison.OrdinalIgnoreCase))
                    return;
            }
            dest.Add(value);
        }

        private static void MergeCappedPaths(List<string> dest, IEnumerable<string> src, int cap = 80)
        {
            if (dest == null || src == null) return;
            foreach (string s in src)
            {
                if (dest.Count >= cap) break;
                AddUniqueCappedPath(dest, s, cap);
            }
        }

        /// <summary>
        /// Headless elevated worker entrypoint invoked via: DeskPilot.exe --elevated-clean "<planPath>"
        /// Executes approved Windows service stop/delete, elevated process kill, NTFS force-delete + pending-reboot,
        /// HKLM/ACL registry deletion, and orphan/system junk cleanup WITHOUT restarting the main DeskPilot UI!
        /// </summary>
        public static void RunElevatedCleanupPlan(string planPath)
        {
            var result = new ElevatedCleanupResult();
            string resPath = planPath + ".result.json";
            try
            {
                if (!File.Exists(planPath)) return;
                var ser = new JavaScriptSerializer { MaxJsonLength = 16 * 1024 * 1024 };
                var plan = ser.Deserialize<ElevatedCleanupPlan>(File.ReadAllText(planPath, Encoding.UTF8));
                if (plan == null) return;

                bool touchedRunningTargets = false;

                // 1. Stop, disable, and delete associated Windows services
                if (plan.ServiceNames != null && plan.ServiceNames.Count > 0)
                {
                    var svcRes = StopDisableAndDeleteServices(plan.ServiceNames);
                    var handledSvcs = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
                    foreach (string s in svcRes.StoppedServices) handledSvcs.Add(s);
                    foreach (string s in svcRes.DeletedServices) handledSvcs.Add(s);
                    result.ServicesStopped += handledSvcs.Count;
                    foreach (string b in svcRes.BlockedServices)
                        AddUniqueCappedPath(result.BlockedPaths, "服务: " + b);
                    touchedRunningTargets = true;
                }

                // 2. Terminate processes inside target directories + explicit PIDs
                if (plan.ProcessDirsToKill != null && plan.ProcessDirsToKill.Count > 0)
                {
                    List<string> protProcs;
                    int killedByDir = KillProcessesInDirectories(plan.ProcessDirsToKill, out protProcs);
                    result.ProcessesKilled += killedByDir;
                    result.KilledPids += killedByDir;
                    if (protProcs != null)
                    {
                        foreach (string pp in protProcs)
                            AddUniqueCappedPath(result.BlockedPaths, "受保护进程: " + pp);
                    }
                    touchedRunningTargets = true;
                }

                if (plan.ProcessIdsToKill != null && plan.ProcessIdsToKill.Count > 0)
                {
                    foreach (int pid in plan.ProcessIdsToKill)
                    {
                        if (KillProcessIdSafe(pid))
                        {
                            result.KilledPids++;
                            result.ProcessesKilled++;
                        }
                    }
                    touchedRunningTargets = true;
                }

                if (touchedRunningTargets)
                    Thread.Sleep(350);

                // 3. Force-delete target files/directories (NTFS ownership takeover + PendingFileRenameOperations fallback)
                bool mainInstallDirCompletelyBlocked = false;
                string normMainDir = !string.IsNullOrWhiteSpace(plan.MainInstallDirPath)
                    ? TryNormalizePath(plan.MainInstallDirPath)
                    : "";

                if (plan.ForceDeletePaths != null && plan.ForceDeletePaths.Count > 0)
                {
                    foreach (string fp in plan.ForceDeletePaths)
                    {
                        if (string.IsNullOrWhiteSpace(fp)) continue;
                        var fdr = ForceDeletePathTree(fp, allowPendingReboot: true, attemptTakeOwnership: true);
                        result.ForceFreedBytes += fdr.FreedBytes;
                        result.PendingRebootCount += fdr.PendingRebootCount;
                        MergeCappedPaths(result.BlockedPaths, fdr.BlockedPaths);
                        MergeCappedPaths(result.PendingRebootPaths, fdr.PendingRebootPaths);

                        if (!string.IsNullOrEmpty(normMainDir) &&
                            string.Equals(TryNormalizePath(fp), normMainDir, StringComparison.OrdinalIgnoreCase))
                        {
                            if (fdr.StillExistsOnDisk && fdr.DeletedFiles == 0 && fdr.DeletedDirs == 0 && fdr.PendingRebootCount == 0)
                                mainInstallDirCompletelyBlocked = true;
                        }

                        if (!fdr.StillExistsOnDisk || fdr.DeletedFiles > 0 || fdr.PendingRebootCount > 0)
                            result.FileOk++;
                        if (fdr.StillExistsOnDisk && fdr.PendingRebootCount == 0)
                            result.FileFail++;
                    }
                }

                // 4. Move normal (non-force) protected files/directories to Recycle Bin + verify removal from disk
                if (plan.FilePaths != null && plan.FilePaths.Count > 0)
                {
                    foreach (string fp in plan.FilePaths)
                    {
                        try
                        {
                            if (File.Exists(fp)) File.SetAttributes(fp, FileAttributes.Normal);
                            else if (Directory.Exists(fp)) ClearReadOnlyAttributesFast(fp);
                        }
                        catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.RunElevatedCleanupPlan", diagEx); }
                    }
                    var fileRes = Win32Desktop.MoveToRecycleBin(plan.FilePaths);
                    for (int i = 0; i < plan.FilePaths.Count; i++)
                    {
                        string origPath = plan.FilePaths[i];
                        bool reportedOk = i < fileRes.Count && fileRes[i].Ok;
                        bool stillOnDisk = File.Exists(origPath) || Directory.Exists(origPath);
                        if (reportedOk && !stillOnDisk)
                        {
                            result.FileOk++;
                        }
                        else
                        {
                            result.FileFail++;
                            AddUniqueCappedPath(result.BlockedPaths, origPath);
                        }
                    }
                }

                // 5. Remove orphan app directories completely (ForceDeletePathTree with ownership + pending-reboot)
                if (plan.RemoveJunkDirs != null && plan.RemoveJunkDirs.Count > 0)
                {
                    foreach (string dir in plan.RemoveJunkDirs)
                    {
                        if (string.IsNullOrWhiteSpace(dir) || !Directory.Exists(dir)) continue;
                        var fdr = ForceDeletePathTree(dir, allowPendingReboot: true, attemptTakeOwnership: true);
                        result.JunkFilesOk += fdr.DeletedFiles;
                        result.JunkBytesFreed += fdr.FreedBytes;
                        result.PendingRebootCount += fdr.PendingRebootCount;
                        result.JunkSkipped += fdr.BlockedPaths.Count;
                        MergeCappedPaths(result.BlockedPaths, fdr.BlockedPaths);
                        MergeCappedPaths(result.PendingRebootPaths, fdr.PendingRebootPaths);
                    }
                }

                // 6. Clean standard protected system junk directories (e.g. Windows\Temp, SoftwareDistribution\Download)
                if (plan.JunkDirs != null && plan.JunkDirs.Count > 0)
                {
                    var sw = Stopwatch.StartNew();
                    int jf = 0;
                    long jb = 0;
                    bool ignored = false;
                    foreach (var jd in plan.JunkDirs)
                    {
                        if (jd == null || string.IsNullOrEmpty(jd.DirectoryPath) || !Directory.Exists(jd.DirectoryPath)) continue;
                        var pats = (jd.FilePatterns != null && jd.FilePatterns.Count > 0) ? jd.FilePatterns : null;
                        CleanDirContentsSafely(new DirectoryInfo(jd.DirectoryPath), false, pats, ref jf, ref jb, ref ignored, sw, null);
                    }
                    result.JunkFilesOk += jf;
                    result.JunkBytesFreed += jb;
                }

                // 7. Delete protected registry subkeys (preserving Uninstall key if main install dir was completely blocked!)
                if (plan.RegKeys != null)
                {
                    foreach (var rk in plan.RegKeys)
                    {
                        if (rk == null || string.IsNullOrWhiteSpace(rk.SubPath)) continue;
                        if (plan.DeferUninstallRegKey &&
                            mainInstallDirCompletelyBlocked &&
                            !string.IsNullOrEmpty(plan.UninstallRegKeyPath) &&
                            string.Equals(rk.SubPath, plan.UninstallRegKeyPath, StringComparison.OrdinalIgnoreCase))
                        {
                            result.RegistryPreservedDueToFileFailure = true;
                            continue;
                        }

                        bool denied;
                        if (ForceDeleteRegistrySubKeyTree(rk.Hive, rk.SubPath, out denied)) result.RegOk++;
                        else result.RegFail++;
                    }
                }

                // 7b. Delete HKLM Run values
                if (plan.RunValues != null)
                {
                    foreach (var rv in plan.RunValues)
                    {
                        if (RemoveStartupValue(rv.Source, rv.ValueName)) result.RunOk++;
                        else result.RunFail++;
                    }
                }

                // 8. Detect kernel self-protection software if anything was blocked or registry had to be preserved
                if (result.BlockedPaths.Count > 0 || result.RegistryPreservedDueToFileFailure)
                {
                    result.SelfProtectionHint = DetectSelfProtectionSoftware(
                        plan.TargetAppName,
                        plan.TargetAppPublisher,
                        plan.MainInstallDirPath,
                        plan.ServiceNames,
                        result.BlockedPaths);
                }
            }
            catch (Exception diagEx)
            {
                result.ErrorMessage = diagEx.Message;
                DiagLog.Swallow("UninstallerEngine.RunElevatedCleanupPlan", diagEx);
            }
            finally
            {
                try
                {
                    var ser = new JavaScriptSerializer { MaxJsonLength = 16 * 1024 * 1024 };
                    File.WriteAllText(resPath, ser.Serialize(result), Encoding.UTF8);
                }
                catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.RunElevatedCleanupPlan", diagEx); }
            }
        }

        private static void ClearReadOnlyAttributesFast(string dir)
        {
            try
            {
                var stack = new Stack<string>();
                stack.Push(dir);
                int count = 0;
                while (stack.Count > 0 && count < 5000)
                {
                    string cur = stack.Pop();
                    try
                    {
                        var attr = File.GetAttributes(cur);
                        if ((attr & FileAttributes.ReparsePoint) != 0) continue;
                        if ((attr & FileAttributes.ReadOnly) != 0)
                            File.SetAttributes(cur, attr & ~FileAttributes.ReadOnly);
                    }
                    catch { continue; }

                    try
                    {
                        foreach (string f in Directory.EnumerateFiles(cur))
                        {
                            count++;
                            try
                            {
                                var fa = File.GetAttributes(f);
                                if ((fa & FileAttributes.ReadOnly) != 0)
                                    File.SetAttributes(f, fa & ~FileAttributes.ReadOnly);
                            }
                            catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.ClearReadOnlyAttributesFast", diagEx); }
                        }
                        foreach (string d in Directory.EnumerateDirectories(cur))
                        {
                            stack.Push(d);
                        }
                    }
                    catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.ClearReadOnlyAttributesFast", diagEx); }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.ClearReadOnlyAttributesFast", diagEx); }
        }

        /// <summary>
        /// Spawns a short-lived elevated DeskPilot helper (1 clean UAC prompt, ZERO DeskPilot restart!)
        /// to complete HKLM/ACL/ProgramFiles cleanup items that require Administrator privileges.
        /// </summary>
        private static ElevatedCleanupResult InvokeElevatedCleanupHelper(ElevatedCleanupPlan plan)
        {
            var res = new ElevatedCleanupResult();
            string exePath = Process.GetCurrentProcess().MainModule.FileName;
            string planPath = Path.Combine(Path.GetTempPath(), "deskpilot-elev-" + Guid.NewGuid().ToString("N") + ".json");
            string resPath = planPath + ".result.json";

            try
            {
                var ser = new JavaScriptSerializer { MaxJsonLength = 16 * 1024 * 1024 };
                File.WriteAllText(planPath, ser.Serialize(plan), Encoding.UTF8);

                var psi = new ProcessStartInfo(exePath, "--elevated-clean \"" + planPath + "\"")
                {
                    UseShellExecute = true,
                    Verb = "runas",
                    WindowStyle = ProcessWindowStyle.Hidden
                };
                using (var p = Process.Start(psi))
                {
                    if (p != null) p.WaitForExit(180000);
                }

                if (File.Exists(resPath))
                {
                    var parsed = ser.Deserialize<ElevatedCleanupResult>(File.ReadAllText(resPath, Encoding.UTF8));
                    if (parsed != null) res = parsed;
                }
            }
            catch (System.ComponentModel.Win32Exception ex)
            {
                if (ex.NativeErrorCode == 1223) res.UacCancelled = true; // User clicked No on UAC
            }
            catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.InvokeElevatedCleanupHelper", diagEx); }
            finally
            {
                try { if (File.Exists(planPath)) File.Delete(planPath); } catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.InvokeElevatedCleanupHelper", diagEx); }
                try { if (File.Exists(resPath)) File.Delete(resPath); } catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.InvokeElevatedCleanupHelper", diagEx); }
            }
            return res;
        }
    }
}
