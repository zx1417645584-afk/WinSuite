using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Text;

namespace DeskPilot
{
    internal static partial class PerformanceTests
    {
        private static void TestMaintenanceAndMove()
        {
            // 1. Expanded big-ticket junk rules inventory & safe defaults
            var cats = UninstallerEngine.BuildSystemJunkCategories();
            Check(cats.Count >= 12, "Expanded system junk catalog contains at least 12 curated categories (got " + cats.Count + ")");

            string[] requiredIds = new[]
            {
                "user_temp", "win_temp", "windows_update_cache", "wer_and_dumps",
                "explorer_thumb_cache", "gpu_shader_cache", "gpu_installer_cache",
                "browser_cache", "im_media_cache", "game_launcher_cache",
                "dev_pkg_cache", "recycle_bin"
            };
            foreach (string id in requiredIds)
            {
                Check(cats.Any(c => c.Id == id), "Junk catalog includes big-ticket category: " + id);
            }

            // Optional/caution big-ticket items must default to unselected
            Check(!cats.First(c => c.Id == "gpu_installer_cache").Selected
                && !cats.First(c => c.Id == "dev_pkg_cache").Selected
                && !cats.First(c => c.Id == "recycle_bin").Selected,
                "Optional/caution big-ticket junk rules default to Selected=false");

            // Wildcard pattern matching unit check
            var thumbPatterns = new List<string> { "thumbcache_*.db" };
            Check(UninstallerEngine.MatchesAnyFilePattern("thumbcache_256.db", thumbPatterns)
                && !UninstallerEngine.MatchesAnyFilePattern("important.docx", thumbPatterns)
                && !UninstallerEngine.MatchesAnyFilePattern("thumbcache_256.bak", thumbPatterns),
                "Junk wildcard file pattern matcher filters accurately");

            string sandbox = Path.Combine(Path.GetTempPath(), "DeskPilot_MaintMoveTest_" + Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(sandbox);
            try
            {
                // 2. Pattern-filtered cleaning & junction non-traversal safety inside sandbox
                string fakeCache = Path.Combine(sandbox, "ExplorerCache");
                string protectedOutside = Path.Combine(sandbox, "ProtectedUserDocs");
                Directory.CreateDirectory(fakeCache);
                Directory.CreateDirectory(protectedOutside);

                string thumb1 = Path.Combine(fakeCache, "thumbcache_96.db");
                string thumb2 = Path.Combine(fakeCache, "thumbcache_256.db");
                string keepFile = Path.Combine(fakeCache, "keep_me.txt");
                string secretFile = Path.Combine(protectedOutside, "secret.txt");
                File.WriteAllText(thumb1, new string('A', 2048), Encoding.UTF8);
                File.WriteAllText(thumb2, new string('B', 4096), Encoding.UTF8);
                File.WriteAllText(keepFile, "DO_NOT_DELETE", Encoding.UTF8);
                File.WriteAllText(secretFile, "PROTECTED_OUTSIDE_DATA", Encoding.UTF8);

                // Create a real NTFS junction inside fakeCache pointing to protectedOutside
                string nestedJunction = Path.Combine(fakeCache, "linked_docs");
                int jErr;
                bool jOk = SoftwareMoveEngine.CreateDirectoryJunction(nestedJunction, protectedOutside, out jErr);
                Check(jOk && SoftwareMoveEngine.IsDirectoryJunction(nestedJunction),
                    "Native Win32 NTFS directory junction creation succeeds cleanly (err=" + jErr + ")");

                var patternCat = new List<JunkCategoryInfo>
                {
                    new JunkCategoryInfo
                    {
                        Id = "sandbox_pattern_test",
                        Name = "Sandbox Pattern Test",
                        Directories = new List<string> { fakeCache },
                        FilePatterns = new List<string> { "thumbcache_*.db" },
                        Selected = true
                    }
                };
                var cleanRes = UninstallerEngine.CleanSelectedJunkAsync(patternCat).GetAwaiter().GetResult();
                Check(cleanRes.Item1 == 2 && cleanRes.Item2 >= 6144
                    && !File.Exists(thumb1) && !File.Exists(thumb2)
                    && File.Exists(keepFile) && File.Exists(secretFile),
                    "Pattern-filtered junk cleaner removes only matched cache files and never traverses NTFS junctions");

                // Unlink junction safely (must NOT delete protectedOutside contents)
                Check(SoftwareMoveEngine.RemoveJunctionOnly(nestedJunction)
                    && !Directory.Exists(nestedJunction)
                    && File.Exists(secretFile),
                    "RemoveJunctionOnly unlinks junction without touching target directory");

                // 3. SoftwareMoveEngine safety guardrails
                string reject;
                Check(!SoftwareMoveEngine.IsSafeMovableDirectory(Environment.GetFolderPath(Environment.SpecialFolder.Windows), out reject),
                    "SoftwareMoveEngine rejects Windows system directory");
                Check(!SoftwareMoveEngine.IsSafeMovableDirectory(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), out reject),
                    "SoftwareMoveEngine rejects top-level Program Files root");
                Check(!SoftwareMoveEngine.IsSafeMovableDirectory(AppContext.BaseDirectory, out reject),
                    "SoftwareMoveEngine rejects DeskPilot own directory");
                Check(SoftwareMoveEngine.IsProtectedAppName("Windows Defender Firewall", "Microsoft")
                    && SoftwareMoveEngine.IsProtectedAppName("NVIDIA Graphics Driver", "NVIDIA")
                    && SoftwareMoveEngine.IsProtectedAppName("DeskPilot", "DeskPilot")
                    && !SoftwareMoveEngine.IsProtectedAppName("Blender 4.2", "Blender Foundation"),
                    "SoftwareMoveEngine protects OS/driver/security/self apps while allowing normal desktop software");

                // 4. End-to-end Transactional Software Move + Transparent Read + 1-Click Undo
                string mockAppSrc = Path.Combine(sandbox, "Apps", "SampleStudio");
                string mockAppSub = Path.Combine(mockAppSrc, "plugins", "core");
                Directory.CreateDirectory(mockAppSub);
                string mainBin = Path.Combine(mockAppSrc, "studio.bin");
                string nestedCfg = Path.Combine(mockAppSub, "settings.cfg");
                string roFile = Path.Combine(mockAppSrc, "readonly.dat");
                File.WriteAllText(mainBin, "BINARY_PAYLOAD_1234567890", Encoding.UTF8);
                File.WriteAllText(nestedCfg, "theme=liquid_glass", Encoding.UTF8);
                File.WriteAllText(roFile, "READONLY_CONTENT", Encoding.UTF8);
                File.SetAttributes(roFile, FileAttributes.ReadOnly);

                string mockAppDst = Path.Combine(sandbox, "MovedTarget", "SampleStudio");
                string ledgerPath = Path.Combine(sandbox, "software-moves.json");

                var moveRes = SoftwareMoveEngine.MoveDirectoryTransactional(
                    "test:samplestudio",
                    "SampleStudio",
                    "TestPublisher",
                    "",
                    mockAppSrc,
                    mockAppDst,
                    null,
                    null,
                    ledgerPath,
                    requireDifferentDrive: false,
                    freeSpaceMarginBytes: 1024 * 1024);

                Check(moveRes.Ok && moveRes.FilesMoved == 3 && moveRes.Record != null,
                    "SoftwareMoveEngine moves directory transactionally with exact file count verification (err=" + moveRes.ErrorMessage + ")");
                Check(SoftwareMoveEngine.IsDirectoryJunction(mockAppSrc) && Directory.Exists(mockAppDst),
                    "Moved source path becomes a live NTFS junction pointing to target directory");
                Check(File.ReadAllText(mainBin, Encoding.UTF8) == "BINARY_PAYLOAD_1234567890"
                    && File.ReadAllText(nestedCfg, Encoding.UTF8) == "theme=liquid_glass",
                    "Original application paths remain 100% readable through NTFS junction");

                var loadedRecords = SoftwareMoveEngine.LoadMoveRecords(ledgerPath);
                Check(loadedRecords.Count == 1 && loadedRecords[0].JunctionHealthy,
                    "Software move ledger persists healthy record across reloads");

                // Reject moving an already-junctioned directory
                Check(!SoftwareMoveEngine.IsSafeMovableDirectory(mockAppSrc, out reject),
                    "SoftwareMoveEngine refuses to re-move an already junctioned directory");

                // 1-Click Undo back to original path
                var undoRes = SoftwareMoveEngine.UndoDirectoryTransactional(
                    loadedRecords[0],
                    null,
                    null,
                    ledgerPath,
                    freeSpaceMarginBytes: 1024 * 1024);

                Check(undoRes.Ok && undoRes.FilesMoved == 3,
                    "SoftwareMoveEngine 1-click undo restores directory cleanly (err=" + undoRes.ErrorMessage + ")");
                Check(!SoftwareMoveEngine.IsDirectoryJunction(mockAppSrc) && Directory.Exists(mockAppSrc) && !Directory.Exists(mockAppDst),
                    "After undo, source is a real directory again and target copy is cleaned up");
                Check(File.ReadAllText(mainBin, Encoding.UTF8) == "BINARY_PAYLOAD_1234567890"
                    && File.ReadAllText(nestedCfg, Encoding.UTF8) == "theme=liquid_glass"
                    && File.ReadAllText(roFile, Encoding.UTF8) == "READONLY_CONTENT",
                    "All files and contents are 100% intact after undo");
                Check(SoftwareMoveEngine.LoadMoveRecords(ledgerPath).Count == 0,
                    "Software move ledger removes record after successful undo");

                // 5. Locked-file rollback safety test: original stays intact, partial target deleted
                string lockedAppSrc = Path.Combine(sandbox, "Apps", "LockedApp");
                string lockedAppDst = Path.Combine(sandbox, "MovedTarget", "LockedApp");
                Directory.CreateDirectory(lockedAppSrc);
                string lockTarget = Path.Combine(lockedAppSrc, "busy.lock");
                File.WriteAllText(lockTarget, "LOCKED", Encoding.UTF8);

                using (var fs = new FileStream(lockTarget, FileMode.Open, FileAccess.ReadWrite, FileShare.None))
                {
                    var failRes = SoftwareMoveEngine.MoveDirectoryTransactional(
                        "test:lockedapp",
                        "LockedApp",
                        "TestPublisher",
                        "",
                        lockedAppSrc,
                        lockedAppDst,
                        null,
                        null,
                        ledgerPath,
                        requireDifferentDrive: false,
                        freeSpaceMarginBytes: 1024 * 1024);

                    Check(!failRes.Ok && !SoftwareMoveEngine.IsDirectoryJunction(lockedAppSrc)
                        && Directory.Exists(lockedAppSrc) && !Directory.Exists(lockedAppDst),
                        "Locked file triggers clean automatic rollback leaving source untouched and target deleted");
                }

                // 6. UninstallerEngine path guardrails (IsSafeRemovableDir & IsSharedContainerDir)
                string[] allowedAppDirs = new[] { @"D:\360Safe", @"E:\WeChat", @"C:\360Safe" };
                foreach (string d in allowedAppDirs)
                {
                    Check(UninstallerEngine.IsSafeRemovableDir(d) && !UninstallerEngine.IsSharedContainerDir(d),
                        "IsSafeRemovableDir allows dedicated app path purely by semantics: " + d);
                }

                string[] rejectedDirs = new[]
                {
                    @"C:\", @"D:\", @"C:\Windows", @"C:\Program Files", @"C:\Program Files (x86)",
                    @"D:\Program Files", @"D:\Software", @"D:\Games", AppContext.BaseDirectory
                };
                foreach (string d in rejectedDirs)
                {
                    Check(!UninstallerEngine.IsSafeRemovableDir(d) && UninstallerEngine.IsSharedContainerDir(d),
                        "IsSafeRemovableDir & IsSharedContainerDir reject protected/shared root: " + d);
                }

                // 7. InferSafeAppDirectory for Chinese DisplayName + English folder & versioned subfolder
                string wechatDir = Path.Combine(sandbox, "WeChat");
                Directory.CreateDirectory(wechatDir);
                string wechatUninst = Path.Combine(wechatDir, "uninst.exe");
                File.WriteAllText(wechatUninst, "MOCK_UNINST", Encoding.UTF8);
                string inferredWechat = UninstallerEngine.InferSafeAppDirectory(new InstalledAppInfo
                {
                    DisplayName = "微信",
                    UninstallString = "\"" + wechatUninst + "\" /S"
                });
                Check(string.Equals(inferredWechat, Path.GetFullPath(wechatDir).TrimEnd('\\'), StringComparison.OrdinalIgnoreCase),
                    "InferSafeAppDirectory infers WeChat dir from UninstallString (got " + (inferredWechat ?? "<null>") + ")");

                string safe360Root = Path.Combine(sandbox, "360Safe");
                string safe360Ver = Path.Combine(safe360Root, "13.0.0.1001");
                Directory.CreateDirectory(safe360Ver);
                string safe360Uninst = Path.Combine(safe360Ver, "uninst.exe");
                File.WriteAllText(safe360Uninst, "MOCK_360_UNINST", Encoding.UTF8);
                string inferred360 = UninstallerEngine.InferSafeAppDirectory(new InstalledAppInfo
                {
                    DisplayName = "360安全卫士",
                    UninstallString = "\"" + safe360Uninst + "\""
                });
                Check(string.Equals(inferred360, Path.GetFullPath(safe360Root).TrimEnd('\\'), StringComparison.OrdinalIgnoreCase),
                    "InferSafeAppDirectory walks up version subfolder to infer 360Safe root (got " + (inferred360 ?? "<null>") + ")");

                // 8. ForceDeletePathTree: Case 1 (ReadOnly + Hidden nested tree)
                string roTree = Path.Combine(sandbox, "ForceDelete_RoHidden");
                string roNested = Path.Combine(roTree, "sub", "deep");
                Directory.CreateDirectory(roNested);
                string roFile1 = Path.Combine(roTree, "a.dat");
                string roFile2 = Path.Combine(roNested, "b.dat");
                File.WriteAllText(roFile1, new string('X', 1024), Encoding.UTF8);
                File.WriteAllText(roFile2, new string('Y', 2048), Encoding.UTF8);
                File.SetAttributes(roFile1, FileAttributes.ReadOnly | FileAttributes.Hidden);
                File.SetAttributes(roFile2, FileAttributes.ReadOnly | FileAttributes.Hidden);

                var fdCase1 = UninstallerEngine.ForceDeletePathTree(roTree, allowPendingReboot: false, attemptTakeOwnership: false);
                Check(!fdCase1.StillExistsOnDisk && !Directory.Exists(roTree)
                    && fdCase1.DeletedFiles >= 2 && fdCase1.FreedBytes > 0,
                    "ForceDeletePathTree removes ReadOnly+Hidden nested tree completely");

                // 9. ForceDeletePathTree: Case 2 (Partial delete resilience — no all-or-nothing failure)
                string partialTree = Path.Combine(sandbox, "ForceDelete_Partial");
                Directory.CreateDirectory(partialTree);
                string unlock1 = Path.Combine(partialTree, "u1.bin");
                string unlock2 = Path.Combine(partialTree, "u2.bin");
                string unlock3 = Path.Combine(partialTree, "u3.bin");
                string lockedF = Path.Combine(partialTree, "locked.bin");
                File.WriteAllText(unlock1, "UNLOCKED_1", Encoding.UTF8);
                File.WriteAllText(unlock2, "UNLOCKED_2", Encoding.UTF8);
                File.WriteAllText(unlock3, "UNLOCKED_3", Encoding.UTF8);
                File.WriteAllText(lockedF, "HELD_OPEN", Encoding.UTF8);

                using (var held = new FileStream(lockedF, FileMode.Open, FileAccess.ReadWrite, FileShare.None))
                {
                    var fdCase2 = UninstallerEngine.ForceDeletePathTree(partialTree, allowPendingReboot: false, attemptTakeOwnership: false);
                    Check(fdCase2.DeletedFiles >= 3 && fdCase2.StillExistsOnDisk && fdCase2.BlockedPaths.Count >= 1
                        && !File.Exists(unlock1) && !File.Exists(unlock2) && !File.Exists(unlock3)
                        && File.Exists(lockedF),
                        "ForceDeletePathTree deletes unlocked files despite a locked sibling and reports blocked path");
                }
                var fdCase2Cleanup = UninstallerEngine.ForceDeletePathTree(partialTree, allowPendingReboot: false, attemptTakeOwnership: false);
                Check(!fdCase2Cleanup.StillExistsOnDisk && !Directory.Exists(partialTree),
                    "ForceDeletePathTree cleans up previously locked tree once handle is closed");

                // 10. ForceDeletePathTree: Case 3 (NTFS Junction safety — unlink only, never touch target)
                string junctionRealTarget = Path.Combine(sandbox, "ForceDelete_JunctionTarget");
                Directory.CreateDirectory(junctionRealTarget);
                string keepTxt = Path.Combine(junctionRealTarget, "keep.txt");
                File.WriteAllText(keepTxt, "MUST_SURVIVE", Encoding.UTF8);

                string junctionDir = Path.Combine(sandbox, "ForceDelete_JunctionLink");
                int fdJErr;
                bool fdJOk = SoftwareMoveEngine.CreateDirectoryJunction(junctionDir, junctionRealTarget, out fdJErr);
                Check(fdJOk && SoftwareMoveEngine.IsDirectoryJunction(junctionDir),
                    "ForceDelete test junction created cleanly (err=" + fdJErr + ")");

                var fdCase3 = UninstallerEngine.ForceDeletePathTree(junctionDir, allowPendingReboot: false, attemptTakeOwnership: false);
                Check(!fdCase3.StillExistsOnDisk && !Directory.Exists(junctionDir) && File.Exists(keepTxt),
                    "ForceDeletePathTree removes NTFS junction link without deleting target contents");

                // 11. DetectSelfProtectionSoftware guidance check
                string hint360Name = UninstallerEngine.DetectSelfProtectionSoftware("360安全卫士", "", "", null, null);
                string hint360Svc = UninstallerEngine.DetectSelfProtectionSoftware("", "", "", new[] { "ZhuDongFangYu" }, null);
                string hintNormal = UninstallerEngine.DetectSelfProtectionSoftware("MyNormalApp", "NormalVendor", @"D:\MyNormalApp", null, null);
                Check(!string.IsNullOrEmpty(hint360Name) && hint360Name.Contains("自我保护")
                    && !string.IsNullOrEmpty(hint360Svc) && hint360Svc.Contains("自我保护")
                    && hintNormal == "",
                    "DetectSelfProtectionSoftware identifies self-protection suites and ignores normal apps");

                // 12. ScanOrphanAppDirectoriesCore sandbox verification
                string orphanRoot = Path.Combine(sandbox, "OrphanScanRoot");
                string regAppDir = Path.Combine(orphanRoot, "RegisteredApp");
                string orphanOldDir = Path.Combine(orphanRoot, "OrphanOldApp");
                string vendorDir = Path.Combine(orphanRoot, "VendorCo");
                string activeSubDir = Path.Combine(vendorDir, "ActiveSubApp");
                string leftoverSubDir = Path.Combine(vendorDir, "LeftoverSubApp");
                string msDir = Path.Combine(orphanRoot, "Microsoft");
                string externalPortable = Path.Combine(sandbox, "ExternalPortableTarget");
                string linkedPortable = Path.Combine(orphanRoot, "LinkedPortable");

                Directory.CreateDirectory(regAppDir);
                Directory.CreateDirectory(orphanOldDir);
                Directory.CreateDirectory(activeSubDir);
                Directory.CreateDirectory(leftoverSubDir);
                Directory.CreateDirectory(msDir);
                Directory.CreateDirectory(externalPortable);

                File.WriteAllText(Path.Combine(regAppDir, "app.exe"), "REG", Encoding.UTF8);
                File.WriteAllText(Path.Combine(orphanOldDir, "old.dat"), "ORPHAN", Encoding.UTF8);
                File.WriteAllText(Path.Combine(activeSubDir, "active.exe"), "ACTIVE", Encoding.UTF8);
                File.WriteAllText(Path.Combine(leftoverSubDir, "leftover.dat"), "LEFTOVER", Encoding.UTF8);
                File.WriteAllText(Path.Combine(msDir, "sys.dll"), "MS", Encoding.UTF8);
                File.WriteAllText(Path.Combine(externalPortable, "portable.exe"), "PORTABLE", Encoding.UTF8);

                int lpErr;
                bool lpOk = SoftwareMoveEngine.CreateDirectoryJunction(linkedPortable, externalPortable, out lpErr);
                Check(lpOk && SoftwareMoveEngine.IsDirectoryJunction(linkedPortable),
                    "Orphan scan test junction created cleanly (err=" + lpErr + ")");

                try
                {
                    var refIndex = new OrphanReferenceIndex();
                    refIndex.AddPath(regAppDir);
                    refIndex.AddPath(activeSubDir);

                    var orphanHits = UninstallerEngine.ScanOrphanAppDirectoriesCore(
                        new[]
                        {
                            new OrphanScanRoot
                            {
                                RootPath = orphanRoot,
                                Label = "TestRoot",
                                MinBytes = 0,
                                AllowVendorDrillDown = true
                            }
                        },
                        refIndex);

                    var hitPaths = new HashSet<string>(
                        orphanHits.Select(h => Path.GetFullPath(h.DirectoryPath).TrimEnd('\\')),
                        StringComparer.OrdinalIgnoreCase);

                    string expOrphanOld = Path.GetFullPath(orphanOldDir).TrimEnd('\\');
                    string expLeftoverSub = Path.GetFullPath(leftoverSubDir).TrimEnd('\\');
                    string excRegApp = Path.GetFullPath(regAppDir).TrimEnd('\\');
                    string excVendor = Path.GetFullPath(vendorDir).TrimEnd('\\');
                    string excActiveSub = Path.GetFullPath(activeSubDir).TrimEnd('\\');
                    string excMs = Path.GetFullPath(msDir).TrimEnd('\\');
                    string excLinked = Path.GetFullPath(linkedPortable).TrimEnd('\\');

                    Check(hitPaths.Contains(expOrphanOld) && hitPaths.Contains(expLeftoverSub)
                        && !hitPaths.Contains(excRegApp) && !hitPaths.Contains(excVendor)
                        && !hitPaths.Contains(excActiveSub) && !hitPaths.Contains(excMs)
                        && !hitPaths.Contains(excLinked) && hitPaths.Count == 2,
                        "ScanOrphanAppDirectoriesCore finds only unregistered orphan & vendor leftover dirs while skipping registered/whitelisted/junction dirs (got " + hitPaths.Count + ")");

                    // 13. Anti-false-positive hardening: PATH app-root promotion, 2-char exact token (QQ),
                    //     adjacent short-word pairs (Logitech G HUB -> G HUB), Unreal Engine subdir (Engine + TslGame),
                    //     child-dir reference protection (flutter_webview_windows\AweSun), and AppData dev cache whitelist.
                    string progRoot2 = Path.Combine(sandbox, "ProgramsRoot2");
                    string gitRootDir = Path.Combine(progRoot2, "Git");
                    string gitCmdDir = Path.Combine(gitRootDir, "cmd");
                    string gitUsrDir = Path.Combine(gitRootDir, "usr");
                    string pubgInstall = Path.Combine(sandbox, "SteamGames", "PUBG");
                    string dataRoot2 = Path.Combine(sandbox, "DataRoot2");
                    string qqDataDir = Path.Combine(dataRoot2, "QQ");
                    string ghubDataDir = Path.Combine(dataRoot2, "G HUB");
                    string tslDataDir = Path.Combine(dataRoot2, "TslGame");
                    string webviewDir = Path.Combine(dataRoot2, "flutter_webview_windows");
                    string webviewAweSun = Path.Combine(webviewDir, "AweSun");
                    string npmCacheDir = Path.Combine(dataRoot2, "npm-cache");
                    string boostIpcDir = Path.Combine(dataRoot2, "boost_interprocess");
                    string realOrphanData = Path.Combine(dataRoot2, "TrulyUninstalledApp");
                    string electronOrphan = Path.Combine(dataRoot2, "OldElectronLeftover");
                    string shortNonMatch = Path.Combine(dataRoot2, "ZZ");

                    foreach (string d in new[]
                    {
                        gitCmdDir, gitUsrDir, Path.Combine(pubgInstall, "Engine"), Path.Combine(pubgInstall, "TslGame"),
                        qqDataDir, ghubDataDir, tslDataDir, webviewAweSun, npmCacheDir, boostIpcDir,
                        realOrphanData, Path.Combine(electronOrphan, "Session Storage"), Path.Combine(electronOrphan, "Crashpad"),
                        Path.Combine(electronOrphan, "WebView2"), Path.Combine(electronOrphan, "store"), shortNonMatch
                    })
                        Directory.CreateDirectory(d);

                    File.WriteAllText(Path.Combine(gitCmdDir, "git.exe"), "GIT", Encoding.UTF8);
                    File.WriteAllText(Path.Combine(gitUsrDir, "tool.dll"), "USR", Encoding.UTF8);
                    File.WriteAllText(Path.Combine(qqDataDir, "qq.db"), "QQ", Encoding.UTF8);
                    File.WriteAllText(Path.Combine(ghubDataDir, "cfg.json"), "GHUB", Encoding.UTF8);
                    File.WriteAllText(Path.Combine(tslDataDir, "saved.ini"), "TSL", Encoding.UTF8);
                    File.WriteAllText(Path.Combine(webviewAweSun, "cache.dat"), "AWESUN", Encoding.UTF8);
                    File.WriteAllText(Path.Combine(npmCacheDir, "pkg.tgz"), "NPM", Encoding.UTF8);
                    File.WriteAllText(Path.Combine(boostIpcDir, "shm.bin"), "IPC", Encoding.UTF8);
                    File.WriteAllText(Path.Combine(realOrphanData, "old.bin"), "OLD", Encoding.UTF8);
                    File.WriteAllText(Path.Combine(electronOrphan, "Session Storage", "0001.ldb"), "ELECTRON", Encoding.UTF8);
                    File.WriteAllText(Path.Combine(shortNonMatch, "zz.bin"), "ZZ", Encoding.UTF8);

                    var ref2 = new OrphanReferenceIndex();
                    ref2.AddPathWithAppRoot(gitCmdDir, extractPathTokens: true);
                    ref2.AddExecutableDirectory(Path.Combine(sandbox, "Tencent", "QQNT", "QQ.exe"));
                    ref2.AddNameToken("Logitech G HUB");
                    ref2.AddNameToken("Microsoft Edge WebView2");
                    ref2.AddNameToken("Microsoft Store");
                    ref2.AddNameToken("Crashpad");
                    ref2.AddExecutableDirectory(Path.Combine(sandbox, "Oray", "AweSun", "AweSun.exe"));
                    ref2.CollectUnrealOrNestedProjectTokens(pubgInstall);

                    var hits2 = UninstallerEngine.ScanOrphanAppDirectoriesCore(
                        new[]
                        {
                            new OrphanScanRoot { RootPath = progRoot2, Label = "Programs2", MinBytes = 0, AllowVendorDrillDown = true, IsDataRoot = false },
                            new OrphanScanRoot { RootPath = dataRoot2, Label = "Data2", MinBytes = 0, AllowVendorDrillDown = false, IsDataRoot = true }
                        },
                        ref2);
                    var hitSet2 = new HashSet<string>(
                        hits2.Select(h => Path.GetFullPath(h.DirectoryPath).TrimEnd('\\')),
                        StringComparer.OrdinalIgnoreCase);

                    string expRealOrphan = Path.GetFullPath(realOrphanData).TrimEnd('\\');
                    string expElectronOrphan = Path.GetFullPath(electronOrphan).TrimEnd('\\');
                    string expShortNonMatch = Path.GetFullPath(shortNonMatch).TrimEnd('\\');
                    Check(hitSet2.Count == 3 && hitSet2.Contains(expRealOrphan)
                        && hitSet2.Contains(expElectronOrphan) && hitSet2.Contains(expShortNonMatch)
                        && !hitSet2.Contains(Path.GetFullPath(gitRootDir).TrimEnd('\\'))
                        && !hitSet2.Contains(Path.GetFullPath(gitUsrDir).TrimEnd('\\'))
                        && !hitSet2.Contains(Path.GetFullPath(qqDataDir).TrimEnd('\\'))
                        && !hitSet2.Contains(Path.GetFullPath(ghubDataDir).TrimEnd('\\'))
                        && !hitSet2.Contains(Path.GetFullPath(tslDataDir).TrimEnd('\\'))
                        && !hitSet2.Contains(Path.GetFullPath(webviewDir).TrimEnd('\\'))
                        && !hitSet2.Contains(Path.GetFullPath(npmCacheDir).TrimEnd('\\'))
                        && !hitSet2.Contains(Path.GetFullPath(boostIpcDir).TrimEnd('\\')),
                        "OrphanApps hardening skips PATH roots, 2-char QQ, G HUB, Unreal TslGame, referenced child containers, and dev caches while keeping real & Electron orphans (got " + hitSet2.Count + ")");
                }
                finally
                {
                    if (SoftwareMoveEngine.IsDirectoryJunction(linkedPortable))
                        SoftwareMoveEngine.RemoveJunctionOnly(linkedPortable);
                }
            }
            finally
            {
                try
                {
                    foreach (string f in Directory.EnumerateFiles(sandbox, "*", SearchOption.AllDirectories))
                    {
                        try { File.SetAttributes(f, FileAttributes.Normal); } catch { }
                    }
                    Directory.Delete(sandbox, true);
                }
                catch { }
            }
        }
    }
}
