using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Security.AccessControl;
using System.Security.Principal;
using System.Text;
using System.Threading;
using Microsoft.Win32;

namespace DeskPilot
{
    public static partial class UninstallerEngine
    {
        private const int MaxTrackedResultPaths = 80;
        private static readonly object OwnershipPrivilegeLock = new object();
        private static bool _ownershipPrivilegesEnabled;

        public sealed class ForceDeleteResult
        {
            public int DeletedFiles { get; set; }
            public int DeletedDirs { get; set; }
            public long FreedBytes { get; set; }
            public int PendingRebootCount { get; set; }
            public bool StillExistsOnDisk { get; set; }
            public string SelfProtectionHint { get; set; } = "";
            public List<string> BlockedPaths { get; } = new List<string>();
            public List<string> PendingRebootPaths { get; } = new List<string>();
        }

        public sealed class ServiceActionResult
        {
            public List<string> MatchedServices { get; } = new List<string>();
            public List<string> StoppedServices { get; } = new List<string>();
            public List<string> DeletedServices { get; } = new List<string>();
            public List<string> BlockedServices { get; } = new List<string>();
        }

        private static class ForceDeleteNative
        {
            public const uint PROCESS_QUERY_LIMITED_INFORMATION = 0x1000;
            public const uint MOVEFILE_DELAY_UNTIL_REBOOT = 0x00000004;

            public const uint SC_MANAGER_CONNECT = 0x0001;
            public const uint SERVICE_QUERY_STATUS = 0x0004;
            public const uint SERVICE_CHANGE_CONFIG = 0x0002;
            public const uint SERVICE_STOP = 0x0020;
            public const uint DELETE = 0x00010000;

            public const uint SERVICE_NO_CHANGE = 0xFFFFFFFF;
            public const uint SERVICE_DISABLED = 0x00000004;
            public const uint SERVICE_CONTROL_STOP = 0x00000001;
            public const uint SERVICE_STOPPED = 0x00000001;
            public const int SC_STATUS_PROCESS_INFO = 0;

            public const int ERROR_ACCESS_DENIED = 5;
            public const int ERROR_INSUFFICIENT_BUFFER = 122;
            public const int ERROR_SERVICE_DOES_NOT_EXIST = 1060;
            public const int ERROR_SERVICE_NOT_ACTIVE = 1062;
            public const int ERROR_SERVICE_MARKED_FOR_DELETE = 1072;

            [StructLayout(LayoutKind.Sequential)]
            public struct SERVICE_STATUS
            {
                public uint dwServiceType;
                public uint dwCurrentState;
                public uint dwControlsAccepted;
                public uint dwWin32ExitCode;
                public uint dwServiceSpecificExitCode;
                public uint dwCheckPoint;
                public uint dwWaitHint;
            }

            [StructLayout(LayoutKind.Sequential)]
            public struct SERVICE_STATUS_PROCESS
            {
                public uint dwServiceType;
                public uint dwCurrentState;
                public uint dwControlsAccepted;
                public uint dwWin32ExitCode;
                public uint dwServiceSpecificExitCode;
                public uint dwCheckPoint;
                public uint dwWaitHint;
                public uint dwProcessId;
                public uint dwServiceFlags;
            }

            [DllImport("kernel32.dll", SetLastError = true)]
            public static extern IntPtr OpenProcess(uint dwDesiredAccess, [MarshalAs(UnmanagedType.Bool)] bool bInheritHandle, int dwProcessId);

