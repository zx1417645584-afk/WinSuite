using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;
using Microsoft.Win32;

namespace DeskPilot
{
    public sealed class OrphanScanRoot
    {
        public string RootPath { get; set; }
        public string Label { get; set; }
        public long MinBytes { get; set; }
        public bool AllowVendorDrillDown { get; set; }
        public bool IsDataRoot { get; set; }
    }

    public sealed class OrphanAppCandidate
    {
        public string DirectoryPath { get; set; }
        public string FolderName { get; set; }
        public string RootLabel { get; set; }
        public long SizeBytes { get; set; }
        public int FileCount { get; set; }
        public bool RequiresAdmin { get; set; }
        public string Reason { get; set; }
    }

    public sealed class OrphanReferenceIndex
    {
        private static readonly HashSet<string> GenericIgnoredTokens = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            "app", "apps", "application", "applications", "bin", "client", "common", "core", "data",
            "default", "desktop", "driver", "drivers", "engine", "files", "game", "games", "helper",
            "inc", "install", "installer", "launcher", "lib", "libs", "local", "ltd", "llc", "corp",
            "corporation", "co", "microsoft", "msi", "net", "official", "package", "packages", "plugin",
            "plugins", "pro", "product", "program", "programs", "release", "runtime", "sdk", "server",
            "service", "services", "setup", "shared", "software", "studio", "system", "temp", "tmp",
            "tool", "tools", "uninstall", "uninstaller", "update", "updater", "user", "users", "util",
            "utility", "version", "win", "win32", "win64", "windows", "x64", "x86", "amd64", "arm64"
        };

