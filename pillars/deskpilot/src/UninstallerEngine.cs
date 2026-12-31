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
    public class InstalledAppInfo
    {
        public string Id { get; set; }
        public string DisplayName { get; set; }
        public string DisplayVersion { get; set; }
        public string Publisher { get; set; }
        public string InstallDate { get; set; }
        public long EstimatedSizeBytes { get; set; }
        public string InstallLocation { get; set; }
        public string DisplayIcon { get; set; }
        public string UninstallString { get; set; }
        public string QuietUninstallString { get; set; }
        public string RegistryHive { get; set; }     // "HKLM" | "HKLM32" | "HKCU" | "UWP"
        public string RegistrySubKey { get; set; }   // relative subkey path
        public string PackageFullName { get; set; }  // for UWP apps
        public bool IsUwp { get; set; }
        public bool HasIconFile { get; set; }      // Precomputed off UI thread!
        public bool HasInstallDir { get; set; }    // Precomputed off UI thread!
        public bool IsGhostEntry { get; set; }     // True when uninstaller .exe & install directory are both missing (dead ghost shell!)
        public string GhostReason { get; set; }
    }

    public class LeftoverItem
    {
        public string Kind { get; set; }   // "dir" | "file" | "shortcut" | "service" | "reg_hkcu" | "reg_hklm" | "reg_hklm32" | "reg_run"
        public string Path { get; set; }   // filesystem path OR registry path OR Windows service name
        public string ValueName { get; set; } // for reg_run value deletion
        public string Reason { get; set; }
        public long SizeBytes { get; set; }
        public bool Selected { get; set; }
        public bool ForcePermanentDelete { get; set; }
        public bool IsMainInstallDir { get; set; }
        public bool IsUninstallRegistryKey { get; set; }
    }

    public class StartupEntryInfo
    {
        public string Name { get; set; }
        public string Command { get; set; }
        public string Source { get; set; }       // "HKCU_Run" | "HKLM_Run" | "HKLM32_Run" | "UserStartup" | "CommonStartup"
        public string SourceLabel { get; set; }
        public string ResolvedExe { get; set; }
        public bool TargetMissing { get; set; }
    }

    public class JunkCategoryInfo
    {
        public string Id { get; set; }
        public string Group { get; set; }           // "system" | "gpu" | "browser" | "app" | "recycle" | "orphan_apps"
        public string Name { get; set; }
        public string Description { get; set; }
        public string RiskBadge { get; set; }       // "安全推荐" | "需管理员" | "大头可选" | "谨慎确认"
        public bool RequiresAdmin { get; set; }
        public bool RemoveTargetDirs { get; set; }
        public bool IsOrphanApp { get; set; }
        public List<string> Directories { get; set; }
        public List<string> FilePatterns { get; set; } // Optional wildcard filter (empty = all files in Directories)
        public int FileCount { get; set; }
        public long SizeBytes { get; set; }
        public bool Selected { get; set; }

        public JunkCategoryInfo()
        {
            Group = "system";
            RiskBadge = "安全推荐";
            Directories = new List<string>();
            FilePatterns = new List<string>();
        }
    }

    public sealed class CleanupExecutionSummary
    {
        public int DeletedCount { get; set; }
        public int FailedCount { get; set; }
        public int PendingRebootCount { get; set; }
        public long FreedBytes { get; set; }
        public int ServicesStopped { get; set; }
        public int ProcessesKilled { get; set; }
        public bool RegistryPreservedDueToFileFailure { get; set; }
        public string SelfProtectionHint { get; set; } = "";
        public List<string> BlockedPaths { get; } = new List<string>();
        public List<string> PendingRebootPaths { get; } = new List<string>();
    }

    /// <summary>
    /// Native HiBit-Uninstaller-class Software Manager & System Maintenance Engine:
    /// 1. Installed Win32 + UWP app scanner
    /// 2. Official / Silent Uninstall + Deep Leftover Scanner (InstallDir, AppData, ProgramData, Shortcuts, Registry)
    /// 3. Startup Manager (HKCU/HKLM Run + Startup Folders + 1-click DeskPilot Auto-Start)
    /// 4. Safe System Junk Cleaner (User/Win Temp, Browser Cache, Recycle Bin)
    /// </summary>
    public static partial class UninstallerEngine
    {
        private const string DeskPilotRunName = "DeskPilot";
        private const string RunSubKey = @"Software\Microsoft\Windows\CurrentVersion\Run";

        [StructLayout(LayoutKind.Sequential, Pack = 4)]
        private struct SHQUERYRBINFO
        {
            public int cbSize;
            public long i64Size;
            public long i64NumItems;
        }

        [DllImport("shell32.dll", CharSet = CharSet.Unicode)]
        private static extern int SHQueryRecycleBinW(string pszRootPath, ref SHQUERYRBINFO pSHQueryRBInfo);

        [DllImport("shell32.dll", CharSet = CharSet.Unicode)]
        private static extern uint SHEmptyRecycleBinW(IntPtr hwnd, string pszRootPath, uint dwFlags);

        // --- Win32 Token Privileges (SeTakeOwnershipPrivilege / SeBackupPrivilege / SeRestorePrivilege) for protected ACL registry keys ---
        [StructLayout(LayoutKind.Sequential)]
        private struct LUID { public uint LowPart; public int HighPart; }

        [StructLayout(LayoutKind.Sequential)]
        private struct TOKEN_PRIVILEGES
        {
            public uint PrivilegeCount;
            public LUID Luid;
            public uint Attributes;
        }

        [DllImport("advapi32.dll", SetLastError = true)]
        private static extern bool OpenProcessToken(IntPtr ProcessHandle, uint DesiredAccess, out IntPtr TokenHandle);

        [DllImport("advapi32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        private static extern bool LookupPrivilegeValueW(string lpSystemName, string lpName, out LUID lpLuid);

        [DllImport("advapi32.dll", SetLastError = true)]
        private static extern bool AdjustTokenPrivileges(IntPtr TokenHandle, bool DisableAllPrivileges, ref TOKEN_PRIVILEGES NewState, uint BufferLength, IntPtr PreviousState, IntPtr ReturnLength);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool CloseHandle(IntPtr hObject);

        private const uint TOKEN_ADJUST_PRIVILEGES = 0x0020;
        private const uint TOKEN_QUERY = 0x0008;
        private const uint SE_PRIVILEGE_ENABLED = 0x00000002;

        // --- Win32 Toolhelp32 Snapshot for child process tree tracking (Adobe/NSIS stub uninstallers!) ---
        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
        private struct PROCESSENTRY32W
        {
            public uint dwSize;
            public uint cntUsage;
            public uint th32ProcessID;
            public IntPtr th32DefaultHeapID;
            public uint th32ModuleID;
            public uint cntThreads;
            public uint th32ParentProcessID;
            public int pcPriClassBase;
            public uint dwFlags;
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 260)]
            public string szExeFile;
        }

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern IntPtr CreateToolhelp32Snapshot(uint dwFlags, uint th32ProcessID);

        [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        private static extern bool Process32FirstW(IntPtr hSnapshot, ref PROCESSENTRY32W lppe);

        [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        private static extern bool Process32NextW(IntPtr hSnapshot, ref PROCESSENTRY32W lppe);

        private const uint TH32CS_SNAPPROCESS = 0x00000002;

        // --- Elevated Cleanup Plan DTOs (Zero-Restart On-Demand UAC Helper: DeskPilot.exe --elevated-clean <plan.json>) ---
        public class ElevatedRegKeySpec
        {
            public string Hive { get; set; }
            public string SubPath { get; set; }
        }

        public class ElevatedRunValueSpec
        {
            public string Source { get; set; }
            public string ValueName { get; set; }
        }

        public class ElevatedJunkDirSpec
        {
            public string DirectoryPath { get; set; }
            public List<string> FilePatterns { get; set; }

            public ElevatedJunkDirSpec()
            {
                FilePatterns = new List<string>();
            }
        }

        public class ElevatedCleanupPlan
        {
            public List<ElevatedRegKeySpec> RegKeys { get; set; }
            public List<ElevatedRunValueSpec> RunValues { get; set; }
            public List<string> FilePaths { get; set; }
            public List<int> ProcessIdsToKill { get; set; }
            public List<ElevatedJunkDirSpec> JunkDirs { get; set; }
            public List<string> ServiceNames { get; set; }
            public List<string> ProcessDirsToKill { get; set; }
            public List<string> ForceDeletePaths { get; set; }
            public List<string> RemoveJunkDirs { get; set; }
            public string MainInstallDirPath { get; set; } = "";
            public string UninstallRegKeyPath { get; set; } = "";
            public bool DeferUninstallRegKey { get; set; }
            public string TargetAppName { get; set; } = "";
            public string TargetAppPublisher { get; set; } = "";

            public ElevatedCleanupPlan()
            {
                RegKeys = new List<ElevatedRegKeySpec>();
                RunValues = new List<ElevatedRunValueSpec>();
                FilePaths = new List<string>();
                ProcessIdsToKill = new List<int>();
                JunkDirs = new List<ElevatedJunkDirSpec>();
                ServiceNames = new List<string>();
                ProcessDirsToKill = new List<string>();
                ForceDeletePaths = new List<string>();
                RemoveJunkDirs = new List<string>();
            }
        }

        public class ElevatedCleanupResult
        {
            public int RegOk { get; set; }
            public int RegFail { get; set; }
            public int FileOk { get; set; }
            public int FileFail { get; set; }
            public int RunOk { get; set; }
            public int RunFail { get; set; }
            public int KilledPids { get; set; }
            public int JunkFilesOk { get; set; }
            public long JunkBytesFreed { get; set; }
            public int JunkSkipped { get; set; }
            public string ErrorMessage { get; set; } = "";
            public bool UacCancelled { get; set; }
            public int PendingRebootCount { get; set; }
            public long ForceFreedBytes { get; set; }
            public int ServicesStopped { get; set; }
            public int ProcessesKilled { get; set; }
            public bool RegistryPreservedDueToFileFailure { get; set; }
            public string SelfProtectionHint { get; set; } = "";
            public List<string> BlockedPaths { get; set; } = new List<string>();
            public List<string> PendingRebootPaths { get; set; } = new List<string>();
        }


        private static readonly HashSet<string> UnsafeGenericFolderNames = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            "windows", "system32", "syswow64", "program files", "program files (x86)", "programdata",
            "users", "administrator", "public", "microsoft", "common files", "appdata", "roaming",
            "local", "locallow", "temp", "tmp", "desktop", "documents", "downloads", "packages",
            "windowsapps", "google", "tencent", "adobe", "nvidia corporation", "intel", "amd",
            "valve", "steam", "steamapps", "common", "bin", "app", "data", "cache", "logs",
            "code", "node", "nodejs", "java", "python", "edge", "chrome", "office", "games",
            "tools", "software", "program", "system", "driver", "drivers", "runtime", "shared",
            "update", "updater", "default", "config", "settings", "files", "media", "video", "audio"
        };

        // =========================================================================
        // 1. INSTALLED APPS SCANNER (Win32 Registry + Optional UWP Store Apps)
        // =========================================================================

        public static Task<List<InstalledAppInfo>> ScanInstalledAppsAsync(bool includeUwp, CancellationToken token = default(CancellationToken))
        {
            return Task.Run(delegate
            {
                var list = new List<InstalledAppInfo>();
                var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

                ScanUninstallHive(Registry.LocalMachine, @"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall", "HKLM", list, seen, token);
                ScanUninstallHive(Registry.LocalMachine, @"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall", "HKLM32", list, seen, token);
                ScanUninstallHive(Registry.CurrentUser, @"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall", "HKCU", list, seen, token);

                token.ThrowIfCancellationRequested();
                if (includeUwp)
                {
                    ScanUwpApps(list, seen);
                }

                token.ThrowIfCancellationRequested();
                list.Sort(delegate(InstalledAppInfo a, InstalledAppInfo b)
                {
                    return string.Compare(a.DisplayName, b.DisplayName, StringComparison.CurrentCultureIgnoreCase);
                });
                return list;
            });
        }

        private static void ScanUninstallHive(RegistryKey root, string subPath, string hiveTag, List<InstalledAppInfo> list, HashSet<string> seen, CancellationToken token)
        {
            try
            {
                using (var key = root.OpenSubKey(subPath, false))
                {
                    if (key == null) return;
                    foreach (string name in key.GetSubKeyNames())
                    {
                        if (token.IsCancellationRequested) return;
                        try
                        {
                            using (var sk = key.OpenSubKey(name, false))
                            {
                                if (sk == null) continue;
                                string displayName = Convert.ToString(sk.GetValue("DisplayName") ?? "").Trim();
                                if (string.IsNullOrEmpty(displayName)) continue;

                                object sysComp = sk.GetValue("SystemComponent");
                                if (sysComp != null && Convert.ToInt32(sysComp) == 1) continue;

                                string parentName = Convert.ToString(sk.GetValue("ParentKeyName") ?? "");
                                if (!string.IsNullOrEmpty(parentName)) continue;

                                string releaseType = Convert.ToString(sk.GetValue("ReleaseType") ?? "");
                                if (releaseType.IndexOf("Update", StringComparison.OrdinalIgnoreCase) >= 0 ||
                                    releaseType.IndexOf("Hotfix", StringComparison.OrdinalIgnoreCase) >= 0)
                                    continue;

                                string uninstall = Convert.ToString(sk.GetValue("UninstallString") ?? "").Trim();
                                string quietUninstall = Convert.ToString(sk.GetValue("QuietUninstallString") ?? "").Trim();
                                if (string.IsNullOrEmpty(uninstall) && string.IsNullOrEmpty(quietUninstall)) continue;

                                string dedupKey = (displayName + "|" + uninstall).ToLowerInvariant();
                                if (!seen.Add(dedupKey)) continue;

                                long sizeKb = 0;
                                object est = sk.GetValue("EstimatedSize");
                                if (est != null) { try { sizeKb = Convert.ToInt64(est); } catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.ScanUninstallHive", diagEx); } }

                                string installLoc = Convert.ToString(sk.GetValue("InstallLocation") ?? "").Trim().Trim('"');
                                string displayIcon = Convert.ToString(sk.GetValue("DisplayIcon") ?? "").Trim();
                                string installDate = FormatInstallDate(Convert.ToString(sk.GetValue("InstallDate") ?? "").Trim());

                                string cleanIco = CleanIconPath(displayIcon);
                                bool hasDir = !string.IsNullOrEmpty(installLoc) && Directory.Exists(installLoc);
                                string ghostReason;
                                bool isGhost = DetectGhostUninstallEntry(uninstall, quietUninstall, installLoc, hasDir, out ghostReason);

                                list.Add(new InstalledAppInfo
                                {
                                    Id = hiveTag + ":" + name,
                                    DisplayName = displayName,
                                    DisplayVersion = Convert.ToString(sk.GetValue("DisplayVersion") ?? "").Trim(),
                                    Publisher = Convert.ToString(sk.GetValue("Publisher") ?? "").Trim(),
                                    InstallDate = installDate,
                                    EstimatedSizeBytes = sizeKb * 1024L,
                                    InstallLocation = installLoc,
                                    DisplayIcon = cleanIco,
                                    UninstallString = uninstall,
                                    QuietUninstallString = quietUninstall,
                                    RegistryHive = hiveTag,
                                    RegistrySubKey = subPath + "\\" + name,
                                    IsUwp = false,
                                    HasIconFile = !string.IsNullOrEmpty(cleanIco) && File.Exists(cleanIco),
                                    HasInstallDir = hasDir,
                                    IsGhostEntry = isGhost,
                                    GhostReason = ghostReason
                                });
                            }
                        }
                        catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.ScanUninstallHive", diagEx); }
                    }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.ScanUninstallHive", diagEx); }
        }

        private static void ScanUwpApps(List<InstalledAppInfo> list, HashSet<string> seen)
        {
            try
            {
                var psi = new ProcessStartInfo("powershell.exe",
                    "-NoProfile -NonInteractive -Command \"Get-AppxPackage | Where-Object { -not $_.IsFramework -and -not $_.NonRemovable -and $_.SignatureKind -eq 'Store' } | ForEach-Object { $_.Name + '|' + $_.Version + '|' + $_.Publisher + '|' + $_.PackageFullName + '|' + $_.InstallLocation }\"")
                {
                    UseShellExecute = false,
                    CreateNoWindow = true,
                    RedirectStandardOutput = true,
                    StandardOutputEncoding = Encoding.UTF8
                };
                using (var p = Process.Start(psi))
                {
                    string outText = p.StandardOutput.ReadToEnd();
                    p.WaitForExit(8000);
                    foreach (string line in outText.Split(new[] { '\r', '\n' }, StringSplitOptions.RemoveEmptyEntries))
                    {
                        string[] parts = line.Split('|');
                        if (parts.Length < 4) continue;
                        string appName = parts[0].Trim();
                        string fullName = parts[3].Trim();
                        if (string.IsNullOrEmpty(appName) || string.IsNullOrEmpty(fullName)) continue;
                        if (!seen.Add("uwp:" + fullName.ToLowerInvariant())) continue;

                        string uwpLoc = parts.Length >= 5 ? parts[4].Trim() : "";
                        list.Add(new InstalledAppInfo
                        {
                            Id = "UWP:" + fullName,
                            DisplayName = appName,
                            DisplayVersion = parts[1].Trim(),
                            Publisher = CleanUwpPublisher(parts[2].Trim()),
                            InstallDate = "商店应用",
                            EstimatedSizeBytes = 0,
                            InstallLocation = uwpLoc,
                            PackageFullName = fullName,
                            RegistryHive = "UWP",
                            IsUwp = true,
                            HasIconFile = false,
                            HasInstallDir = !string.IsNullOrEmpty(uwpLoc) && Directory.Exists(uwpLoc)
                        });
                    }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.ScanUwpApps", diagEx); }
        }

        private static string CleanUwpPublisher(string pub)
        {
            var m = Regex.Match(pub, @"CN=([^,]+)", RegexOptions.IgnoreCase);
            return m.Success ? m.Groups[1].Value.Trim('"') : pub;
        }

        private static string FormatInstallDate(string raw)
        {
            if (raw.Length == 8 && Regex.IsMatch(raw, @"^\d{8}$"))
            {
                return raw.Substring(0, 4) + "-" + raw.Substring(4, 2) + "-" + raw.Substring(6, 2);
            }
            return raw;
        }

        /// <summary>
        /// Accurately detects dead "ghost shell" uninstall entries whose uninstaller executable no longer exists on disk
        /// (NEVER false-positives on MSI / rundll32 / cmd / PowerShell / Windows built-in commands!).
        /// </summary>
        private static bool DetectGhostUninstallEntry(string uninstall, string quietUninstall, string installLoc, bool hasDir, out string reason)
        {
            reason = "";
            string cmd = !string.IsNullOrEmpty(uninstall) ? uninstall : quietUninstall;
            if (string.IsNullOrWhiteSpace(cmd)) return false;

            string exe, args;
            SplitCommandLine(cmd, out exe, out args);
            if (string.IsNullOrWhiteSpace(exe)) return false;

            string exeNorm = Environment.ExpandEnvironmentVariables(exe.Trim().Trim('"'));
            string exeName = "";
            try { exeName = Path.GetFileName(exeNorm).ToLowerInvariant(); } catch { return false; }

            // Never flag system-hosted uninstallers (msiexec, rundll32, cmd, powershell, control, wscript) as missing-exe ghosts
            if (exeName == "msiexec.exe" || exeName == "msiexec" || exeName == "rundll32.exe" ||
                exeName == "cmd.exe" || exeName == "powershell.exe" || exeName == "wscript.exe" ||
                exeName == "cscript.exe" || exeName == "control.exe")
            {
                return false;
            }

            // Only evaluate entries with an explicit rooted path (e.g. C:\... or D:\...)
            bool isRooted = false;
            try { isRooted = Path.IsPathRooted(exeNorm); } catch { return false; }
            if (!isRooted) return false;

            bool uninstExists = File.Exists(exeNorm);
            if (!uninstExists)
            {
                if (!hasDir)
                {
                    reason = "原卸载程序与安装目录均已不存在（空壳残留）";
                    return true;
                }
                // Even if an empty install folder remains, check if the folder has zero executables left!
                try
                {
                    bool anyExe = Directory.EnumerateFiles(installLoc, "*.exe", SearchOption.TopDirectoryOnly).Any();
                    if (!anyExe)
                    {
                        reason = "原卸载程序已丢失且目录无主程序（空壳残留）";
                        return true;
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.DetectGhostUninstallEntry", diagEx); }
            }
            return false;
        }

        private static readonly HashSet<string> GenericAppSubfolders = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            "bin", "bin32", "bin64", "utils", "util", "uninst", "uninstall", "uninstaller", "setup", "install", "installer",
            "app", "application", "program", "main", "softmgr", "safemon", "x64", "x86", "win64", "win32",
            "resources", "client", "core", "current"
        };

        private static readonly Regex VersionSubfolderRegex = new Regex(
            @"^(v?\d+(\.\d+)+|app-\d+.*)$",
            RegexOptions.IgnoreCase | RegexOptions.Compiled);

        private static bool IsGenericOrVersionSubfolder(string leaf)
        {
            if (string.IsNullOrWhiteSpace(leaf)) return false;
            return GenericAppSubfolders.Contains(leaf) || VersionSubfolderRegex.IsMatch(leaf.Trim());
        }

        /// <summary>
        /// Safely infers an app's OWN dedicated installation directory even when Registry InstallLocation is empty
        /// (e.g., Adobe Creative Cloud -> C:\Program Files (x86)\Adobe\Adobe Creative Cloud,
        ///  微信 -> D:\WeChat, 360安全卫士 -> C:\Program Files (x86)\360\360Safe, NEVER a shared container!).
        /// Returns null if no safe app-specific directory can be proven.
        /// </summary>
        public static string InferSafeAppDirectory(InstalledAppInfo app)
        {
            if (app == null || app.IsUwp) return null;

            if (!string.IsNullOrWhiteSpace(app.InstallLocation))
            {
                string rawLoc = Environment.ExpandEnvironmentVariables(app.InstallLocation.Trim().Trim('"'));
                if (!string.IsNullOrEmpty(rawLoc) && Directory.Exists(rawLoc) && IsSafeRemovableDir(rawLoc) && !IsSharedContainerDir(rawLoc))
                {
                    return Path.GetFullPath(rawLoc).TrimEnd('\\');
                }
            }

            // Build meaningful name tokens from BOTH DisplayName and Publisher
            var nameTokens = new List<string>();
            var stopTokens = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
            {
                "the", "for", "and", "inc", "ltd", "llc", "corp", "corporation", "co",
                "app", "desktop", "service", "windows", "x64", "x86", "64bit", "32bit",
                "software", "technology", "technologies"
            };
            string combinedIdentity = (app.DisplayName ?? "") + " " + (app.Publisher ?? "");
            foreach (Match m in Regex.Matches(combinedIdentity, @"[\u4e00-\u9fa5]{2,}|[a-zA-Z0-9]{3,}"))
            {
                string tok = m.Value.ToLowerInvariant();
                if (!stopTokens.Contains(tok) && !nameTokens.Contains(tok))
                    nameTokens.Add(tok);
            }

            string windowsDir = Environment.GetFolderPath(Environment.SpecialFolder.Windows) ?? "";
            var candidateCmds = new[]
            {
                Tuple.Create(app.UninstallString, true),
                Tuple.Create(app.QuietUninstallString, true),
                Tuple.Create(app.DisplayIcon, false)
            };

            foreach (var entry in candidateCmds)
            {
                string raw = entry.Item1;
                bool isUninstallCmd = entry.Item2;
                if (string.IsNullOrWhiteSpace(raw)) continue;

                string exe, args;
                SplitCommandLine(raw, out exe, out args);
                if (string.IsNullOrWhiteSpace(exe)) continue;

                string exeNorm = Environment.ExpandEnvironmentVariables(exe.Trim().Trim('"'));
                string exeName = "";
                try { exeName = Path.GetFileName(exeNorm).ToLowerInvariant(); } catch { continue; }
                if (exeName == "msiexec.exe" || exeName == "msiexec" || exeName == "rundll32.exe" ||
                    exeName == "cmd.exe" || exeName == "powershell.exe" || exeName == "wscript.exe" ||
                    exeName == "cscript.exe" || exeName == "control.exe")
                    continue;

                try
                {
                    if (!Path.IsPathRooted(exeNorm)) continue;
                    string dir = Path.GetDirectoryName(exeNorm);
                    if (string.IsNullOrEmpty(dir) || !Directory.Exists(dir)) continue;

                    // Never infer anything inside Windows (e.g. C:\Windows\Installer)
                    if (!string.IsNullOrEmpty(windowsDir) &&
                        dir.StartsWith(windowsDir.TrimEnd('\\'), StringComparison.OrdinalIgnoreCase))
                        continue;

                    // Walk up through up to 3 levels of generic/version subfolders
                    string leaf = Path.GetFileName(dir.TrimEnd('\\')) ?? "";
                    for (int step = 0; step < 3 && IsGenericOrVersionSubfolder(leaf); step++)
                    {
                        string parent = Path.GetDirectoryName(dir.TrimEnd('\\'));
                        if (!string.IsNullOrEmpty(parent) && Directory.Exists(parent) &&
                            IsSafeRemovableDir(parent) && !IsSharedContainerDir(parent))
                        {
                            dir = parent;
                            leaf = Path.GetFileName(dir.TrimEnd('\\')) ?? "";
                        }
                        else
                        {
                            break;
                        }
                    }

                    if (!IsSafeRemovableDir(dir) || IsSharedContainerDir(dir)) continue;
                    string leafLower = leaf.ToLowerInvariant();
                    if (UnsafeGenericFolderNames.Contains(leafLower)) continue;

                    // Match against DisplayName / Publisher tokens
                    bool tokenHit = nameTokens.Any(t => leafLower.Contains(t));
                    if (tokenHit)
                        return Path.GetFullPath(dir).TrimEnd('\\');

                    // Crucial fix for Chinese DisplayName + English folder name (e.g. 微信 -> D:\WeChat, 360安全卫士 -> ...\360Safe):
                    // When the path came directly from UninstallString/QuietUninstallString and passed all safety/shared-container guards, accept it.
                    if (isUninstallCmd)
                        return Path.GetFullPath(dir).TrimEnd('\\');
                }
                catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.InferSafeAppDirectory", diagEx); }
            }
            return null;
        }

        /// <summary>
        /// Finds running processes whose executable resides inside this app's dedicated install directory (never touches Windows or DeskPilot!).
        /// Uses QueryFullProcessImageNameW so elevated/SYSTEM/service processes are reliably detected even when non-elevated.
        /// Returns Tuple(pid, processName, exePath).
        /// </summary>
        public static List<Tuple<int, string, string>> FindRunningAppProcesses(InstalledAppInfo app)
        {
            var hits = new List<Tuple<int, string, string>>();
            string appDir = InferSafeAppDirectory(app);
            if (string.IsNullOrEmpty(appDir)) return hits;

            string prefix = appDir.TrimEnd('\\').ToLowerInvariant() + "\\";
            int selfPid = Process.GetCurrentProcess().Id;

            foreach (var p in Process.GetProcesses())
            {
                try
                {
                    if (p.Id <= 4 || p.Id == selfPid) continue;
                    string modPath = TryGetProcessImagePath(p.Id);
                    if (!string.IsNullOrEmpty(modPath) && modPath.ToLowerInvariant().StartsWith(prefix))
                    {
                        hits.Add(Tuple.Create(p.Id, p.ProcessName, modPath));
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.FindRunningAppProcesses", diagEx); }
                finally
                {
                    try { p.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.FindRunningAppProcesses", diagEx); }
                }
            }
            return hits;
        }

        /// <summary>
        /// Terminates running processes of an app being force-uninstalled, automatically escalating via --elevated-clean if any process requires Admin!
        /// </summary>
        public static Task<Tuple<int, int>> TerminateAppProcessesAsync(IEnumerable<int> pids)
        {
            var list = pids != null ? pids.Distinct().ToList() : new List<int>();
            return Task.Run(delegate
            {
                int killed = 0;
                var failedPids = new List<int>();
                foreach (int pid in list)
                {
                    if (KillProcessIdSafe(pid)) killed++;
                    else failedPids.Add(pid);
                }

                if (failedPids.Count > 0 && !IsRunningAsAdministrator())
                {
                    var plan = new ElevatedCleanupPlan();
                    plan.ProcessIdsToKill.AddRange(failedPids);
                    var elevRes = InvokeElevatedCleanupHelper(plan);
                    killed += elevRes.KilledPids;
                    int stillFailed = Math.Max(0, failedPids.Count - elevRes.KilledPids);
                    return Tuple.Create(killed, stillFailed);
                }

                return Tuple.Create(killed, failedPids.Count);
            });
        }

        /// <summary>
        /// Checks whether an app is STILL genuinely installed after running its official uninstaller
        /// (e.g., user clicked Cancel or Adobe refused to uninstall due to dependent apps).
        /// </summary>
        public static bool VerifyAppStillPresent(InstalledAppInfo app)
        {
            if (app == null || app.IsUwp) return false;
            bool regStillThere = !string.IsNullOrEmpty(app.RegistrySubKey) && RegistrySubKeyExists(app.RegistryHive, app.RegistrySubKey);
            if (!regStillThere) return false;

            // Check if the official uninstaller .exe OR dedicated install dir with executables still exists on disk
            string cmd = !string.IsNullOrEmpty(app.UninstallString) ? app.UninstallString : app.QuietUninstallString;
            if (!string.IsNullOrEmpty(cmd))
            {
                string exe, args;
                SplitCommandLine(cmd, out exe, out args);
                if (!string.IsNullOrEmpty(exe))
                {
                    string exeNorm = Environment.ExpandEnvironmentVariables(exe.Trim().Trim('"'));
                    try
                    {
                        if (Path.IsPathRooted(exeNorm) && File.Exists(exeNorm))
                            return true;
                    }
                    catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.VerifyAppStillPresent", diagEx); }
                }
            }

            string dir = InferSafeAppDirectory(app);
            if (!string.IsNullOrEmpty(dir) && Directory.Exists(dir))
            {
                try
                {
                    if (Directory.EnumerateFiles(dir, "*.exe", SearchOption.AllDirectories).Any())
                        return true;
                }
                catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.VerifyAppStillPresent", diagEx); }
            }
            return false;
        }

        private static HashSet<int> GetDescendantProcessIds(int rootPid)
        {
            var result = new HashSet<int>();
            var parentToChildren = new Dictionary<int, List<int>>();
            IntPtr snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if (snap == IntPtr.Zero || snap == new IntPtr(-1)) return result;
            try
            {
                var pe = new PROCESSENTRY32W { dwSize = (uint)Marshal.SizeOf(typeof(PROCESSENTRY32W)) };
                if (Process32FirstW(snap, ref pe))
                {
                    do
                    {
                        int pid = (int)pe.th32ProcessID;
                        int ppid = (int)pe.th32ParentProcessID;
                        List<int> ch;
                        if (!parentToChildren.TryGetValue(ppid, out ch)) { ch = new List<int>(); parentToChildren[ppid] = ch; }
                        ch.Add(pid);
                    } while (Process32NextW(snap, ref pe));
                }
            }
            finally
            {
                CloseHandle(snap);
            }

            var queue = new Queue<int>();
            queue.Enqueue(rootPid);
            while (queue.Count > 0)
            {
                int cur = queue.Dequeue();
                List<int> ch;
                if (parentToChildren.TryGetValue(cur, out ch))
                {
                    foreach (int c in ch)
                    {
                        if (result.Add(c)) queue.Enqueue(c);
                    }
                }
            }
            return result;
        }

        /// <summary>
        /// Directly removes dead ghost uninstall registry entries + orphaned shortcuts pointing to them.
        /// Automatically handles HKLM UAC (zero-restart --elevated-clean helper) AND SYSTEM/Deny-ACL keys (like Adobe Genuine Service!).
        /// Returns Tuple(removedCount, failedOrDeniedCount, shortcutCleanedCount).
        /// </summary>
        public static Task<Tuple<int, int, int>> RemoveGhostEntriesAsync(IEnumerable<InstalledAppInfo> ghosts)
        {
            var list = ghosts != null ? ghosts.ToList() : new List<InstalledAppInfo>();
            return Task.Run(delegate
            {
                int removed = 0;
                int failed = 0;
                int shortcutsRemoved = 0;
                var deniedGhosts = new List<InstalledAppInfo>();
                var removedGhosts = new List<InstalledAppInfo>();

                foreach (var app in list)
                {
                    if (app == null || app.IsUwp || string.IsNullOrEmpty(app.RegistrySubKey)) continue;
                    bool denied;
                    if (ForceDeleteRegistrySubKeyTree(app.RegistryHive, app.RegistrySubKey, out denied))
                    {
                        removed++;
                        removedGhosts.Add(app);
                    }
                    else if (denied && !IsRunningAsAdministrator())
                    {
                        deniedGhosts.Add(app);
                    }
                    else
                    {
                        failed++;
                    }
                }

                // Zero-Restart On-Demand Elevation: run 1 clean UAC helper for all HKLM / protected-ACL ghost entries!
                if (deniedGhosts.Count > 0)
                {
                    var plan = new ElevatedCleanupPlan();
                    foreach (var g in deniedGhosts)
                    {
                        plan.RegKeys.Add(new ElevatedRegKeySpec { Hive = g.RegistryHive, SubPath = g.RegistrySubKey });
                    }
                    var elevRes = InvokeElevatedCleanupHelper(plan);
                    foreach (var g in deniedGhosts)
                    {
                        if (!RegistrySubKeyExists(g.RegistryHive, g.RegistrySubKey))
                        {
                            removed++;
                            removedGhosts.Add(g);
                        }
                        else
                        {
                            failed++;
                        }
                    }
                }

                // Clean broken Desktop/StartMenu shortcuts strictly matching removed ghosts
                var brokenLnks = new List<string>();
                string[] sDirs = new[]
                {
                    Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory),
                    Environment.GetFolderPath(Environment.SpecialFolder.CommonDesktopDirectory),
                    Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData), @"Microsoft\Windows\Start Menu\Programs")
                };
                foreach (var app in removedGhosts)
                {
                    try
                    {
                        foreach (string sd in sDirs)
                        {
                            if (string.IsNullOrEmpty(sd) || !Directory.Exists(sd)) continue;
                            foreach (string lnk in Directory.GetFiles(sd, "*.lnk", SearchOption.TopDirectoryOnly))
                            {
                                string bn = Path.GetFileNameWithoutExtension(lnk);
                                if (!bn.Equals(app.DisplayName, StringComparison.OrdinalIgnoreCase)) continue;
                                var sc = Win32Desktop.ResolveShortcut(lnk);
                                if (!sc.Exists && !brokenLnks.Contains(lnk)) brokenLnks.Add(lnk);
                            }
                        }
                    }
                    catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.RemoveGhostEntriesAsync", diagEx); }
                }
                if (brokenLnks.Count > 0)
                {
                    var r = Win32Desktop.MoveToRecycleBin(brokenLnks);
                    shortcutsRemoved += r.Count(x => x.Ok);
                }

                return Tuple.Create(removed, failed, shortcutsRemoved);
            });
        }

        private static string CleanIconPath(string raw)
        {
            if (string.IsNullOrEmpty(raw)) return "";
            string s = raw.Trim().Trim('"');
            int comma = s.LastIndexOf(',');
            if (comma > 2) s = s.Substring(0, comma).Trim().Trim('"');
            return s;
        }

        // =========================================================================
        // 2. RUN UNINSTALLER + DEEP LEFTOVER SCANNER & CLEANER
        // =========================================================================

        public static Task<string> RunOfficialUninstallerAsync(InstalledAppInfo app, bool silent)
        {
            return Task.Run(delegate
            {
                if (app.IsUwp && !string.IsNullOrEmpty(app.PackageFullName))
                {
                    var psi = new ProcessStartInfo("powershell.exe",
                        "-NoProfile -NonInteractive -Command \"Remove-AppxPackage -Package '" + app.PackageFullName.Replace("'", "''") + "'\"")
                    {
                        UseShellExecute = false,
                        CreateNoWindow = true
                    };
                    using (var p = Process.Start(psi))
                    {
                        p.WaitForExit(30000);
                    }
                    return "商店应用已卸载完成";
                }

                string cmd = (silent && !string.IsNullOrEmpty(app.QuietUninstallString))
                    ? app.QuietUninstallString
                    : (!string.IsNullOrEmpty(app.UninstallString) ? app.UninstallString : app.QuietUninstallString);

                if (string.IsNullOrEmpty(cmd))
                    return "未找到官方卸载程序，可直接扫描并强制清理残留";

                string exe, args;
                SplitCommandLine(cmd, out exe, out args);

                // Handle MsiExec /I -> /X cleanly
                if (exe.EndsWith("msiexec.exe", StringComparison.OrdinalIgnoreCase) || exe.Equals("msiexec", StringComparison.OrdinalIgnoreCase))
                {
                    args = Regex.Replace(args, @"/I\b", "/X", RegexOptions.IgnoreCase);
                    if (silent && args.IndexOf("/qn", StringComparison.OrdinalIgnoreCase) < 0 && args.IndexOf("/passive", StringComparison.OrdinalIgnoreCase) < 0)
                        args += " /passive /norestart";
                }

                var startInfo = new ProcessStartInfo(exe, args) { UseShellExecute = true };
                using (var proc = Process.Start(startInfo))
                {
                    if (proc != null)
                    {
                        int rootPid = proc.Id;
                        var trackedPids = new HashSet<int>();
                        trackedPids.Add(rootPid);
                        var sw = Stopwatch.StartNew();

                        // Track BOTH the root uninstaller AND any child processes it spawns (fixes Adobe / NSIS stub early-exit!)
                        while (sw.ElapsedMilliseconds < 180000)
                        {
                            foreach (int cpid in GetDescendantProcessIds(rootPid))
                                trackedPids.Add(cpid);

                            bool anyAlive = false;
                            foreach (int pid in trackedPids.ToList())
                            {
                                try
                                {
                                    using (var p = Process.GetProcessById(pid))
                                    {
                                        if (!p.HasExited) { anyAlive = true; break; }
                                    }
                                }
                                catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.RunOfficialUninstallerAsync", diagEx); }
                            }
                            if (!anyAlive) break;
                            Thread.Sleep(450);
                        }
                    }
                }
                return "官方卸载程序已结束，请检查下方残留项";
            });
        }

        public static Task<List<LeftoverItem>> ScanLeftoversAsync(InstalledAppInfo app, bool forceMode = false)
        {
            return Task.Run(delegate
            {
                var found = new List<LeftoverItem>();
                var seenPaths = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

                bool stillPresentAfterNormalUninstall = !forceMode && VerifyAppStillPresent(app);

                // Build safe match tokens from App DisplayName (strict minimum length >= 4 to NEVER match unrelated folders!)
                string cleanName = Regex.Replace(app.DisplayName ?? "", @"\s*(\([^)]*\)|v?\d+(\.\d+)+|x64|x86|64-bit|32-bit)\s*", " ", RegexOptions.IgnoreCase).Trim();
                var candidateNames = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
                if (!string.IsNullOrEmpty(app.DisplayName) && app.DisplayName.Length >= 4) candidateNames.Add(app.DisplayName);
                if (!string.IsNullOrEmpty(cleanName) && cleanName.Length >= 4) candidateNames.Add(cleanName);

                // Infer dedicated install directory even when Registry InstallLocation is empty (e.g. Adobe Creative Cloud!)
                string effectiveInstallDir = InferSafeAppDirectory(app);
                string installDirName = "";
                if (!string.IsNullOrEmpty(effectiveInstallDir))
                {
                    string trimLoc = effectiveInstallDir.TrimEnd('\\');
                    installDirName = Path.GetFileName(trimLoc);
                    if (!string.IsNullOrEmpty(installDirName) && installDirName.Length >= 4 && !UnsafeGenericFolderNames.Contains(installDirName))
                        candidateNames.Add(installDirName);
                }

                // 1. Dedicated install folder (guard against shared containers; in forceMode keep Selected=true even for >2GB apps with a clear size note!)
                if (!string.IsNullOrEmpty(effectiveInstallDir) && Directory.Exists(effectiveInstallDir) && IsSafeRemovableDir(effectiveInstallDir))
                {
                    string norm = Path.GetFullPath(effectiveInstallDir).TrimEnd('\\');
                    if (seenPaths.Add(norm))
                    {
                        long dirSize = ComputeDirSizeFast(norm);
                        bool isSharedContainer = IsSharedContainerDir(norm);
                        bool looksSharedOrHuge = LooksLikeSharedOrHugeFolder(norm, dirSize);
                        string reasonText;
                        bool selected;
                        if (forceMode)
                        {
                            selected = !isSharedContainer;
                            if (isSharedContainer)
                                reasonText = "⚠ 疑似共享根目录，请人工核对后再勾选";
                            else if (looksSharedOrHuge)
                                reasonText = "强力卸载目标：软件主安装目录（约 " + FormatBytesBrief(dirSize) + "，将彻底删除，请确认）";
                            else
                                reasonText = "强力卸载目标：软件独立安装目录（将彻底删除）";
                        }
                        else
                        {
                            selected = !looksSharedOrHuge && !stillPresentAfterNormalUninstall;
                            reasonText = looksSharedOrHuge
                                ? "⚠ 体积过大(>2GB)或疑似共享目录，请人工核对后再勾选"
                                : (stillPresentAfterNormalUninstall
                                    ? "⚠ 原程序仍在（卸载可能被取消或拒绝），默认不勾选"
                                    : "原程序安装目录残留");
                        }

                        found.Add(new LeftoverItem
                        {
                            Kind = "dir",
                            Path = norm,
                            Reason = reasonText,
                            SizeBytes = dirSize,
                            Selected = selected,
                            ForcePermanentDelete = forceMode,
                            IsMainInstallDir = true
                        });
                    }
                }

                // 1b. Associated Windows Services whose binary resides inside effectiveInstallDir
                if (!string.IsNullOrEmpty(effectiveInstallDir))
                {
                    foreach (string svcName in FindServicesInDirectory(effectiveInstallDir))
                    {
                        if (seenPaths.Add("service:" + svcName))
                        {
                            found.Add(new LeftoverItem
                            {
                                Kind = "service",
                                Path = svcName,
                                Reason = forceMode
                                    ? "关联 Windows 服务（强力卸载将停用并删除）"
                                    : (stillPresentAfterNormalUninstall
                                        ? "关联 Windows 服务（卸载未完成，默认不勾选）"
                                        : "关联 Windows 服务（将停用并删除）"),
                                SizeBytes = 0,
                                Selected = forceMode || !stillPresentAfterNormalUninstall
                            });
                        }
                    }
                }

                // 2. AppData (Roaming / Local) & ProgramData folders matching exact app name / install folder name
                string[] appDataRoots = new[]
                {
                    Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData),
                    Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                    Environment.GetFolderPath(Environment.SpecialFolder.CommonApplicationData)
                };
                foreach (string root in appDataRoots)
                {
                    if (string.IsNullOrEmpty(root) || !Directory.Exists(root)) continue;
                    foreach (string cand in candidateNames)
                    {
                        if (UnsafeGenericFolderNames.Contains(cand)) continue;
                        string probe = Path.Combine(root, cand);
                        if (Directory.Exists(probe) && IsSafeRemovableDir(probe))
                        {
                            string norm = Path.GetFullPath(probe).TrimEnd('\\');
                            if (seenPaths.Add(norm))
                            {
                                found.Add(new LeftoverItem
                                {
                                    Kind = "dir",
                                    Path = norm,
                                    Reason = stillPresentAfterNormalUninstall ? "应用配置目录（卸载未完成，默认不勾选）" : "应用配置/缓存残留目录",
                                    SizeBytes = ComputeDirSizeFast(norm),
                                    Selected = !stillPresentAfterNormalUninstall,
                                    ForcePermanentDelete = forceMode
                                });
                            }
                        }
                    }
                }

                // 3. Orphaned Desktop & Start Menu shortcuts pointing to effectiveInstallDir or matching exact app name
                string[] shortcutDirs = new[]
                {
                    Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory),
                    Environment.GetFolderPath(Environment.SpecialFolder.CommonDesktopDirectory),
                    Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData), @"Microsoft\Windows\Start Menu\Programs"),
                    Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.CommonApplicationData), @"Microsoft\Windows\Start Menu\Programs")
                };
                string normInstallPrefix = (!string.IsNullOrEmpty(effectiveInstallDir) && IsSafeRemovableDir(effectiveInstallDir))
                    ? Path.GetFullPath(effectiveInstallDir).TrimEnd('\\').ToLowerInvariant() + "\\"
                    : null;

                foreach (string sdir in shortcutDirs)
                {
                    if (string.IsNullOrEmpty(sdir) || !Directory.Exists(sdir)) continue;
                    try
                    {
                        foreach (string lnk in Directory.GetFiles(sdir, "*.lnk", SearchOption.TopDirectoryOnly))
                        {
                            string baseName = Path.GetFileNameWithoutExtension(lnk);
                            bool match = candidateNames.Contains(baseName);
                            if (!match && normInstallPrefix != null)
                            {
                                var sc = Win32Desktop.ResolveShortcut(lnk);
                                if (!string.IsNullOrEmpty(sc.TargetPath) && sc.TargetPath.ToLowerInvariant().StartsWith(normInstallPrefix))
                                    match = true;
                            }
                            if (match && seenPaths.Add(lnk))
                            {
                                found.Add(new LeftoverItem
                                {
                                    Kind = "shortcut",
                                    Path = lnk,
                                    Reason = stillPresentAfterNormalUninstall ? "应用快捷方式（卸载未完成，默认不勾选）" : "残留快捷方式",
                                    SizeBytes = new FileInfo(lnk).Length,
                                    Selected = !stillPresentAfterNormalUninstall,
                                    ForcePermanentDelete = forceMode
                                });
                            }
                        }
                    }
                    catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.ScanLeftoversAsync", diagEx); }
                }

                // 4. Orphaned Registry Uninstall entry (NEVER auto-check if normal uninstall was cancelled/refused!)
                if (!app.IsUwp && !string.IsNullOrEmpty(app.RegistrySubKey))
                {
                    if (RegistrySubKeyExists(app.RegistryHive, app.RegistrySubKey))
                    {
                        string regTag = app.RegistryHive == "HKCU" ? "reg_hkcu" : (app.RegistryHive == "HKLM32" ? "reg_hklm32" : "reg_hklm");
                        found.Add(new LeftoverItem
                        {
                            Kind = regTag,
                            Path = app.RegistrySubKey,
                            Reason = stillPresentAfterNormalUninstall
                                ? "⚠ 检测到软件本体仍在（卸载被取消或官方拒绝），默认不勾选"
                                : (forceMode ? "强力卸载目标：卸载列表注册表项" : "卸载列表注册表残留项"),
                            SizeBytes = 0,
                            Selected = !stillPresentAfterNormalUninstall,
                            IsUninstallRegistryKey = true
                        });
                    }
                }

                // 5. Software Registry Keys in HKCU\Software\<App> and HKLM\Software\<App>
                // SAFETY RULE: Require Length >= 5 AND default Selected = false (user must review before deleting permanent registry trees!)
                foreach (string cand in candidateNames)
                {
                    if (cand.Length < 5 || UnsafeGenericFolderNames.Contains(cand)) continue;
                    string hkcuSub = @"Software\" + cand;
                    if (RegistrySubKeyExists("HKCU", hkcuSub) && seenPaths.Add("HKCU\\" + hkcuSub))
                    {
                        found.Add(new LeftoverItem
                        {
                            Kind = "reg_hkcu",
                            Path = hkcuSub,
                            Reason = "用户注册表配置（不可撤销，核对无误后再勾选）",
                            SizeBytes = 0,
                            Selected = false
                        });
                    }
                    string hklmSub = @"SOFTWARE\" + cand;
                    if (RegistrySubKeyExists("HKLM", hklmSub) && seenPaths.Add("HKLM\\" + hklmSub))
                    {
                        found.Add(new LeftoverItem
                        {
                            Kind = "reg_hklm",
                            Path = hklmSub,
                            Reason = "系统注册表配置（不可撤销，核对无误后再勾选）",
                            SizeBytes = 0,
                            Selected = false
                        });
                    }
                }

                // 6. Orphaned Startup Run entries pointing to this app
                foreach (var st in ScanStartupEntries())
                {
                    bool hit = candidateNames.Contains(st.Name);
                    if (!hit && normInstallPrefix != null && !string.IsNullOrEmpty(st.ResolvedExe) &&
                        st.ResolvedExe.ToLowerInvariant().StartsWith(normInstallPrefix))
                    {
                        hit = true;
                    }
                    if (hit && (st.Source == "HKCU_Run" || st.Source == "HKLM_Run" || st.Source == "HKLM32_Run"))
                    {
                        string key = st.Source + "|" + st.Name;
                        if (seenPaths.Add(key))
                        {
                            found.Add(new LeftoverItem
                            {
                                Kind = "reg_run",
                                Path = st.Source,
                                ValueName = st.Name,
                                Reason = stillPresentAfterNormalUninstall ? "开机自启项（卸载未完成，默认不勾选）" : "开机自启注册表残留",
                                SizeBytes = 0,
                                Selected = !stillPresentAfterNormalUninstall
                            });
                        }
                    }
                }

                return found;
            });
        }

    }
}