            [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
            [return: MarshalAs(UnmanagedType.Bool)]
            public static extern bool QueryFullProcessImageNameW(IntPtr hProcess, uint dwFlags, StringBuilder lpExeName, ref int lpdwSize);

            [DllImport("kernel32.dll", SetLastError = true)]
            [return: MarshalAs(UnmanagedType.Bool)]
            public static extern bool CloseHandle(IntPtr hObject);

            [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
            [return: MarshalAs(UnmanagedType.Bool)]
            public static extern bool MoveFileExW(string lpExistingFileName, string lpNewFileName, uint dwFlags);

            [DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
            public static extern IntPtr OpenSCManagerW(string lpMachineName, string lpDatabaseName, uint dwDesiredAccess);

            [DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
            public static extern IntPtr OpenServiceW(IntPtr hSCManager, string lpServiceName, uint dwDesiredAccess);

            [DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
            [return: MarshalAs(UnmanagedType.Bool)]
            public static extern bool ChangeServiceConfigW(
                IntPtr hService,
                uint dwServiceType,
                uint dwStartType,
                uint dwErrorControl,
                string lpBinaryPathName,
                string lpLoadOrderGroup,
                IntPtr lpdwTagId,
                string lpDependencies,
                string lpServiceStartName,
                string lpPassword,
                string lpDisplayName);

            [DllImport("advapi32.dll", SetLastError = true)]
            [return: MarshalAs(UnmanagedType.Bool)]
            public static extern bool ControlService(IntPtr hService, uint dwControl, out SERVICE_STATUS lpServiceStatus);

            [DllImport("advapi32.dll", SetLastError = true)]
            [return: MarshalAs(UnmanagedType.Bool)]
            public static extern bool QueryServiceStatusEx(
                IntPtr hService,
                int infoLevel,
                out SERVICE_STATUS_PROCESS lpBuffer,
                int cbBufSize,
                out int pcbBytesNeeded);

            [DllImport("advapi32.dll", SetLastError = true)]
            [return: MarshalAs(UnmanagedType.Bool)]
            public static extern bool DeleteService(IntPtr hService);

            [DllImport("advapi32.dll", SetLastError = true)]
            [return: MarshalAs(UnmanagedType.Bool)]
            public static extern bool CloseServiceHandle(IntPtr hSCObject);
        }

        /// <summary>
        /// Queries a process's full Win32 image path using PROCESS_QUERY_LIMITED_INFORMATION + QueryFullProcessImageNameW.
        /// Works cleanly across elevation boundaries without throwing Access Denied.
        /// </summary>
        public static string TryGetProcessImagePath(int pid)
        {
            if (pid <= 0) return "";
            IntPtr hProc = IntPtr.Zero;
            try
            {
                hProc = ForceDeleteNative.OpenProcess(ForceDeleteNative.PROCESS_QUERY_LIMITED_INFORMATION, false, pid);
                if (hProc == IntPtr.Zero) return "";

                int capacity = 1024;
                var sb = new StringBuilder(capacity);
                if (ForceDeleteNative.QueryFullProcessImageNameW(hProc, 0, sb, ref capacity))
                    return sb.ToString();

                if (Marshal.GetLastWin32Error() == ForceDeleteNative.ERROR_INSUFFICIENT_BUFFER)
                {
                    capacity = 4096;
                    sb = new StringBuilder(capacity);
                    if (ForceDeleteNative.QueryFullProcessImageNameW(hProc, 0, sb, ref capacity))
                        return sb.ToString();
                }
                return "";
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("UninstallerEngine.TryGetProcessImagePath", diagEx);
                return "";
            }
            finally
            {
                if (hProc != IntPtr.Zero)
                    ForceDeleteNative.CloseHandle(hProc);
            }
        }

        /// <summary>
        /// Scans HKLM\SYSTEM\CurrentControlSet\Services for services whose binary ImagePath resides under appDir.
        /// </summary>
        public static List<string> FindServicesInDirectory(string appDir)
        {
            var matched = new List<string>();
            if (string.IsNullOrWhiteSpace(appDir)) return matched;

            string normAppDir = TryNormalizePath(appDir);
            if (string.IsNullOrEmpty(normAppDir) || IsCriticalSystemPath(normAppDir))
                return matched;

            string windowsDir = TryNormalizePath(Environment.GetFolderPath(Environment.SpecialFolder.Windows));
            var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

            try
            {
                using (var hklm = RegistryKey.OpenBaseKey(RegistryHive.LocalMachine, RegistryView.Registry64))
                using (var servicesKey = hklm.OpenSubKey(@"SYSTEM\CurrentControlSet\Services", false))
                {
                    if (servicesKey == null) return matched;
                    string[] subNames;
                    try { subNames = servicesKey.GetSubKeyNames(); }
                    catch { return matched; }

                    foreach (string svcName in subNames)
                    {
                        if (string.IsNullOrWhiteSpace(svcName) || seen.Contains(svcName)) continue;
                        try
                        {
                            using (var svcKey = servicesKey.OpenSubKey(svcName, false))
                            {
                                if (svcKey == null) continue;
                                object rawObj = svcKey.GetValue("ImagePath", null, RegistryValueOptions.DoNotExpandEnvironmentNames);
                                string rawPath = rawObj as string;
                                if (string.IsNullOrWhiteSpace(rawPath)) continue;

                                string binPath = ExtractServiceBinaryPath(rawPath, windowsDir);
                                if (string.IsNullOrEmpty(binPath)) continue;

                                if (!string.IsNullOrEmpty(windowsDir) && IsSameOrSubPath(binPath, windowsDir))
                                    continue;

                                if (IsSameOrSubPath(binPath, normAppDir))
                                {
                                    seen.Add(svcName);
                                    matched.Add(svcName);
                                }
                            }
                        }
                        catch (Exception diagEx)
                        {
                            DiagLog.Swallow("UninstallerEngine.FindServicesInDirectory.SubKey", diagEx);
                        }
                    }
                }
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("UninstallerEngine.FindServicesInDirectory", diagEx);
            }

            return matched;
        }

        /// <summary>
        /// Disables, stops (waiting up to 3500ms), and deletes the specified Windows services via Win32 SCM.
        /// Records access-denied services into BlockedServices without throwing.
        /// </summary>
        public static ServiceActionResult StopDisableAndDeleteServices(IEnumerable<string> serviceNames)
        {
            var result = new ServiceActionResult();
            if (serviceNames == null) return result;

            var uniqueNames = new List<string>();
            var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            foreach (string name in serviceNames)
            {
                if (string.IsNullOrWhiteSpace(name)) continue;
                string trimmed = name.Trim();
                if (seen.Add(trimmed))
                    uniqueNames.Add(trimmed);
            }
            if (uniqueNames.Count == 0) return result;

            IntPtr hScm = IntPtr.Zero;
            try
            {
                hScm = ForceDeleteNative.OpenSCManagerW(null, null, ForceDeleteNative.SC_MANAGER_CONNECT);
                if (hScm == IntPtr.Zero)
                {
                    foreach (string name in uniqueNames)
                    {
                        result.MatchedServices.Add(name);
                        result.BlockedServices.Add(name);
                    }
                    return result;
                }

                foreach (string svcName in uniqueNames)
                {
                    result.MatchedServices.Add(svcName);
                    IntPtr hSvc = IntPtr.Zero;
                    bool blocked = false;
                    try
                    {
                        uint desired = ForceDeleteNative.SERVICE_STOP |
                                       ForceDeleteNative.SERVICE_QUERY_STATUS |
                                       ForceDeleteNative.SERVICE_CHANGE_CONFIG |
                                       ForceDeleteNative.DELETE;

                        hSvc = ForceDeleteNative.OpenServiceW(hScm, svcName, desired);
                        if (hSvc == IntPtr.Zero)
                        {
                            int err = Marshal.GetLastWin32Error();
                            if (err == ForceDeleteNative.ERROR_SERVICE_DOES_NOT_EXIST)
                                continue;

                            if (err == ForceDeleteNative.ERROR_ACCESS_DENIED)
                            {
                                blocked = true;
                                // Best-effort fallback: try stopping even if config/delete is denied
                                TryStopServiceMinimal(hScm, svcName, result);
                            }
                            else
                            {
                                blocked = true;
                            }
                            if (blocked) AddDistinct(result.BlockedServices, svcName);
                            continue;
                        }

                        // 1. Disable service startup so it cannot auto-respawn
                        if (!ForceDeleteNative.ChangeServiceConfigW(
                            hSvc,
                            ForceDeleteNative.SERVICE_NO_CHANGE,
                            ForceDeleteNative.SERVICE_DISABLED,
                            ForceDeleteNative.SERVICE_NO_CHANGE,
                            null, null, IntPtr.Zero, null, null, null, null))
                        {
                            if (Marshal.GetLastWin32Error() == ForceDeleteNative.ERROR_ACCESS_DENIED)
                                blocked = true;
                        }

                        // 2. Stop service if running and wait up to 3500ms
                        bool stopped = StopAndWaitService(hSvc, out bool stopDenied);
                        if (stopped)
                            AddDistinct(result.StoppedServices, svcName);
                        if (stopDenied)
                            blocked = true;

                        // 3. Delete service registration
                        if (ForceDeleteNative.DeleteService(hSvc))
                        {
                            AddDistinct(result.DeletedServices, svcName);
                        }
                        else
                        {
                            int delErr = Marshal.GetLastWin32Error();
                            if (delErr == ForceDeleteNative.ERROR_SERVICE_MARKED_FOR_DELETE)
                                AddDistinct(result.DeletedServices, svcName);
                            else
                                blocked = true;
                        }

                        if (blocked)
                            AddDistinct(result.BlockedServices, svcName);
                    }
                    catch (Exception diagEx)
                    {
                        DiagLog.Swallow("UninstallerEngine.StopDisableAndDeleteServices", diagEx);
                        AddDistinct(result.BlockedServices, svcName);
                    }
                    finally
                    {
                        if (hSvc != IntPtr.Zero)
                            ForceDeleteNative.CloseServiceHandle(hSvc);
                    }
                }
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("UninstallerEngine.StopDisableAndDeleteServices.Scm", diagEx);
            }
            finally
            {
                if (hScm != IntPtr.Zero)
                    ForceDeleteNative.CloseServiceHandle(hScm);
            }

            return result;
        }

        /// <summary>
        /// Terminates running processes whose executable resides inside any of the target directories.
        /// Processes that resist termination (e.g. PPL / kernel self-protection) are recorded into protectedProcesses.
        /// </summary>
        public static int KillProcessesInDirectories(IEnumerable<string> directories, out List<string> protectedProcesses)
        {
            protectedProcesses = new List<string>();
            if (directories == null) return 0;

            var normDirs = new List<string>();
            foreach (string d in directories)
            {
                string norm = TryNormalizePath(d);
                if (!string.IsNullOrEmpty(norm) && !IsCriticalSystemPath(norm))
                    normDirs.Add(norm);
            }
            if (normDirs.Count == 0) return 0;

            int currentPid = Environment.ProcessId;
            int killedCount = 0;
            Process[] procs;
            try { procs = Process.GetProcesses(); }
            catch { return 0; }

            foreach (Process p in procs)
            {
                try
                {
                    int pid = p.Id;
                    if (pid <= 4 || pid == currentPid) continue;

                    string imgPath = TryGetProcessImagePath(pid);
                    if (string.IsNullOrEmpty(imgPath)) continue;

                    string normImg = TryNormalizePath(imgPath);
                    if (string.IsNullOrEmpty(normImg)) continue;

                    bool matched = false;
                    for (int i = 0; i < normDirs.Count; i++)
                    {
                        if (IsSameOrSubPath(normImg, normDirs[i]))
                        {
                            matched = true;
                            break;
                        }
                    }
                    if (!matched) continue;

                    string procName = "PID_" + pid;
                    try { procName = p.ProcessName; } catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.KillProcessesInDirectories.Name", diagEx); }

                    bool terminated = false;
                    try
                    {
                        try
                        {
                            p.Kill(true);
                        }
                        catch (Exception treeEx) when (!(treeEx is Win32Exception) && !(treeEx is UnauthorizedAccessException))
                        {
                            p.Kill();
                        }

                        if (p.WaitForExit(2000) || p.HasExited)
                            terminated = true;
                    }
                    catch (InvalidOperationException)
                    {
                        // Process already exited
                        terminated = true;
                    }
                    catch (Win32Exception)
                    {
                        terminated = false;
                    }
                    catch (UnauthorizedAccessException)
                    {
                        terminated = false;
                    }
                    catch (Exception diagEx)
                    {
                        DiagLog.Swallow("UninstallerEngine.KillProcessesInDirectories.Kill", diagEx);
                        try { terminated = p.HasExited; } catch { terminated = false; }
                    }

                    if (terminated)
                        killedCount++;
                    else
                        AddDistinct(protectedProcesses, procName + " (PID " + pid + ")");
                }
                catch (Exception diagEx)
                {
                    DiagLog.Swallow("UninstallerEngine.KillProcessesInDirectories.Item", diagEx);
                }
                finally
                {
                    try { p.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.KillProcessesInDirectories.Dispose", diagEx); }
                }
            }

            return killedCount;
        }

        /// <summary>
        /// Takes ownership (BUILTIN\Administrators), strips explicit Deny ACEs, grants Administrators FullControl,
        /// and clears ReadOnly/Hidden/System attributes. Never follows NTFS ReparsePoints.
        /// </summary>
        public static bool TryTakeOwnershipAndGrantFullControl(string path, bool isDirectory)
        {
            if (string.IsNullOrWhiteSpace(path)) return false;

            string extPath = ToExtendedPath(path);
            try
            {
                EnableFileOwnershipPrivileges();

                FileAttributes attr = File.GetAttributes(extPath);
                if ((attr & FileAttributes.ReparsePoint) != 0)
                    return false;

                var adminSid = new SecurityIdentifier(WellKnownSidType.BuiltinAdministratorsSid, null);

                if (isDirectory)
                {
                    var di = new DirectoryInfo(extPath);
                    try
                    {
                        var ownerSec = new DirectorySecurity();
                        ownerSec.SetOwner(adminSid);
                        di.SetAccessControl(ownerSec);
                    }
                    catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.TryTakeOwnership.DirOwner", diagEx); }

                    var aclSec = di.GetAccessControl(AccessControlSections.Access);
                    AuthorizationRuleCollection rules = aclSec.GetAccessRules(true, false, typeof(SecurityIdentifier));
                    foreach (FileSystemAccessRule r in rules)
                    {
                        if (r.AccessControlType == AccessControlType.Deny)
                            aclSec.RemoveAccessRule(r);
                    }
                    aclSec.AddAccessRule(new FileSystemAccessRule(
                        adminSid,
                        FileSystemRights.FullControl,
                        InheritanceFlags.ContainerInherit | InheritanceFlags.ObjectInherit,
                        PropagationFlags.None,
                        AccessControlType.Allow));
                    di.SetAccessControl(aclSec);
                }
                else
                {
                    var fi = new FileInfo(extPath);
                    try
                    {
                        var ownerSec = new FileSecurity();
                        ownerSec.SetOwner(adminSid);
                        fi.SetAccessControl(ownerSec);
                    }
                    catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.TryTakeOwnership.FileOwner", diagEx); }

                    var aclSec = fi.GetAccessControl(AccessControlSections.Access);
                    AuthorizationRuleCollection rules = aclSec.GetAccessRules(true, false, typeof(SecurityIdentifier));
                    foreach (FileSystemAccessRule r in rules)
                    {
                        if (r.AccessControlType == AccessControlType.Deny)
                            aclSec.RemoveAccessRule(r);
                    }
                    aclSec.AddAccessRule(new FileSystemAccessRule(
                        adminSid,
                        FileSystemRights.FullControl,
                        AccessControlType.Allow));
                    fi.SetAccessControl(aclSec);
                }

                ClearRestrictiveAttributes(extPath);
                return true;
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("UninstallerEngine.TryTakeOwnershipAndGrantFullControl", diagEx);
                return false;
            }
        }

        /// <summary>
        /// Schedules a locked file or empty directory for deletion on next OS boot via MoveFileExW(MOVEFILE_DELAY_UNTIL_REBOOT).
        /// </summary>
        public static bool ScheduleDeleteOnReboot(string path)
        {
            if (string.IsNullOrWhiteSpace(path)) return false;
            try
            {
                string target = path.Length >= 248 ? ToExtendedPath(path) : path;
                return ForceDeleteNative.MoveFileExW(target, null, ForceDeleteNative.MOVEFILE_DELAY_UNTIL_REBOOT);
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("UninstallerEngine.ScheduleDeleteOnReboot", diagEx);
                return false;
            }
        }

        /// <summary>
        /// Guardrail that rejects drive roots, Windows/system directories, top-level shared roots,
        /// and DeskPilot's own installation directory.
        /// </summary>
        public static bool IsCriticalSystemPath(string path)
        {
            if (string.IsNullOrWhiteSpace(path)) return true;

            string norm = TryNormalizePath(path);
            if (string.IsNullOrEmpty(norm)) return true;

            // Reject drive roots (e.g. C:\, D:\) and UNC share roots
            string root = "";
            try { root = (Path.GetPathRoot(norm) ?? "").TrimEnd('\\', '/'); }
            catch { return true; }

            if (norm.Length <= 3 || string.Equals(norm, root, StringComparison.OrdinalIgnoreCase))
                return true;

            // Protected subtrees (reject exact match AND any child inside)
            string windowsDir = TryNormalizePath(Environment.GetFolderPath(Environment.SpecialFolder.Windows));
            if (!string.IsNullOrEmpty(windowsDir) && IsSameOrSubPath(norm, windowsDir))
                return true;

            if (!string.IsNullOrEmpty(root))
            {
                string[] rootProtectedTrees = { "Recovery", "Boot", "$Recycle.Bin", "System Volume Information" };
                for (int i = 0; i < rootProtectedTrees.Length; i++)
                {
                    string guarded = root + "\\" + rootProtectedTrees[i];
                    if (IsSameOrSubPath(norm, guarded))
                        return true;
                }
            }

            // DeskPilot's own installation directory (reject exact, child, or ancestor)
            string selfDir = TryNormalizePath(AppContext.BaseDirectory);
            if (!string.IsNullOrEmpty(selfDir) && (IsSameOrSubPath(norm, selfDir) || IsSameOrSubPath(selfDir, norm)))
                return true;

            // Top-level system/user container roots (exact match rejected; app subfolders underneath are allowed)
            string sysRoot = "";
            if (!string.IsNullOrEmpty(windowsDir))
            {
                try { sysRoot = (Path.GetPathRoot(windowsDir) ?? "").TrimEnd('\\', '/'); }
                catch { sysRoot = ""; }
            }

            var exactProtected = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            AddNormalizedIfNotEmpty(exactProtected, Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles));
            AddNormalizedIfNotEmpty(exactProtected, Environment.GetFolderPath(Environment.SpecialFolder.ProgramFilesX86));
            AddNormalizedIfNotEmpty(exactProtected, Environment.GetFolderPath(Environment.SpecialFolder.CommonApplicationData));
            AddNormalizedIfNotEmpty(exactProtected, Environment.GetFolderPath(Environment.SpecialFolder.UserProfile));
            if (!string.IsNullOrEmpty(sysRoot))
            {
                exactProtected.Add(sysRoot + "\\Users");
                exactProtected.Add(sysRoot + "\\Program Files");
                exactProtected.Add(sysRoot + "\\Program Files (x86)");
                exactProtected.Add(sysRoot + "\\ProgramData");
            }

            if (exactProtected.Contains(norm))
                return true;

            return false;
        }

        /// <summary>
        /// Best-effort deep deletion of a file or directory tree with long-path support, ReparsePoint safety,
        /// iterative post-order traversal, ownership/ACL recovery, and PendingFileRenameOperations fallback.
        /// Never aborts on the first locked file.
        /// </summary>
        public static ForceDeleteResult ForceDeletePathTree(
            string targetPath,
            bool allowPendingReboot = true,
            bool attemptTakeOwnership = true,
            CancellationToken ct = default)
        {
            var result = new ForceDeleteResult();
            if (string.IsNullOrWhiteSpace(targetPath)) return result;

            if (IsCriticalSystemPath(targetPath))
            {
                result.StillExistsOnDisk = true;
                AddCapped(result.BlockedPaths, targetPath);
                return result;
            }

            string extTarget = ToExtendedPath(targetPath);

            // Single file target
            if (File.Exists(extTarget))
            {
                ForceDeleteSingleFile(extTarget, targetPath, allowPendingReboot, attemptTakeOwnership, result);
                result.StillExistsOnDisk = File.Exists(extTarget) || Directory.Exists(extTarget);
                return result;
            }

            if (!Directory.Exists(extTarget))
            {
                result.StillExistsOnDisk = false;
                return result;
            }

            // Root ReparsePoint (junction/symlink): remove ONLY the link itself, NEVER recurse
            if (IsReparsePoint(extTarget))
            {
                DeleteDirectoryEntryOnly(extTarget, targetPath, allowPendingReboot, attemptTakeOwnership, result);
                result.StillExistsOnDisk = File.Exists(extTarget) || Directory.Exists(extTarget);
                return result;
            }

            // Iterative post-order directory traversal
            var walkStack = new Stack<string>();
            var postOrderDirs = new Stack<string>();
            walkStack.Push(targetPath);

            while (walkStack.Count > 0)
            {
                if (ct.IsCancellationRequested) break;

                string curDir = walkStack.Pop();
                string extDir = ToExtendedPath(curDir);

                if (IsReparsePoint(extDir))
                {
                    DeleteDirectoryEntryOnly(extDir, curDir, allowPendingReboot, attemptTakeOwnership, result);
                    continue;
                }

                postOrderDirs.Push(curDir);

                IEnumerable<string> files = TryEnumerateFilesWithRecovery(extDir, curDir, attemptTakeOwnership);
                if (files != null)
                {
                    foreach (string f in files)
                    {
                        if (ct.IsCancellationRequested) break;
                        string displayFile = StripExtendedPrefixIfShort(f);
                        ForceDeleteSingleFile(ToExtendedPath(f), displayFile, allowPendingReboot, attemptTakeOwnership, result);
                    }
                }

                IEnumerable<string> subDirs = TryEnumerateDirectoriesWithRecovery(extDir, curDir, attemptTakeOwnership);
                if (subDirs != null)
                {
                    foreach (string sub in subDirs)
                    {
                        if (ct.IsCancellationRequested) break;
                        walkStack.Push(StripExtendedPrefixIfShort(sub));
                    }
                }
            }

            // Remove directories bottom-up
            while (postOrderDirs.Count > 0)
            {
                if (ct.IsCancellationRequested) break;

                string dir = postOrderDirs.Pop();
                string extDir = ToExtendedPath(dir);
                if (!Directory.Exists(extDir)) continue;

                DeleteDirectoryEntryOnly(extDir, dir, allowPendingReboot, attemptTakeOwnership, result);
            }

            result.StillExistsOnDisk = File.Exists(extTarget) || Directory.Exists(extTarget);
            return result;
        }

        /// <summary>
        /// Detects known security/antivirus suites with kernel self-protection drivers and returns actionable Chinese guidance.
        /// </summary>
        public static string DetectSelfProtectionSoftware(
            string displayName,
            string publisher,
            string installDir,
            IEnumerable<string> serviceNames,
            IEnumerable<string> blockedPaths)
        {
            var sb = new StringBuilder();
            if (!string.IsNullOrEmpty(displayName)) sb.Append(displayName).Append(' ');
            if (!string.IsNullOrEmpty(publisher)) sb.Append(publisher).Append(' ');
            if (!string.IsNullOrEmpty(installDir)) sb.Append(installDir).Append(' ');
            if (serviceNames != null)
            {
                foreach (string s in serviceNames)
                {
                    if (!string.IsNullOrEmpty(s)) sb.Append(s).Append(' ');
                }
            }
            if (blockedPaths != null)
            {
                foreach (string p in blockedPaths)
                {
                    if (!string.IsNullOrEmpty(p)) sb.Append(p).Append(' ');
                }
            }

            string combined = sb.ToString().ToLowerInvariant();
            if (string.IsNullOrWhiteSpace(combined)) return "";

            if (ContainsAny(combined, "360safe", "360sd", "360tray", "360total", "360卫士", "360安全", "360杀毒", "zhudongfangyu", "360fsflt", "360box", "qihoo", "奇虎"))
            {
                return "检测到 360 安全/杀毒组件启用了内核级自我保护驱动（ZhuDongFangYu / 360FsFlt），会拦截管理员进程结束其服务或删除文件。建议：1）先在 360 设置中心临时关闭「安全防护中心 / 自我保护」后重试；2）直接重启电脑，让系统在开机早期自动执行已登记的重启删除队列；3）如仍残留，请进入 Windows 安全模式执行清理。";
            }

            if (ContainsAny(combined, "huorong", "sysdiag", "hipsdaemon", "火绒"))
            {
                return "检测到火绒安全软件的内核自我保护驱动（Sysdiag / HipsDaemon）正在拦截外部删除操作。建议先在火绒主界面「安全设置 -> 常规设置」中临时关闭「自我保护」后再卸载或清理，或重启电脑并在安全模式下完成清理。";
            }

            if (ContainsAny(combined, "qqpc", "tsdefense", "电脑管家", "pcmgr"))
            {
                return "检测到腾讯电脑管家的内核保护驱动（TSDefense）正在阻止外部进程修改或删除其文件。建议先在电脑管家设置中关闭「自我保护」或使用其自带卸载程序，也可重启电脑执行重启删除队列或在安全模式下清理。";
            }

            if (ContainsAny(combined, "kingsoft", "duba", "kxetray", "kxescore", "金山毒霸"))
            {
                return "检测到金山毒霸内核级自我保护正在拦截管理员删除操作。建议先在金山毒霸设置中临时关闭「自我保护」，或重启电脑执行重启删除队列，必要时进入安全模式清理。";
            }

            if (ContainsAny(combined, "kaspersky", "klif", "avp.exe", "卡巴斯基"))
            {
                return "检测到卡巴斯基（Kaspersky）内核自我保护正在拦截进程终止与文件删除。建议先在卡巴斯基设置中关闭「自我保护」并使用官方卸载工具（kavremover），或重启后在安全模式下清理。";
            }

            if (ContainsAny(combined, "mcafee", "mfefire", "mfeavfk", "迈克菲"))
            {
                return "检测到 McAfee（迈克菲）防篡改内核保护正在阻止删除。建议先在 McAfee 控制台关闭访问保护/防篡改，或使用官方 MCPR 卸载工具，必要时重启并在安全模式下清理。";
            }

            if (ContainsAny(combined, "norton", "symantec", "ccsvchst", "诺顿"))
            {
                return "检测到 Norton / Symantec 防篡改保护正在拦截删除操作。建议先在 Norton 设置中关闭「产品防篡改保护」，或使用官方 NRnR 卸载工具，或在安全模式下清理。";
            }

            if (ContainsAny(combined, "avast", "avg", "aswsnx", "aswsp"))
            {
                return "检测到 Avast / AVG 自我保护模块正在拦截删除操作。建议先在软件设置中关闭「自我保护（Self-Defense）」，或使用官方 Clear 卸载工具在安全模式下彻底清理。";
            }

            if (ContainsAny(combined, "bitdefender", "bdagent", "vsserv", "比特梵德"))
            {
                return "检测到 Bitdefender 内核自我保护正在阻止文件删除。建议先使用 Bitdefender 官方卸载工具，或重启电脑进入安全模式完成清理。";
            }

            if (ContainsAny(combined, "eset", "ekrn", "egui", "nod32"))
            {
                return "检测到 ESET（NOD32）内核自我保护正在拦截外部删除操作。建议先在 ESET 高级设置中关闭「HIPS / 自我保护」并重启，或使用官方 ESET Uninstaller 在安全模式下清理。";
            }

            return "";
        }

        // ==================== Internal Helpers ====================

        private static void EnableFileOwnershipPrivileges()
        {
            if (_ownershipPrivilegesEnabled) return;
            lock (OwnershipPrivilegeLock)
            {
                if (_ownershipPrivilegesEnabled) return;
                EnableProcessPrivilege("SeTakeOwnershipPrivilege");
                EnableProcessPrivilege("SeRestorePrivilege");
                EnableProcessPrivilege("SeBackupPrivilege");
                _ownershipPrivilegesEnabled = true;
            }
        }

        private static void ForceDeleteSingleFile(
            string extFile,
            string displayFile,
            bool allowPendingReboot,
            bool attemptTakeOwnership,
            ForceDeleteResult result)
        {
            long fileSize = 0;
            try
            {
                var fi = new FileInfo(extFile);
                if (fi.Exists) fileSize = fi.Length;
            }
            catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.ForceDeleteSingleFile.Size", diagEx); }

            try
            {
                ClearRestrictiveAttributes(extFile);
                File.Delete(extFile);
            }
            catch (Exception ex) when (ex is UnauthorizedAccessException || ex is IOException)
            {
                if (attemptTakeOwnership)
                {
                    if (TryTakeOwnershipAndGrantFullControl(displayFile, false))
                    {
                        try
                        {
                            ClearRestrictiveAttributes(extFile);
                            File.Delete(extFile);
                        }
                        catch (Exception diagEx)
                        {
                            DiagLog.Swallow("UninstallerEngine.ForceDeleteSingleFile.Retry", diagEx);
                        }
                    }
                }
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("UninstallerEngine.ForceDeleteSingleFile", diagEx);
            }

            if (!File.Exists(extFile))
            {
                result.DeletedFiles++;
                if (fileSize > 0) result.FreedBytes += fileSize;
                return;
            }

            if (allowPendingReboot && ScheduleDeleteOnReboot(displayFile))
            {
                result.PendingRebootCount++;
                AddCapped(result.PendingRebootPaths, displayFile);
            }
            else
            {
                AddCapped(result.BlockedPaths, displayFile);
            }
        }

        private static void DeleteDirectoryEntryOnly(
            string extDir,
            string displayDir,
            bool allowPendingReboot,
            bool attemptTakeOwnership,
            ForceDeleteResult result)
        {
            try
            {
                if (!IsReparsePoint(extDir))
                    ClearRestrictiveAttributes(extDir);
                Directory.Delete(extDir, false);
            }
            catch (Exception ex) when (ex is UnauthorizedAccessException || ex is IOException)
            {
                if (attemptTakeOwnership && !IsReparsePoint(extDir))
                {
                    if (TryTakeOwnershipAndGrantFullControl(displayDir, true))
                    {
                        try
                        {
                            ClearRestrictiveAttributes(extDir);
                            Directory.Delete(extDir, false);
                        }
                        catch (Exception diagEx)
                        {
                            DiagLog.Swallow("UninstallerEngine.DeleteDirectoryEntryOnly.Retry", diagEx);
                        }
                    }
                }
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("UninstallerEngine.DeleteDirectoryEntryOnly", diagEx);
            }

            if (!Directory.Exists(extDir))
            {
                result.DeletedDirs++;
                return;
            }

            if (allowPendingReboot && ScheduleDeleteOnReboot(displayDir))
            {
                result.PendingRebootCount++;
                AddCapped(result.PendingRebootPaths, displayDir);
            }
            else
            {
                AddCapped(result.BlockedPaths, displayDir);
            }
        }

        private static IEnumerable<string> TryEnumerateFilesWithRecovery(string extDir, string displayDir, bool attemptTakeOwnership)
        {
            try
            {
                return Directory.GetFiles(extDir);
            }
            catch (UnauthorizedAccessException)
            {
                if (attemptTakeOwnership && TryTakeOwnershipAndGrantFullControl(displayDir, true))
                {
                    try { return Directory.GetFiles(extDir); }
                    catch { return null; }
                }
                return null;
            }
            catch
            {
                return null;
            }
        }

        private static IEnumerable<string> TryEnumerateDirectoriesWithRecovery(string extDir, string displayDir, bool attemptTakeOwnership)
        {
            try
            {
                return Directory.GetDirectories(extDir);
            }
            catch (UnauthorizedAccessException)
            {
                if (attemptTakeOwnership && TryTakeOwnershipAndGrantFullControl(displayDir, true))
                {
                    try { return Directory.GetDirectories(extDir); }
                    catch { return null; }
                }
                return null;
            }
            catch
            {
                return null;
            }
        }

        private static bool IsReparsePoint(string extPath)
        {
            try
            {
                FileAttributes attr = File.GetAttributes(extPath);
                return (attr & FileAttributes.ReparsePoint) != 0;
            }
            catch
            {
                return false;
            }
        }

        private static void ClearRestrictiveAttributes(string extPath)
        {
            try
            {
                FileAttributes attr = File.GetAttributes(extPath);
                if ((attr & FileAttributes.ReparsePoint) != 0) return;

                FileAttributes mask = FileAttributes.ReadOnly | FileAttributes.Hidden | FileAttributes.System;
                if ((attr & mask) != 0)
                {
                    FileAttributes cleaned = attr & ~mask;
                    if (cleaned == 0) cleaned = FileAttributes.Normal;
                    File.SetAttributes(extPath, cleaned);
                }
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("UninstallerEngine.ClearRestrictiveAttributes", diagEx);
            }
        }

        private static string ToExtendedPath(string path)
        {
            if (string.IsNullOrWhiteSpace(path)) return path;
            if (path.StartsWith(@"\\?\", StringComparison.Ordinal)) return path;
            if (path.Length < 248) return path;

            string full;
            try { full = Path.GetFullPath(path); }
            catch { return path; }

            if (full.StartsWith(@"\\?\", StringComparison.Ordinal)) return full;
            if (full.StartsWith(@"\\", StringComparison.Ordinal))
                return @"\\?\UNC\" + full.Substring(2);
            return @"\\?\" + full;
        }

        private static string StripExtendedPrefixIfShort(string path)
        {
            if (string.IsNullOrEmpty(path)) return path;
            if (path.StartsWith(@"\\?\UNC\", StringComparison.Ordinal))
            {
                string unc = @"\\" + path.Substring(8);
                return unc.Length < 248 ? unc : path;
            }
            if (path.StartsWith(@"\\?\", StringComparison.Ordinal))
            {
                string normal = path.Substring(4);
                return normal.Length < 248 ? normal : path;
            }
            return path;
        }

        private static string TryNormalizePath(string path)
        {
            if (string.IsNullOrWhiteSpace(path)) return "";
            try
            {
                string cleaned = path.Trim().Trim('"');
                if (cleaned.StartsWith(@"\\?\UNC\", StringComparison.Ordinal))
                    cleaned = @"\\" + cleaned.Substring(8);
                else if (cleaned.StartsWith(@"\\?\", StringComparison.Ordinal))
                    cleaned = cleaned.Substring(4);

                return Path.GetFullPath(cleaned).TrimEnd('\\', '/');
            }
            catch
            {
                return "";
            }
        }

        private static bool IsSameOrSubPath(string candidateNorm, string rootNorm)
        {
            if (string.IsNullOrEmpty(candidateNorm) || string.IsNullOrEmpty(rootNorm))
                return false;
            if (string.Equals(candidateNorm, rootNorm, StringComparison.OrdinalIgnoreCase))
                return true;
            return candidateNorm.Length > rootNorm.Length &&
                   candidateNorm.StartsWith(rootNorm, StringComparison.OrdinalIgnoreCase) &&
                   candidateNorm[rootNorm.Length] == '\\';
        }

        private static void AddNormalizedIfNotEmpty(HashSet<string> set, string path)
        {
            string norm = TryNormalizePath(path);
            if (!string.IsNullOrEmpty(norm))
                set.Add(norm);
        }

        private static void AddCapped(List<string> list, string item)
        {
            if (list.Count >= MaxTrackedResultPaths || string.IsNullOrEmpty(item)) return;
            list.Add(item);
        }

        private static void AddDistinct(List<string> list, string item)
        {
            if (string.IsNullOrEmpty(item)) return;
            for (int i = 0; i < list.Count; i++)
            {
                if (string.Equals(list[i], item, StringComparison.OrdinalIgnoreCase))
                    return;
            }
            list.Add(item);
        }

        private static bool ContainsAny(string haystackLower, params string[] needles)
        {
            for (int i = 0; i < needles.Length; i++)
            {
                if (haystackLower.IndexOf(needles[i], StringComparison.Ordinal) >= 0)
                    return true;
            }
            return false;
        }

        private static string ExtractServiceBinaryPath(string rawImagePath, string windowsDir)
        {
            if (string.IsNullOrWhiteSpace(rawImagePath)) return "";

            string s = rawImagePath.Trim();
            if (s.StartsWith(@"\??\", StringComparison.Ordinal))
                s = s.Substring(4).Trim();

            if (!string.IsNullOrEmpty(windowsDir))
            {
                if (s.StartsWith(@"\SystemRoot\", StringComparison.OrdinalIgnoreCase))
                    s = windowsDir + "\\" + s.Substring(12);
                else if (s.StartsWith(@"SystemRoot\", StringComparison.OrdinalIgnoreCase))
                    s = windowsDir + "\\" + s.Substring(11);
                else if (s.StartsWith(@"system32\", StringComparison.OrdinalIgnoreCase))
                    s = windowsDir + "\\" + s;
            }

            s = Environment.ExpandEnvironmentVariables(s).Trim();
            if (s.Length == 0) return "";

            string extracted;
            if (s[0] == '"')
            {
                int close = s.IndexOf('"', 1);
                extracted = close > 1 ? s.Substring(1, close - 1) : s.Trim('"');
            }
            else
            {
                extracted = ExtractUnquotedBinaryToken(s);
            }

            if (extracted.StartsWith(@"\??\", StringComparison.Ordinal))
                extracted = extracted.Substring(4);

            return TryNormalizePath(extracted);
        }

        private static string ExtractUnquotedBinaryToken(string s)
        {
            string[] exts = { ".exe", ".sys", ".dll" };
            int bestEnd = -1;
            for (int i = 0; i < exts.Length; i++)
            {
                int idx = s.IndexOf(exts[i], StringComparison.OrdinalIgnoreCase);
                while (idx >= 0)
                {
                    int end = idx + exts[i].Length;
                    if (end == s.Length || char.IsWhiteSpace(s[end]))
                    {
                        if (bestEnd < 0 || end < bestEnd)
                            bestEnd = end;
                        break;
                    }
                    idx = s.IndexOf(exts[i], end, StringComparison.OrdinalIgnoreCase);
                }
            }

            if (bestEnd > 0)
                return s.Substring(0, bestEnd).Trim();

            int spaceIdx = s.IndexOf(' ');
            return spaceIdx > 0 ? s.Substring(0, spaceIdx).Trim() : s;
        }

        private static void TryStopServiceMinimal(IntPtr hScm, string svcName, ServiceActionResult result)
        {
            IntPtr hSvc = IntPtr.Zero;
            try
            {
                hSvc = ForceDeleteNative.OpenServiceW(hScm, svcName, ForceDeleteNative.SERVICE_STOP | ForceDeleteNative.SERVICE_QUERY_STATUS);
                if (hSvc == IntPtr.Zero) return;
                if (StopAndWaitService(hSvc, out _))
                    AddDistinct(result.StoppedServices, svcName);
            }
            catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.TryStopServiceMinimal", diagEx); }
            finally
            {
                if (hSvc != IntPtr.Zero)
                    ForceDeleteNative.CloseServiceHandle(hSvc);
            }
        }

        private static bool StopAndWaitService(IntPtr hSvc, out bool accessDenied)
        {
            accessDenied = false;
            int structSize = Marshal.SizeOf(typeof(ForceDeleteNative.SERVICE_STATUS_PROCESS));

            if (ForceDeleteNative.QueryServiceStatusEx(
                hSvc,
                ForceDeleteNative.SC_STATUS_PROCESS_INFO,
                out ForceDeleteNative.SERVICE_STATUS_PROCESS statusProc,
                structSize,
                out _))
            {
                if (statusProc.dwCurrentState == ForceDeleteNative.SERVICE_STOPPED)
                    return true;
            }

            if (!ForceDeleteNative.ControlService(hSvc, ForceDeleteNative.SERVICE_CONTROL_STOP, out _))
            {
                int err = Marshal.GetLastWin32Error();
                if (err == ForceDeleteNative.ERROR_SERVICE_NOT_ACTIVE)
                    return true;
                if (err == ForceDeleteNative.ERROR_ACCESS_DENIED)
                {
                    accessDenied = true;
                    return false;
                }
            }

            var sw = Stopwatch.StartNew();
            while (sw.ElapsedMilliseconds < 3500)
            {
                if (ForceDeleteNative.QueryServiceStatusEx(
                    hSvc,
                    ForceDeleteNative.SC_STATUS_PROCESS_INFO,
                    out ForceDeleteNative.SERVICE_STATUS_PROCESS cur,
                    structSize,
                    out _))
                {
                    if (cur.dwCurrentState == ForceDeleteNative.SERVICE_STOPPED)
                        return true;
                }
                Thread.Sleep(100);
            }

            return false;
        }
    }
}