        private static readonly HashSet<string> ShortTwoCharStopWords = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            "co", "do", "go", "id", "in", "io", "is", "it", "js", "ms", "my", "no", "nt",
            "of", "ok", "on", "or", "os", "pc", "py", "sh", "to", "ui", "up", "us", "v1", "v2", "v3", "vs"
        };

        private static readonly HashSet<string> GenericExecutableStems = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            "app", "application", "bootstrap", "bootstrapper", "client", "cmd", "conhost", "control",
            "crashhandler", "crashpad", "crashpadhandler", "crashreporter", "cscript", "daemon", "elevate",
            "game", "handler", "helper", "host", "install", "installer", "launcher", "main", "manager",
            "msiexec", "patch", "patcher", "platform", "powershell", "pwsh", "repair", "rundll32",
            "runner", "server", "service", "setup", "start", "starter", "stub", "svc", "tool", "tray",
            "unins000", "unins001", "uninst", "uninstall", "uninstaller", "update", "updater", "upgrade",
            "util", "utility", "watchdog", "worker", "wscript"
        };

        private static readonly HashSet<string> GenericSubfolderNames = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            "app", "application", "bin", "bin32", "bin64", "client", "cmd", "core", "current", "install",
            "installer", "lib", "libs", "links", "main", "mingw32", "mingw64", "program", "resources",
            "runtime", "scripts", "setup", "shims", "uninst", "uninstall", "uninstaller", "usr",
            "util", "utility", "utils", "win32", "win64", "x64", "x86"
        };

        private static readonly HashSet<string> ContainerRootNames = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            "appdata", "common", "common files", "local", "locallow", "microsoft", "packages",
            "program files", "program files (x86)", "programdata", "programs", "rail_apps", "roaming",
            "steamapps", "steamlibrary", "system32", "syswow64", "users", "wegameapps", "windows", "winget"
        };

        private static readonly Regex VersionFolderRegex = new Regex(
            @"^(v?\d+(\.\d+)+|app-\d+.*)$",
            RegexOptions.IgnoreCase | RegexOptions.Compiled);

        private static readonly Regex GuidRegex = new Regex(
            @"^\{?[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}\}?$",
            RegexOptions.Compiled);

        private static readonly Regex TokenNormalizeRegex = new Regex(@"[^a-z0-9\u4e00-\u9fff]+", RegexOptions.Compiled);

        private readonly HashSet<string> _inspectedExeMetadata = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        private int _inspectedExeCount;
        private const int MaxExeMetadataInspections = 250;

        public HashSet<string> ExactPaths { get; } = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        public HashSet<string> NormalizedNameTokens { get; } = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        public HashSet<string> VendorOrParentTokens { get; } = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        public HashSet<string> ExactShortTokens { get; } = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

        public void AddPath(string rawPath)
        {
            string norm = NormalizePath(rawPath);
            if (string.IsNullOrEmpty(norm)) return;
            ExactPaths.Add(norm);
        }

        public void AddPathWithAppRoot(string rawPath, bool extractPathTokens = true)
        {
            string norm = NormalizePath(rawPath);
            if (string.IsNullOrEmpty(norm)) return;

            string winDir = NormalizePath(Environment.GetFolderPath(Environment.SpecialFolder.Windows));
            if (!string.IsNullOrEmpty(winDir) &&
                (norm.Equals(winDir, StringComparison.OrdinalIgnoreCase) ||
                 norm.StartsWith(winDir + "\\", StringComparison.OrdinalIgnoreCase)))
                return;

            ExactPaths.Add(norm);

            string appRoot = PromoteGenericSubfolderToAppRoot(norm);
            if (!string.IsNullOrEmpty(appRoot) && !appRoot.Equals(norm, StringComparison.OrdinalIgnoreCase))
                ExactPaths.Add(appRoot);

            if (extractPathTokens)
                AddPathDerivedTokens(!string.IsNullOrEmpty(appRoot) ? appRoot : norm);
        }

        public void AddExecutableDirectory(string rawCommandOrPath, bool inspectMetadata = false)
        {
            string exePath = ExtractExecutablePath(rawCommandOrPath);
            if (string.IsNullOrEmpty(exePath)) return;

            string dir = "";
            bool isFile = false;
            try
            {
                if (Directory.Exists(exePath))
                {
                    dir = exePath;
                }
                else
                {
                    dir = Path.GetDirectoryName(exePath) ?? "";
                    isFile = true;
                }
            }
            catch { return; }

            if (string.IsNullOrEmpty(dir)) return;
            string normDir = NormalizePath(dir);
            if (string.IsNullOrEmpty(normDir)) return;

            // Skip generic OS system dirs (e.g. msiexec.exe in C:\Windows\System32)
            string winDir = NormalizePath(Environment.GetFolderPath(Environment.SpecialFolder.Windows));
            if (!string.IsNullOrEmpty(winDir) &&
                (normDir.Equals(winDir, StringComparison.OrdinalIgnoreCase) ||
                 normDir.StartsWith(winDir + "\\", StringComparison.OrdinalIgnoreCase)))
                return;

            AddPathWithAppRoot(normDir, extractPathTokens: true);

            if (isFile)
            {
                try
                {
                    string stem = Path.GetFileNameWithoutExtension(exePath) ?? "";
                    if (!string.IsNullOrWhiteSpace(stem) && !GenericExecutableStems.Contains(stem.Trim()))
                    {
                        AddNameToken(stem);
                        AddShortExactToken(stem);
                    }
                }
                catch (Exception diagEx)
                {
                    DiagLog.Swallow("OrphanReferenceIndex.AddExecutableDirectory", diagEx);
                }

                if (inspectMetadata && _inspectedExeCount < MaxExeMetadataInspections &&
                    exePath.EndsWith(".exe", StringComparison.OrdinalIgnoreCase) &&
                    _inspectedExeMetadata.Add(exePath))
                {
                    InspectExecutableVersionInfo(exePath);
                }
            }
        }

        public void AddShortExactToken(string rawName)
        {
            if (string.IsNullOrWhiteSpace(rawName)) return;
            string norm = NormalizeToken(rawName);
            if (norm.Length != 2) return;
            if (ShortTwoCharStopWords.Contains(norm)) return;
            if (char.IsDigit(norm[0]) && char.IsDigit(norm[1])) return;
            ExactShortTokens.Add(norm);
        }

        public void AddVendorOrParentToken(string rawName)
        {
            if (string.IsNullOrWhiteSpace(rawName)) return;
            string trimmed = rawName.Trim();
            if (GuidRegex.IsMatch(trimmed)) return;
            if (ContainerRootNames.Contains(trimmed)) return;

            string fullNorm = NormalizeToken(trimmed);
            if (IsMeaningfulToken(fullNorm))
                VendorOrParentTokens.Add(fullNorm);

            string[] words = Regex.Split(trimmed, @"[\s\-_\.,\(\)\[\]/\\]+");
            for (int i = 0; i < words.Length; i++)
            {
                string w = NormalizeToken(words[i]);
                if (w.Length >= 4 && IsMeaningfulToken(w))
                    VendorOrParentTokens.Add(w);
            }
        }

        public void AddNameToken(string rawName)
        {
            if (string.IsNullOrWhiteSpace(rawName)) return;
            string trimmed = rawName.Trim();
            if (GuidRegex.IsMatch(trimmed)) return;

            string fullNorm = NormalizeToken(trimmed);
            if (IsMeaningfulToken(fullNorm))
                NormalizedNameTokens.Add(fullNorm);
            else if (fullNorm.Length == 2)
                AddShortExactToken(trimmed);

            // Extract individual significant words (length >= 4) and adjacent short-word pairs (e.g. "G" + "HUB" -> "ghub")
            string[] words = Regex.Split(trimmed, @"[\s\-_\.,\(\)\[\]/\\]+");
            for (int i = 0; i < words.Length; i++)
            {
                string w = NormalizeToken(words[i]);
                if (w.Length >= 4 && IsMeaningfulToken(w))
                    NormalizedNameTokens.Add(w);

                if (i + 1 < words.Length)
                {
                    string nextW = NormalizeToken(words[i + 1]);
                    if (!string.IsNullOrEmpty(w) && !string.IsNullOrEmpty(nextW) &&
                        (w.Length <= 3 || nextW.Length <= 3))
                    {
                        string pair = w + nextW;
                        if (pair.Length >= 4 && IsMeaningfulToken(pair))
                            NormalizedNameTokens.Add(pair);
                    }
                }
            }
        }

        private const uint LOAD_LIBRARY_AS_DATAFILE = 0x00000002;
        private const uint LOAD_LIBRARY_AS_IMAGE_RESOURCE = 0x00000020;

        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        private static extern IntPtr LoadLibraryExW(string lpLibFileName, IntPtr hFile, uint dwFlags);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool FreeLibrary(IntPtr hLibModule);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern IntPtr FindResourceExW(IntPtr hModule, IntPtr lpType, IntPtr lpName, ushort wLanguage);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern uint SizeofResource(IntPtr hModule, IntPtr hResInfo);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern IntPtr LoadResource(IntPtr hModule, IntPtr hResInfo);

        [DllImport("kernel32.dll")]
        private static extern IntPtr LockResource(IntPtr hResData);

        [DllImport("version.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        private static extern bool VerQueryValueW(IntPtr pBlock, string lpSubBlock, out IntPtr lplpBuffer, out uint puLen);

        private void AddVersionStrings(string productName, string internalName, string companyName)
        {
            if (!string.IsNullOrWhiteSpace(productName))
            {
                AddNameToken(productName);
                AddShortExactToken(productName);
            }
            if (!string.IsNullOrWhiteSpace(internalName))
            {
                string internalStem = Path.GetFileNameWithoutExtension(internalName.Trim());
                if (!string.IsNullOrWhiteSpace(internalStem) && !GenericExecutableStems.Contains(internalStem))
                {
                    AddNameToken(internalStem);
                    AddShortExactToken(internalStem);
                }
            }
            if (!string.IsNullOrWhiteSpace(companyName))
            {
                AddVendorOrParentToken(companyName);
            }
        }

        private void InspectEnglishPeVersionResource(string exePath)
        {
            IntPtr hMod = LoadLibraryExW(exePath, IntPtr.Zero, LOAD_LIBRARY_AS_DATAFILE | LOAD_LIBRARY_AS_IMAGE_RESOURCE);
            if (hMod == IntPtr.Zero) return;

            IntPtr blockCopy = IntPtr.Zero;
            try
            {
                // Bilingual CJK installers frequently embed separate PE RT_VERSION resources (type=16, id=1)
                // for OS locale (e.g. 0x0804 zh-CN) and en-US (0x0409). FileVersionInfo only loads the OS-locale
                // resource, missing English CompanyName/ProductName used for %LocalAppData% folder names.
                IntPtr hRes = FindResourceExW(hMod, (IntPtr)16, (IntPtr)1, 0x0409);
                if (hRes == IntPtr.Zero) return;

                uint resSize = SizeofResource(hMod, hRes);
                if (resSize < 64 || resSize > 262144) return;

                IntPtr hData = LoadResource(hMod, hRes);
                if (hData == IntPtr.Zero) return;
                IntPtr pRaw = LockResource(hData);
                if (pRaw == IntPtr.Zero) return;

                byte[] tmp = new byte[resSize];
                Marshal.Copy(pRaw, tmp, 0, (int)resSize);
                blockCopy = Marshal.AllocHGlobal((int)resSize);
                Marshal.Copy(tmp, 0, blockCopy, (int)resSize);

                var langCodePages = new List<uint>(6);
                IntPtr transPtr;
                uint transBytes;
                if (VerQueryValueW(blockCopy, @"\VarFileInfo\Translation", out transPtr, out transBytes) &&
                    transPtr != IntPtr.Zero && transBytes >= 4)
                {
                    int count = Math.Min((int)(transBytes / 4), 8);
                    for (int i = 0; i < count; i++)
                    {
                        ushort lang = (ushort)Marshal.ReadInt16(transPtr, i * 4);
                        ushort cp = (ushort)Marshal.ReadInt16(transPtr, i * 4 + 2);
                        uint packed = ((uint)lang << 16) | cp;
                        if (!langCodePages.Contains(packed))
                            langCodePages.Add(packed);
                    }
                }

                uint enUsUnicode = (0x0409u << 16) | 0x04B0u;
                uint enUsAnsi = (0x0409u << 16) | 0x04E4u;
                if (!langCodePages.Contains(enUsUnicode)) langCodePages.Add(enUsUnicode);
                if (!langCodePages.Contains(enUsAnsi)) langCodePages.Add(enUsAnsi);

                foreach (uint packed in langCodePages)
                {
                    ushort lang = (ushort)(packed >> 16);
                    ushort cp = (ushort)(packed & 0xFFFF);
                    string prefix = string.Format(@"\StringFileInfo\{0:X4}{1:X4}\", lang, cp);

                    string prod = QueryVersionString(blockCopy, prefix + "ProductName");
                    string intern = QueryVersionString(blockCopy, prefix + "InternalName");
                    string comp = QueryVersionString(blockCopy, prefix + "CompanyName");
                    AddVersionStrings(prod, intern, comp);
                }
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("OrphanReferenceIndex.InspectEnglishPeVersionResource", diagEx);
            }
            finally
            {
                if (blockCopy != IntPtr.Zero) Marshal.FreeHGlobal(blockCopy);
                FreeLibrary(hMod);
            }
        }

        private static string QueryVersionString(IntPtr block, string subBlock)
        {
            IntPtr valPtr;
            uint valChars;
            if (VerQueryValueW(block, subBlock, out valPtr, out valChars) && valPtr != IntPtr.Zero && valChars > 0)
                return Marshal.PtrToStringUni(valPtr);
            return null;
        }

        private void InspectExecutableVersionInfo(string exePath)
        {
            try
            {
                if (!File.Exists(exePath)) return;
                _inspectedExeCount++;
                var vi = FileVersionInfo.GetVersionInfo(exePath);
                if (vi != null)
                    AddVersionStrings(vi.ProductName, vi.InternalName, vi.CompanyName);

                InspectEnglishPeVersionResource(exePath);
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("OrphanReferenceIndex.InspectExecutableVersionInfo", diagEx);
            }
        }

        private static bool IsGenericOrVersionSubfolderName(string leaf)
        {
            if (string.IsNullOrWhiteSpace(leaf)) return false;
            string t = leaf.Trim();
            return GenericSubfolderNames.Contains(t) || VersionFolderRegex.IsMatch(t);
        }

        private static bool IsContainerRootDirectory(string normDir)
        {
            if (string.IsNullOrEmpty(normDir) || normDir.Length <= 3) return true;
            string leaf = Path.GetFileName(normDir) ?? "";
            if (ContainerRootNames.Contains(leaf)) return true;

            string userProfile = NormalizePath(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile));
            if (!string.IsNullOrEmpty(userProfile) && normDir.Equals(userProfile, StringComparison.OrdinalIgnoreCase))
                return true;

            return false;
        }

        internal static string PromoteGenericSubfolderToAppRoot(string normDir)
        {
            if (string.IsNullOrEmpty(normDir)) return "";
            string cur = normDir;
            for (int step = 0; step < 3; step++)
            {
                string leaf = Path.GetFileName(cur) ?? "";
                if (!IsGenericOrVersionSubfolderName(leaf)) break;

                int sep = cur.LastIndexOf('\\');
                if (sep <= 2) break;
                string parent = cur.Substring(0, sep);
                if (IsContainerRootDirectory(parent)) break;
                cur = parent;
            }
            return cur;
        }

        private void AddPathDerivedTokens(string appRootDir)
        {
            if (string.IsNullOrEmpty(appRootDir) || IsContainerRootDirectory(appRootDir)) return;

            string leaf = Path.GetFileName(appRootDir) ?? "";
            if (!string.IsNullOrWhiteSpace(leaf) &&
                !ContainerRootNames.Contains(leaf) &&
                !IsGenericOrVersionSubfolderName(leaf))
            {
                AddNameToken(leaf);
            }

            // Also capture immediate vendor folder (e.g. "KuGou" in "D:\Program Files\KuGou\KGMusic")
            // into VendorOrParentTokens so AppData/ProgramData folders stay protected without masking sibling leftovers in Program Files.
            int sep = appRootDir.LastIndexOf('\\');
            if (sep > 2)
            {
                string parent = appRootDir.Substring(0, sep);
                if (!IsContainerRootDirectory(parent))
                {
                    string parentLeaf = Path.GetFileName(parent) ?? "";
                    if (!string.IsNullOrWhiteSpace(parentLeaf) &&
                        !ContainerRootNames.Contains(parentLeaf) &&
                        !IsGenericOrVersionSubfolderName(parentLeaf))
                    {
                        AddVendorOrParentToken(parentLeaf);
                    }
                }
            }
        }

        public void CollectUnrealOrNestedProjectTokens(string installDir)
        {
            string norm = NormalizePath(installDir);
            if (string.IsNullOrEmpty(norm) || IsContainerRootDirectory(norm) || !Directory.Exists(norm))
                return;

            try
            {
                var subNames = new List<string>();
                bool hasUnrealEngineDir = false;
                foreach (var child in new DirectoryInfo(norm).EnumerateDirectories())
                {
                    if ((child.Attributes & FileAttributes.ReparsePoint) != 0) continue;
                    subNames.Add(child.Name);
                    if (child.Name.Equals("Engine", StringComparison.OrdinalIgnoreCase))
                        hasUnrealEngineDir = true;
                    if (subNames.Count >= 12) break;
                }

                // Unreal Engine titles (e.g. PUBG -> Engine + TslGame) store %LocalAppData%\<ProjectName>\Saved
                if (hasUnrealEngineDir)
                {
                    foreach (string name in subNames)
                    {
                        if (name.Equals("Engine", StringComparison.OrdinalIgnoreCase) ||
                            IsGenericOrVersionSubfolderName(name) ||
                            ContainerRootNames.Contains(name))
                            continue;
                        AddNameToken(name);
                    }
                }
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("OrphanReferenceIndex.CollectUnrealOrNestedProjectTokens", diagEx);
            }
        }

        public bool IsDirectlyOrParentReferenced(string candidateDirPath)
        {
            string norm = NormalizePath(candidateDirPath);
            if (string.IsNullOrEmpty(norm)) return false;

            if (ExactPaths.Contains(norm)) return true;

            // Walk up ancestors to check if candidateDirPath lives inside a registered install directory
            string cur = norm;
            while (true)
            {
                int sep = cur.LastIndexOf('\\');
                if (sep <= 2) break; // Stop before drive root ("C:")
                cur = cur.Substring(0, sep);
                if (ExactPaths.Contains(cur)) return true;
            }
            return false;
        }

        public bool HasChildReference(string candidateDirPath)
        {
            string norm = NormalizePath(candidateDirPath);
            if (string.IsNullOrEmpty(norm)) return false;

            string prefix = norm + "\\";
            foreach (string p in ExactPaths)
            {
                if (p.Length > prefix.Length && p.StartsWith(prefix, StringComparison.OrdinalIgnoreCase))
                    return true;
            }
            return false;
        }

        public bool IsNameTokenReferenced(string folderName)
        {
            if (string.IsNullOrWhiteSpace(folderName)) return false;
            string norm = NormalizeToken(folderName);
            if (norm.Length == 2)
                return ExactShortTokens.Contains(norm);
            if (norm.Length < 3 || !IsMeaningfulToken(norm)) return false;

            return MatchesTokenSet(norm, NormalizedNameTokens);
        }

        public bool IsVendorOrParentTokenReferenced(string folderName)
        {
            if (string.IsNullOrWhiteSpace(folderName)) return false;
            string norm = NormalizeToken(folderName);
            if (norm.Length < 3 || !IsMeaningfulToken(norm)) return false;

            return MatchesTokenSet(norm, VendorOrParentTokens);
        }

        private static bool MatchesTokenSet(string norm, HashSet<string> tokenSet)
        {
            if (tokenSet.Contains(norm)) return true;

            // Strong containment match only for sufficiently specific folder names (length >= 5)
            if (norm.Length >= 5)
            {
                foreach (string tok in tokenSet)
                {
                    if (tok.Length < 5) continue;
                    if (tok.Contains(norm, StringComparison.OrdinalIgnoreCase) ||
                        norm.Contains(tok, StringComparison.OrdinalIgnoreCase))
                        return true;
                }
            }

            return false;
        }

        public bool IsReferenced(string candidateDirPath, string folderName)
        {
            if (IsDirectlyOrParentReferenced(candidateDirPath)) return true;
            if (HasChildReference(candidateDirPath)) return true;
            if (IsNameTokenReferenced(folderName)) return true;
            return false;
        }

        public static OrphanReferenceIndex BuildFromSystem(CancellationToken ct = default)
        {
            var index = new OrphanReferenceIndex();

            // 1. ALL Uninstall registry subkeys (including SystemComponent==1, ParentKeyName, ReleaseType)
            ct.ThrowIfCancellationRequested();
            CollectUninstallRegistry(index, RegistryHive.LocalMachine, RegistryView.Registry64, @"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall", ct);
            CollectUninstallRegistry(index, RegistryHive.LocalMachine, RegistryView.Registry32, @"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall", ct);
            CollectUninstallRegistry(index, RegistryHive.CurrentUser, RegistryView.Default, @"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall", ct);

            // 2. App Paths & Classes\Applications
            ct.ThrowIfCancellationRequested();
            CollectAppPaths(index, RegistryHive.LocalMachine, RegistryView.Registry64, ct);
            CollectAppPaths(index, RegistryHive.LocalMachine, RegistryView.Registry32, ct);
            CollectAppPaths(index, RegistryHive.CurrentUser, RegistryView.Default, ct);
            CollectClassesApplications(index, RegistryHive.LocalMachine, RegistryView.Registry64, ct);
            CollectClassesApplications(index, RegistryHive.CurrentUser, RegistryView.Default, ct);

            // 3. Windows Installer registered folders (MSI)
            ct.ThrowIfCancellationRequested();
            CollectInstallerFolders(index, ct);

            // 4. Windows Services ImagePath
            ct.ThrowIfCancellationRequested();
            CollectServices(index, ct);

            // 5. Startup Run / RunOnce
            ct.ThrowIfCancellationRequested();
            CollectStartupRunKeys(index, RegistryHive.LocalMachine, RegistryView.Registry64, ct);
            CollectStartupRunKeys(index, RegistryHive.LocalMachine, RegistryView.Registry32, ct);
            CollectStartupRunKeys(index, RegistryHive.CurrentUser, RegistryView.Default, ct);

            // 6. Currently running processes
            ct.ThrowIfCancellationRequested();
            CollectRunningProcesses(index, ct);

            // 7. Desktop, Start Menu, and Startup .lnk shortcuts
            ct.ThrowIfCancellationRequested();
            CollectShortcuts(index, ct);

            // 8. System & User PATH environment entries (protects Git, npm, CLI tools in AppData\Local\Programs etc.)
            ct.ThrowIfCancellationRequested();
            CollectEnvironmentPaths(index, ct);

            // 9. DeskPilot's own install & data directories
            index.AddPath(AppContext.BaseDirectory);
            index.AddPath(Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData) ?? "", "DeskPilot"));
            index.AddPath(Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData) ?? "", "DeskPilot"));
            index.AddNameToken("DeskPilot");

            return index;
        }

        private static void CollectEnvironmentPaths(OrphanReferenceIndex index, CancellationToken ct)
        {
            var targets = new[]
            {
                EnvironmentVariableTarget.Process,
                EnvironmentVariableTarget.User,
                EnvironmentVariableTarget.Machine
            };

            foreach (var target in targets)
            {
                if (ct.IsCancellationRequested) return;
                try
                {
                    string raw = Environment.GetEnvironmentVariable("PATH", target);
                    if (string.IsNullOrWhiteSpace(raw)) continue;
                    foreach (string seg in raw.Split(new[] { ';' }, StringSplitOptions.RemoveEmptyEntries))
                    {
                        if (ct.IsCancellationRequested) return;
                        index.AddPathWithAppRoot(seg, extractPathTokens: true);
                    }
                }
                catch (Exception diagEx)
                {
                    DiagLog.Swallow("OrphanReferenceIndex.CollectEnvironmentPaths", diagEx);
                }
            }
        }

        private static void CollectUninstallRegistry(
            OrphanReferenceIndex index,
            RegistryHive hive,
            RegistryView view,
            string subKeyPath,
            CancellationToken ct)
        {
            try
            {
                using (var baseKey = RegistryKey.OpenBaseKey(hive, view))
                using (var root = baseKey.OpenSubKey(subKeyPath, false))
                {
                    if (root == null) return;
                    foreach (string subName in root.GetSubKeyNames())
                    {
                        if (ct.IsCancellationRequested) return;
                        index.AddNameToken(subName);
                        try
                        {
                            using (var k = root.OpenSubKey(subName, false))
                            {
                                if (k == null) continue;
                                string displayName = Convert.ToString(k.GetValue("DisplayName") ?? "");
                                string publisher = Convert.ToString(k.GetValue("Publisher") ?? "");
                                string installLoc = Convert.ToString(k.GetValue("InstallLocation") ?? "");
                                string installSrc = Convert.ToString(k.GetValue("InstallSource") ?? "");
                                string uninstallStr = Convert.ToString(k.GetValue("UninstallString") ?? "");
                                string quietUninstall = Convert.ToString(k.GetValue("QuietUninstallString") ?? "");
                                string displayIcon = Convert.ToString(k.GetValue("DisplayIcon") ?? "");

                                index.AddNameToken(displayName);
                                index.AddVendorOrParentToken(publisher);
                                index.AddPathWithAppRoot(installLoc, extractPathTokens: true);
                                index.CollectUnrealOrNestedProjectTokens(installLoc);
                                index.AddPath(installSrc);
                                index.AddExecutableDirectory(uninstallStr, inspectMetadata: true);
                                index.AddExecutableDirectory(quietUninstall, inspectMetadata: true);
                                index.AddExecutableDirectory(StripIconIndex(displayIcon), inspectMetadata: false);
                            }
                        }
                        catch (Exception diagEx) { DiagLog.Swallow("OrphanReferenceIndex.CollectUninstallRegistry", diagEx); }
                    }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("OrphanReferenceIndex.CollectUninstallRegistry", diagEx); }
        }

        private static void CollectAppPaths(OrphanReferenceIndex index, RegistryHive hive, RegistryView view, CancellationToken ct)
        {
            try
            {
                using (var baseKey = RegistryKey.OpenBaseKey(hive, view))
                using (var root = baseKey.OpenSubKey(@"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths", false))
                {
                    if (root == null) return;
                    foreach (string subName in root.GetSubKeyNames())
                    {
                        if (ct.IsCancellationRequested) return;
                        try
                        {
                            using (var k = root.OpenSubKey(subName, false))
                            {
                                if (k == null) continue;
                                string defVal = Convert.ToString(k.GetValue("") ?? "");
                                if (!string.IsNullOrWhiteSpace(defVal))
                                    index.AddExecutableDirectory(defVal);

                                string pathVal = Convert.ToString(k.GetValue("Path") ?? "");
                                if (!string.IsNullOrWhiteSpace(pathVal))
                                {
                                    foreach (string seg in pathVal.Split(new[] { ';' }, StringSplitOptions.RemoveEmptyEntries))
                                        index.AddPath(seg);
                                }
                            }
                        }
                        catch (Exception diagEx) { DiagLog.Swallow("OrphanReferenceIndex.CollectAppPaths", diagEx); }
                    }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("OrphanReferenceIndex.CollectAppPaths", diagEx); }
        }

        private static void CollectClassesApplications(OrphanReferenceIndex index, RegistryHive hive, RegistryView view, CancellationToken ct)
        {
            try
            {
                using (var baseKey = RegistryKey.OpenBaseKey(hive, view))
                using (var root = baseKey.OpenSubKey(@"SOFTWARE\Classes\Applications", false))
                {
                    if (root == null) return;
                    foreach (string subName in root.GetSubKeyNames())
                    {
                        if (ct.IsCancellationRequested) return;
                        string stem = Path.GetFileNameWithoutExtension(subName);
                        index.AddNameToken(stem);
                        try
                        {
                            using (var cmdKey = root.OpenSubKey(subName + @"\shell\open\command", false))
                            {
                                if (cmdKey != null)
                                {
                                    string cmd = Convert.ToString(cmdKey.GetValue("") ?? "");
                                    if (!string.IsNullOrWhiteSpace(cmd))
                                        index.AddExecutableDirectory(cmd);
                                }
                            }
                        }
                        catch (Exception diagEx) { DiagLog.Swallow("OrphanReferenceIndex.CollectClassesApplications", diagEx); }
                    }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("OrphanReferenceIndex.CollectClassesApplications", diagEx); }
        }

        private static void CollectInstallerFolders(OrphanReferenceIndex index, CancellationToken ct)
        {
            try
            {
                using (var baseKey = RegistryKey.OpenBaseKey(RegistryHive.LocalMachine, RegistryView.Registry64))
                using (var key = baseKey.OpenSubKey(@"SOFTWARE\Microsoft\Windows\CurrentVersion\Installer\Folders", false))
                {
                    if (key == null) return;
                    foreach (string valName in key.GetValueNames())
                    {
                        if (ct.IsCancellationRequested) return;
                        index.AddPath(valName);
                    }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("OrphanReferenceIndex.CollectInstallerFolders", diagEx); }
        }

        private static void CollectServices(OrphanReferenceIndex index, CancellationToken ct)
        {
            try
            {
                using (var baseKey = RegistryKey.OpenBaseKey(RegistryHive.LocalMachine, RegistryView.Registry64))
                using (var root = baseKey.OpenSubKey(@"SYSTEM\CurrentControlSet\Services", false))
                {
                    if (root == null) return;
                    foreach (string svcName in root.GetSubKeyNames())
                    {
                        if (ct.IsCancellationRequested) return;
                        try
                        {
                            using (var k = root.OpenSubKey(svcName, false))
                            {
                                if (k == null) continue;
                                string img = Convert.ToString(k.GetValue("ImagePath") ?? "").Trim();
                                if (string.IsNullOrEmpty(img)) continue;

                                if (img.StartsWith(@"\??\", StringComparison.Ordinal))
                                    img = img.Substring(4);
                                else if (img.StartsWith(@"\SystemRoot\", StringComparison.OrdinalIgnoreCase))
                                    img = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.Windows), img.Substring(12));

                                index.AddExecutableDirectory(img);
                            }
                        }
                        catch (Exception diagEx) { DiagLog.Swallow("OrphanReferenceIndex.CollectServices", diagEx); }
                    }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("OrphanReferenceIndex.CollectServices", diagEx); }
        }

        private static void CollectStartupRunKeys(OrphanReferenceIndex index, RegistryHive hive, RegistryView view, CancellationToken ct)
        {
            string[] subKeys = new[]
            {
                @"SOFTWARE\Microsoft\Windows\CurrentVersion\Run",
                @"SOFTWARE\Microsoft\Windows\CurrentVersion\RunOnce"
            };

            foreach (string subPath in subKeys)
            {
                if (ct.IsCancellationRequested) return;
                try
                {
                    using (var baseKey = RegistryKey.OpenBaseKey(hive, view))
                    using (var k = baseKey.OpenSubKey(subPath, false))
                    {
                        if (k == null) continue;
                        foreach (string valName in k.GetValueNames())
                        {
                            if (ct.IsCancellationRequested) return;
                            string cmd = Convert.ToString(k.GetValue(valName) ?? "");
                            if (!string.IsNullOrWhiteSpace(cmd))
                                index.AddExecutableDirectory(cmd);
                        }
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("OrphanReferenceIndex.CollectStartupRunKeys", diagEx); }
            }
        }

        private static void CollectRunningProcesses(OrphanReferenceIndex index, CancellationToken ct)
        {
            Process[] procs = null;
            try { procs = Process.GetProcesses(); }
            catch (Exception diagEx) { DiagLog.Swallow("OrphanReferenceIndex.CollectRunningProcesses", diagEx); return; }

            foreach (var p in procs)
            {
                try
                {
                    if (!ct.IsCancellationRequested)
                    {
                        string imgPath = UninstallerEngine.TryGetProcessImagePath(p.Id);
                        if (!string.IsNullOrWhiteSpace(imgPath))
                            index.AddExecutableDirectory(imgPath, inspectMetadata: true);
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("OrphanReferenceIndex.CollectRunningProcesses", diagEx); }
                finally
                {
                    try { p.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("OrphanReferenceIndex.CollectRunningProcesses.Dispose", diagEx); }
                }
            }
        }

        private static void CollectShortcuts(OrphanReferenceIndex index, CancellationToken ct)
        {
            string[] roots = new[]
            {
                Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory),
                Environment.GetFolderPath(Environment.SpecialFolder.CommonDesktopDirectory),
                Environment.GetFolderPath(Environment.SpecialFolder.Programs),
                Environment.GetFolderPath(Environment.SpecialFolder.CommonPrograms),
                Environment.GetFolderPath(Environment.SpecialFolder.Startup),
                Environment.GetFolderPath(Environment.SpecialFolder.CommonStartup)
            };

            Type shellType = null;
            dynamic shell = null;
            try
            {
                shellType = Type.GetTypeFromProgID("WScript.Shell");
                if (shellType != null) shell = Activator.CreateInstance(shellType);
            }
            catch (Exception diagEx) { DiagLog.Swallow("OrphanReferenceIndex.CollectShortcuts", diagEx); }

            try
            {
                var visited = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
                int processed = 0;
                const int MaxShortcuts = 1500;

                foreach (string root in roots)
                {
                    if (ct.IsCancellationRequested || processed >= MaxShortcuts) break;
                    if (string.IsNullOrWhiteSpace(root) || !Directory.Exists(root)) continue;
                    string normRoot = NormalizePath(root);
                    if (string.IsNullOrEmpty(normRoot) || !visited.Add(normRoot)) continue;

                    var stack = new Stack<DirectoryInfo>();
                    stack.Push(new DirectoryInfo(normRoot));
                    while (!ct.IsCancellationRequested && stack.Count > 0 && processed < MaxShortcuts)
                    {
                        var cur = stack.Pop();
                        IEnumerable<FileSystemInfo> entries;
                        try { entries = cur.EnumerateFileSystemInfos(); } catch { continue; }
                        foreach (var fsi in entries)
                        {
                            if (ct.IsCancellationRequested || processed >= MaxShortcuts) break;
                            try
                            {
                                if ((fsi.Attributes & FileAttributes.ReparsePoint) != 0) continue;
                                var di = fsi as DirectoryInfo;
                                if (di != null)
                                {
                                    stack.Push(di);
                                    continue;
                                }
                                if (!fsi.Name.EndsWith(".lnk", StringComparison.OrdinalIgnoreCase)) continue;
                                processed++;

                                string target = ResolveLnkTarget(shell, fsi.FullName);
                                if (!string.IsNullOrWhiteSpace(target))
                                    index.AddExecutableDirectory(target);
                            }
                            catch (Exception diagEx) { DiagLog.Swallow("OrphanReferenceIndex.CollectShortcuts", diagEx); }
                        }
                    }
                }
            }
            finally
            {
                if (shell != null)
                {
                    try { Marshal.FinalReleaseComObject(shell); } catch (Exception diagEx) { DiagLog.Swallow("OrphanReferenceIndex.CollectShortcuts.Release", diagEx); }
                }
            }
        }

        private static string ResolveLnkTarget(dynamic shell, string lnkPath)
        {
            if (shell == null)
            {
                var info = Win32Desktop.ResolveShortcut(lnkPath);
                return info.TargetPath ?? "";
            }

            dynamic sc = null;
            try
            {
                sc = shell.CreateShortcut(lnkPath);
                return sc.TargetPath != null ? sc.TargetPath.ToString() : "";
            }
            catch
            {
                return "";
            }
            finally
            {
                if (sc != null)
                {
                    try { Marshal.FinalReleaseComObject(sc); } catch (Exception diagEx) { DiagLog.Swallow("OrphanReferenceIndex.ResolveLnkTarget.Release", diagEx); }
                }
            }
        }

        internal static string NormalizePath(string rawPath)
        {
            if (string.IsNullOrWhiteSpace(rawPath)) return "";
            string s = rawPath.Trim().Trim('"').Trim();
            if (string.IsNullOrEmpty(s)) return "";
            try
            {
                if (s.IndexOf('%') >= 0)
                    s = Environment.ExpandEnvironmentVariables(s);
                s = s.Replace('/', '\\');
                if (s.Length < 3 || s[1] != ':') return "";
                string full = Path.GetFullPath(s).TrimEnd('\\');
                if (full.Length <= 2) return ""; // Drive root like "C:"
                return full;
            }
            catch
            {
                return "";
            }
        }

        private static string StripIconIndex(string displayIcon)
        {
            if (string.IsNullOrWhiteSpace(displayIcon)) return "";
            string s = displayIcon.Trim();
            int comma = s.LastIndexOf(',');
            if (comma > 0)
            {
                string tail = s.Substring(comma + 1).Trim().Trim('"');
                int dummy;
                if (int.TryParse(tail, out dummy))
                    s = s.Substring(0, comma);
            }
            return s.Trim();
        }

        private static string ExtractExecutablePath(string rawCmd)
        {
            if (string.IsNullOrWhiteSpace(rawCmd)) return "";
            string s = rawCmd.Trim();
            if (s.IndexOf('%') >= 0)
            {
                try { s = Environment.ExpandEnvironmentVariables(s); } catch (Exception diagEx) { DiagLog.Swallow("OrphanReferenceIndex.ExtractExecutablePath", diagEx); }
            }

            string candidate = "";
            if (s.StartsWith("\"", StringComparison.Ordinal))
            {
                int endQ = s.IndexOf('"', 1);
                if (endQ > 1) candidate = s.Substring(1, endQ - 1);
            }
            else
            {
                string[] exts = new[] { ".exe", ".dll", ".ico", ".bat", ".cmd", ".msi", ".msc", ".sys" };
                int bestEnd = -1;
                foreach (string ext in exts)
                {
                    int idx = s.IndexOf(ext, StringComparison.OrdinalIgnoreCase);
                    if (idx > 0)
                    {
                        int end = idx + ext.Length;
                        if (end == s.Length || s[end] == ' ' || s[end] == '"' || s[end] == ',')
                        {
                            bestEnd = end;
                            break;
                        }
                    }
                }
                if (bestEnd > 0)
                {
                    candidate = s.Substring(0, bestEnd).Trim().Trim('"');
                }
                else
                {
                    int sp = s.IndexOf(' ');
                    candidate = sp > 0 ? s.Substring(0, sp) : s;
                }
            }

            return NormalizePath(candidate);
        }

        internal static string NormalizeToken(string text)
        {
            if (string.IsNullOrWhiteSpace(text)) return "";
            string lower = text.Trim().ToLowerInvariant();
            return TokenNormalizeRegex.Replace(lower, "");
        }

        private static bool IsMeaningfulToken(string normToken)
        {
            if (string.IsNullOrEmpty(normToken) || normToken.Length < 3) return false;
            if (GenericIgnoredTokens.Contains(normToken)) return false;
            // Pure digits (e.g. version numbers like "2024" or "1001") are too ambiguous
            bool allDigits = true;
            for (int i = 0; i < normToken.Length; i++)
            {
                if (!char.IsDigit(normToken[i])) { allDigits = false; break; }
            }
            return !allDigits;
        }
    }

    public static partial class UninstallerEngine
    {
        private const int MaxOrphanCandidates = 60;
        private const long DefaultAppDataMinBytes = 5L * 1024L * 1024L;

        private static readonly HashSet<string> WhitelistedSystemFolderNames = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            // Core Windows / Microsoft / Runtime
            "Microsoft", "Common Files", "WindowsApps", "ModifiableWindowsApps", "WindowsPowerShell",
            "PowerShell", "Reference Assemblies", "MSBuild", "dotnet", "Package Cache",
            "Uninstall Information", "Internet Explorer", "Windows Mail", "Windows Media Player",
            "Windows NT", "Windows Photo Viewer", "Windows Portable Devices", "Windows Security",
            "Windows Sidebar", "Windows Multimedia Platform", "Windows Kits", "IIS", "IIS Express",
            "Microsoft Help", "WindowsUpdate",
            // Core Hardware / Driver Vendors
            "NVIDIA", "NVIDIA Corporation", "AMD", "ATI Technologies", "Intel", "Realtek", "Qualcomm", "Broadcom",
            // DeskPilot itself
            "DeskPilot",
            // Windows AppData / ProgramData System Folders
            "Temp", "Tmp", "Packages", "D3DSCache", "CrashDumps", "ElevatedDiagnostics",
            "ConnectedDevicesPlatform", "Comms", "Publishers", "PeerDistRepub", "DBG", "Low",
            "VirtualStore", "SquirrelTemp", "Programs", "Application Data", "Desktop", "Documents",
            "Downloads", "History", "INetCache", "INetCookies", "Templates", "NetHood", "PrintHood",
            "Recent", "SendTo", "Start Menu", "Speech", "USOPrivate", "USOShared", "Cache", "Logs",
            "LocalLow", "Roaming", "Local", "Identities", "Credentials", "SystemCertificates",
            "Protect", "Vault", "Crypto", "ssh", "OpenSSH"
        };

        private static readonly string[] WhitelistedSystemPrefixes = new[]
        {
            "Windows", "Microsoft", "NVIDIA", "ATI", "regid."
        };

        public static bool IsWhitelistedSystemOrRuntimeFolder(string folderName, string fullPath)
        {
            if (string.IsNullOrWhiteSpace(folderName)) return true;
            string name = folderName.Trim();
            if (name.StartsWith("$", StringComparison.Ordinal) || name.StartsWith(".", StringComparison.Ordinal))
                return true;

            if (WhitelistedSystemFolderNames.Contains(name)) return true;

            for (int i = 0; i < WhitelistedSystemPrefixes.Length; i++)
            {
                if (name.StartsWith(WhitelistedSystemPrefixes[i], StringComparison.OrdinalIgnoreCase))
                    return true;
            }

            if (!string.IsNullOrWhiteSpace(fullPath))
            {
                string winDir = OrphanReferenceIndex.NormalizePath(Environment.GetFolderPath(Environment.SpecialFolder.Windows));
                string normFull = OrphanReferenceIndex.NormalizePath(fullPath);
                if (!string.IsNullOrEmpty(winDir) && !string.IsNullOrEmpty(normFull) &&
                    (normFull.Equals(winDir, StringComparison.OrdinalIgnoreCase) ||
                     normFull.StartsWith(winDir + "\\", StringComparison.OrdinalIgnoreCase)))
                    return true;
            }

            return false;
        }

        private static readonly HashSet<string> WhitelistedDevCacheFolderNames = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            // Developer package / build / browser-driver caches (managed under System Junk dev_pkg_cache, NOT orphan apps)
            "npm-cache", "pip", "pip-cache", "uv", "NuGet", "node-gyp", "Yarn", "pnpm", "pnpm-store",
            "electron", "electron-builder", "go-build", "ms-playwright", "puppeteer",
            "ccache", "sccache", "vcpkg", "conda", "deno", "bun",
            // Shared C++ runtime IPC directory used by active native apps
            "boost_interprocess"
        };

        public static bool IsWhitelistedDevOrRuntimeDataFolder(string folderName)
        {
            if (string.IsNullOrWhiteSpace(folderName)) return false;
            return WhitelistedDevCacheFolderNames.Contains(folderName.Trim());
        }

        private static readonly HashSet<string> GenericAppInternalChildFolders = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            "backup", "backups", "bin", "blob_storage", "browser", "cache", "caches", "ceflocalstorage",
            "code cache", "config", "configs", "crash-reports", "crashpad", "data", "databases",
            "dawncache", "dawngraphitecache", "dawnwebgpucache", "default", "demos", "dictionaries",
            "downloads", "ebwebview", "extensions", "files", "gpucache", "icons", "indexeddb", "lib",
            "local storage", "locales", "log", "logs", "media", "network", "paks", "partitions",
            "pending", "plugins", "prefs", "profile", "profiles", "projects", "resources", "saved",
            "savegames", "screenshots", "scripts", "session storage", "settings", "skin", "skins",
            "state", "storage", "store", "temp", "theme", "themes", "tmp", "update", "updates",
            "user data", "webview2"
        };

        private static bool HasReferencedChildDirectory(DirectoryInfo dir, OrphanReferenceIndex refIndex)
        {
            if (dir == null || refIndex == null) return false;
            try
            {
                int checkedCount = 0;
                int totalVisited = 0;
                foreach (var child in dir.EnumerateDirectories())
                {
                    totalVisited++;
                    if (totalVisited > 64) break;
                    if ((child.Attributes & FileAttributes.ReparsePoint) != 0) continue;
                    if (GenericAppInternalChildFolders.Contains(child.Name.Trim())) continue;

                    if (refIndex.IsDirectlyOrParentReferenced(child.FullName))
                        return true;

                    string childNorm = OrphanReferenceIndex.NormalizeToken(child.Name);
                    if ((childNorm.Length == 2 && refIndex.ExactShortTokens.Contains(childNorm)) ||
                        (childNorm.Length >= 3 && refIndex.NormalizedNameTokens.Contains(childNorm)))
                        return true;

                    checkedCount++;
                    if (checkedCount >= 16) break;
                }
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("UninstallerEngine.HasReferencedChildDirectory", diagEx);
            }
            return false;
        }

        public static List<OrphanScanRoot> BuildDefaultOrphanScanRoots()
        {
            var roots = new List<OrphanScanRoot>();
            var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

            void AddRoot(string path, string label, long minBytes, bool allowVendorDrillDown, bool isDataRoot = false)
            {
                string norm = OrphanReferenceIndex.NormalizePath(path);
                if (string.IsNullOrEmpty(norm)) return;
                if (!Directory.Exists(norm)) return;
                if (!seen.Add(norm)) return;
                roots.Add(new OrphanScanRoot
                {
                    RootPath = norm,
                    Label = label,
                    MinBytes = minBytes,
                    AllowVendorDrillDown = allowVendorDrillDown,
                    IsDataRoot = isDataRoot
                });
            }

            string progFiles = Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles) ?? "";
            string progFilesX86 = Environment.GetFolderPath(Environment.SpecialFolder.ProgramFilesX86) ?? "";
            string localApp = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData) ?? "";
            string roamingApp = Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData) ?? "";
            string programData = Environment.GetFolderPath(Environment.SpecialFolder.CommonApplicationData) ?? "";
            string winDir = Environment.GetFolderPath(Environment.SpecialFolder.Windows) ?? "";
            string systemDriveRoot = !string.IsNullOrEmpty(winDir) ? (Path.GetPathRoot(winDir) ?? "") : "";

            AddRoot(progFiles, "Program Files", 0, true, false);
            AddRoot(progFilesX86, "Program Files (x86)", 0, true, false);
            AddRoot(SafeCombine(localApp, "Programs"), "用户程序目录", 0, true, false);

            // Non-system fixed drives' Program Files / Program Files (x86)
            try
            {
                foreach (var drive in DriveInfo.GetDrives())
                {
                    try
                    {
                        if (!drive.IsReady || drive.DriveType != DriveType.Fixed) continue;
                        string driveRoot = drive.RootDirectory.FullName;
                        if (!string.IsNullOrEmpty(systemDriveRoot) &&
                            driveRoot.Equals(systemDriveRoot, StringComparison.OrdinalIgnoreCase))
                            continue;

                        string driveTag = driveRoot.TrimEnd('\\');
                        AddRoot(SafeCombine(driveRoot, "Program Files"), driveTag + " Program Files", 0, true, false);
                        AddRoot(SafeCombine(driveRoot, "Program Files (x86)"), driveTag + " Program Files (x86)", 0, true, false);
                    }
                    catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.BuildDefaultOrphanScanRoots", diagEx); }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.BuildDefaultOrphanScanRoots", diagEx); }

            AddRoot(programData, "ProgramData 残留", DefaultAppDataMinBytes, true, true);
            AddRoot(localApp, "LocalAppData 残留", DefaultAppDataMinBytes, false, true);
            AddRoot(roamingApp, "Roaming AppData 残留", DefaultAppDataMinBytes, false, true);

            return roots;
        }

        public static List<OrphanAppCandidate> ScanOrphanAppDirectoriesCore(
            IEnumerable<OrphanScanRoot> roots,
            OrphanReferenceIndex refIndex,
            CancellationToken ct = default)
        {
            var results = new List<OrphanAppCandidate>();
            if (roots == null || refIndex == null) return results;

            var seenDirs = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

            foreach (var root in roots)
            {
                ct.ThrowIfCancellationRequested();
                if (root == null || string.IsNullOrWhiteSpace(root.RootPath) || !Directory.Exists(root.RootPath))
                    continue;

                DirectoryInfo rootDi;
                try
                {
                    rootDi = new DirectoryInfo(root.RootPath);
                    if ((rootDi.Attributes & FileAttributes.ReparsePoint) != 0) continue;
                }
                catch { continue; }

                bool requiresAdmin = IsAdminProtectedRoot(root.RootPath);

                IEnumerable<DirectoryInfo> subDirs;
                try { subDirs = rootDi.EnumerateDirectories(); }
                catch { continue; }

                foreach (var di in subDirs)
                {
                    ct.ThrowIfCancellationRequested();
                    try
                    {
                        if ((di.Attributes & FileAttributes.ReparsePoint) != 0) continue;
                        if (IsWhitelistedSystemOrRuntimeFolder(di.Name, di.FullName)) continue;
                        if (root.IsDataRoot && IsWhitelistedDevOrRuntimeDataFolder(di.Name)) continue;

                        if (refIndex.IsDirectlyOrParentReferenced(di.FullName))
                            continue;

                        if (refIndex.HasChildReference(di.FullName))
                        {
                            // Vendor container (e.g. Program Files\Vendor containing an installed app):
                            // optionally drill down 1 level to find unregistered sibling apps.
                            if (root.AllowVendorDrillDown)
                                ScanVendorChildren(di, root, refIndex, requiresAdmin, seenDirs, results, ct);
                            continue;
                        }

                        if (refIndex.IsNameTokenReferenced(di.Name))
                            continue;

                        if (root.IsDataRoot &&
                            (refIndex.IsVendorOrParentTokenReferenced(di.Name) || HasReferencedChildDirectory(di, refIndex)))
                            continue;

                        TryAddOrphanCandidate(di, di.Name, root, requiresAdmin, seenDirs, results, ct);
                    }
                    catch (OperationCanceledException) { throw; }
                    catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.ScanOrphanAppDirectoriesCore", diagEx); }
                }
            }

            results.Sort((a, b) =>
            {
                int cmp = b.SizeBytes.CompareTo(a.SizeBytes);
                return cmp != 0 ? cmp : string.Compare(a.DirectoryPath, b.DirectoryPath, StringComparison.OrdinalIgnoreCase);
            });

            if (results.Count > MaxOrphanCandidates)
                results.RemoveRange(MaxOrphanCandidates, results.Count - MaxOrphanCandidates);

            return results;
        }

        private static void ScanVendorChildren(
            DirectoryInfo vendorDir,
            OrphanScanRoot root,
            OrphanReferenceIndex refIndex,
            bool requiresAdmin,
            HashSet<string> seenDirs,
            List<OrphanAppCandidate> results,
            CancellationToken ct)
        {
            IEnumerable<DirectoryInfo> children;
            try { children = vendorDir.EnumerateDirectories(); }
            catch { return; }

            foreach (var child in children)
            {
                ct.ThrowIfCancellationRequested();
                try
                {
                    if ((child.Attributes & FileAttributes.ReparsePoint) != 0) continue;
                    if (IsWhitelistedSystemOrRuntimeFolder(child.Name, child.FullName)) continue;
                    if (refIndex.IsReferenced(child.FullName, child.Name)) continue;

                    TryAddOrphanCandidate(child, vendorDir.Name + "\\" + child.Name, root, requiresAdmin, seenDirs, results, ct);
                }
                catch (OperationCanceledException) { throw; }
                catch (Exception diagEx) { DiagLog.Swallow("UninstallerEngine.ScanVendorChildren", diagEx); }
            }
        }

        private static void TryAddOrphanCandidate(
            DirectoryInfo di,
            string displayFolderName,
            OrphanScanRoot root,
            bool requiresAdmin,
            HashSet<string> seenDirs,
            List<OrphanAppCandidate> results,
            CancellationToken ct)
        {
            string normPath = OrphanReferenceIndex.NormalizePath(di.FullName);
            if (string.IsNullOrEmpty(normPath) || !seenDirs.Add(normPath)) return;

            int fileCount = 0;
            long sizeBytes = 0;
            MeasureJunkDir(normPath, null, ref fileCount, ref sizeBytes, ct);
            ct.ThrowIfCancellationRequested();

            if (sizeBytes < root.MinBytes) return;

            // Avoid flagging freshly created empty folders (e.g. an installer currently running)
            if (fileCount == 0 && sizeBytes == 0)
            {
                try
                {
                    if ((DateTime.UtcNow - di.CreationTimeUtc).TotalMinutes < 5.0)
                        return;
                }
                catch (Exception diagEx)
                {
                    DiagLog.Swallow("UninstallerEngine.TryAddOrphanCandidate", diagEx);
                }
            }

            results.Add(new OrphanAppCandidate
            {
                DirectoryPath = normPath,
                FolderName = displayFolderName,
                RootLabel = root.Label ?? "",
                SizeBytes = sizeBytes,
                FileCount = fileCount,
                RequiresAdmin = requiresAdmin,
                Reason = "未在卸载注册表、系统服务、启动项、运行进程或快捷方式中找到关联记录"
            });
        }

        private static bool IsAdminProtectedRoot(string rootPath)
        {
            string norm = OrphanReferenceIndex.NormalizePath(rootPath);
            if (string.IsNullOrEmpty(norm)) return false;

            string userProfile = OrphanReferenceIndex.NormalizePath(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile));
            if (!string.IsNullOrEmpty(userProfile) &&
                (norm.Equals(userProfile, StringComparison.OrdinalIgnoreCase) ||
                 norm.StartsWith(userProfile + "\\", StringComparison.OrdinalIgnoreCase)))
                return false;

            return true;
        }

        public static List<JunkCategoryInfo> ScanOrphanAppCategories(CancellationToken ct = default)
        {
            var refIndex = OrphanReferenceIndex.BuildFromSystem(ct);
            var roots = BuildDefaultOrphanScanRoots();
            var candidates = ScanOrphanAppDirectoriesCore(roots, refIndex, ct);

            var cats = new List<JunkCategoryInfo>(candidates.Count);
            foreach (var c in candidates)
            {
                cats.Add(new JunkCategoryInfo
                {
                    Id = "orphan_app_" + ComputeStableHexHash(c.DirectoryPath.ToLowerInvariant()),
                    Group = "orphan_apps",
                    Name = c.FolderName,
                    Description = $"[{c.RootLabel}] 未在卸载注册表/服务/快捷方式中找到记录 · {c.DirectoryPath}",
                    Directories = new List<string> { c.DirectoryPath },
                    RemoveTargetDirs = true,
                    IsOrphanApp = true,
                    RequiresAdmin = c.RequiresAdmin,
                    Selected = false,
                    RiskBadge = "谨慎确认",
                    SizeBytes = c.SizeBytes,
                    FileCount = c.FileCount
                });
            }

            return cats;
        }

        private static string ComputeStableHexHash(string input)
        {
            byte[] bytes = Encoding.UTF8.GetBytes(input ?? "");
            byte[] hash = SHA256.HashData(bytes);
            var sb = new StringBuilder(16);
            for (int i = 0; i < 8; i++)
                sb.Append(hash[i].ToString("x2"));
            return sb.ToString();
        }
    }
}
