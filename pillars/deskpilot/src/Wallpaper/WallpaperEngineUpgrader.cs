using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Text;
using System.Threading;
using System.Threading.Tasks;

namespace DeskPilot
{
    internal static class WallpaperEngineUpgrader
    {
        private static readonly string[] CoreTopFiles = new[]
        {
            "wallpaper64.exe", "wallpaper32.exe", "version.json", "ChromaAppInfo.xml", "launcher.exe"
        };

        private static readonly string[] CoreSubDirs = new[]
        {
            "bin", "assets", "locale", "plugins", "thirdparty", "distribution"
        };

        internal static Task<WorkshopRunResult> UpgradeFromLocalEngineAsync(
            string sourceEngineDir,
            string targetRendererDirOverride,
            Action<string> onProgress)
        {
            return Task.Run(async delegate
            {
                if (string.IsNullOrWhiteSpace(sourceEngineDir) || !Directory.Exists(sourceEngineDir))
                    return new WorkshopRunResult { Success = false, Message = "源引擎目录不存在。" };

                string srcNorm = Path.GetFullPath(sourceEngineDir).TrimEnd('\\');
                string targetDir = !string.IsNullOrWhiteSpace(targetRendererDirOverride)
                    ? Path.GetFullPath(targetRendererDirOverride).TrimEnd('\\')
                    : WallpaperEngineController.ResolveManagedRendererDir();

                if (string.Equals(srcNorm, targetDir, StringComparison.OrdinalIgnoreCase))
                    return new WorkshopRunResult { Success = true, OutputPath = targetDir, Message = "当前应用目录已是该版本引擎，无需重复升级。" };

                string srcVer = WallpaperEngineController.ReadEngineVersion(srcNorm);
                if (onProgress != null) onProgress("正在停止旧版内置渲染器以释放文件占用…");

                StopRendererInDirectory(targetDir);
                await Task.Delay(350).ConfigureAwait(false);

                string cfgPath = Path.Combine(targetDir, "config.json");
                byte[] savedConfig = null;
                try { if (File.Exists(cfgPath)) savedConfig = File.ReadAllBytes(cfgPath); } catch (Exception diagEx) { DiagLog.Swallow("WallpaperEngineUpgrader.UpgradeFromLocalEngineAsync", diagEx); }

                try
                {
                    Directory.CreateDirectory(targetDir);
                    if (onProgress != null) onProgress(string.Format("正在同步引擎核心文件 (v{0}) 到应用目录…", string.IsNullOrEmpty(srcVer) ? "新版" : srcVer));

                    foreach (string fn in CoreTopFiles)
                    {
                        string s = Path.Combine(srcNorm, fn);
                        if (!File.Exists(s)) continue;
                        CopyFileWithRetry(s, Path.Combine(targetDir, fn));
                    }

                    foreach (string sub in CoreSubDirs)
                    {
                        string sDir = Path.Combine(srcNorm, sub);
                        if (!Directory.Exists(sDir)) continue;
                        if (onProgress != null) onProgress("正在更新引擎组件：" + sub + "\\ …");
                        CopyDirectoryIncremental(sDir, Path.Combine(targetDir, sub));
                    }

                    RestoreConfigAndMarkers(targetDir, savedConfig);
                    string newVer = WallpaperEngineController.ReadEngineVersion(targetDir);
                    return new WorkshopRunResult
                    {
                        Success = true,
                        OutputPath = targetDir,
                        Message = string.Format("✓ 已将应用目录引擎原位升级至 v{0}（路径：{1}）",
                            string.IsNullOrEmpty(newVer) ? (string.IsNullOrEmpty(srcVer) ? "新版" : srcVer) : newVer,
                            targetDir)
                    };
                }
                catch (Exception ex)
                {
                    RestoreConfigAndMarkers(targetDir, savedConfig);
                    return new WorkshopRunResult
                    {
                        Success = false,
                        Message = "同步升级应用内置引擎失败：" + ex.Message
                    };
                }
            });
        }

        internal static Task<WorkshopRunResult> UpgradeOnlineViaSteamCmdAsync(
            string targetRendererDirOverride,
            WorkshopConfig cfg,
            string guardCode,
            Action<WorkshopProgress> onProgress,
            CancellationToken ct)
        {
            return Task.Run(async delegate
            {
                if (cfg == null) cfg = WorkshopService.LoadConfig();
                string user = (cfg.SteamUsername ?? "").Trim();
                if (string.IsNullOrEmpty(user))
                    return new WorkshopRunResult { Success = false, NeedsLogin = true, Message = "请先在创意工坊登录你拥有正版 Wallpaper Engine 的 Steam 账号。" };

                string steamCmd = WorkshopService.ResolveSteamCmdPath(cfg);
                if (string.IsNullOrEmpty(steamCmd) || !File.Exists(steamCmd))
                {
                    try { steamCmd = await WorkshopService.InstallOfficialSteamCmdAsync(onProgress, ct).ConfigureAwait(false); }
                    catch (Exception ex) { return new WorkshopRunResult { Success = false, Message = "自动安装官方 SteamCMD 失败：" + ex.Message }; }
                }

                string targetDir = !string.IsNullOrWhiteSpace(targetRendererDirOverride)
                    ? Path.GetFullPath(targetRendererDirOverride).TrimEnd('\\')
                    : WallpaperEngineController.ResolveManagedRendererDir();

                ReportProgress(onProgress, "正在停止旧版内置渲染器并准备更新到应用目录…", 5);
                StopRendererInDirectory(targetDir);
                await Task.Delay(350, ct).ConfigureAwait(false);

                string cfgPath = Path.Combine(targetDir, "config.json");
                byte[] savedConfig = null;
                try { if (File.Exists(cfgPath)) savedConfig = File.ReadAllBytes(cfgPath); } catch (Exception diagEx) { DiagLog.Swallow("WallpaperEngineUpgrader.UpgradeOnlineViaSteamCmdAsync", diagEx); }
                Directory.CreateDirectory(targetDir);

                string pass = WorkshopService.UnprotectSecret(cfg.EncryptedPassword);
                bool hasToken = WorkshopService.HasCachedSteamToken(steamCmd, user);
                bool tryCachedOnly = (cfg.LoginVerified || hasToken) && string.IsNullOrWhiteSpace(guardCode);
                string startupPrefix = WorkshopService.BuildFastStartupPrefix(steamCmd);
                string accelCvars = WorkshopService.BuildFastDownloadCvars();

                Func<bool, string> buildUpdateArgs = delegate(bool cachedMode)
                {
                    return startupPrefix
                        + accelCvars
                        + "+force_install_dir \"" + targetDir.Replace("\"", "") + "\" "
                        + WorkshopService.BuildLoginArgs(user, cachedMode ? "" : pass, guardCode, cachedMode) + " "
                        + "+app_update " + WorkshopService.WallpaperEngineAppId + " +quit";
                };

                ReportProgress(onProgress, "正在通过官方 SteamCMD 将引擎直接更新至 " + targetDir + " …", -1);
                var res = await WorkshopService.RunHiddenSteamCmdAsync(steamCmd, buildUpdateArgs(tryCachedOnly), null, 0, targetDir, onProgress, ct, tryCachedOnly).ConfigureAwait(false);
                if (!res.Cancelled && res.NeedsLogin && tryCachedOnly && !string.IsNullOrEmpty(pass))
                {
                    ReportProgress(onProgress, "持久化令牌已过期，正在静默续期并继续更新引擎…", -1);
                    res = await WorkshopService.RunHiddenSteamCmdAsync(steamCmd, buildUpdateArgs(false), null, 0, targetDir, onProgress, ct, false).ConfigureAwait(false);
                }

                RestoreConfigAndMarkers(targetDir, savedConfig);
                CleanupEngineUpdateTemp(targetDir);

                if (res.Cancelled || res.NeedsLogin || res.NeedsGuardCode) return res;

                string exe64 = Path.Combine(targetDir, "wallpaper64.exe");
                string newVer = WallpaperEngineController.ReadEngineVersion(targetDir);
                if (res.Success && File.Exists(exe64))
                {
                    cfg.LoginVerified = true;
                    WorkshopService.SaveConfig(cfg);
                    return new WorkshopRunResult
                    {
                        Success = true,
                        OutputPath = targetDir,
                        Message = string.Format("✓ 已通过 SteamCMD 将应用目录引擎在线更新至 v{0}（路径：{1}）",
                            string.IsNullOrEmpty(newVer) ? "最新" : newVer, targetDir)
                    };
                }
                return new WorkshopRunResult
                {
                    Success = false,
                    Message = string.IsNullOrEmpty(res.Message) ? "在线更新引擎未完成，请确认该 Steam 账号已购买正版 Wallpaper Engine。" : res.Message
                };
            }, ct);
        }

        internal static void StopRendererInDirectory(string rendererDir)
        {
            if (string.IsNullOrWhiteSpace(rendererDir)) return;
            string normDir = Path.GetFullPath(rendererDir).TrimEnd('\\');
            try
            {
                var st = WallpaperEngineController.DetectStatus(false);
                if (st.IsRunning && !string.IsNullOrEmpty(st.InstallDir)
                    && string.Equals(Path.GetFullPath(st.InstallDir).TrimEnd('\\'), normDir, StringComparison.OrdinalIgnoreCase))
                {
                    WallpaperEngineController.StopRenderer();
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("WallpaperEngineUpgrader.StopRendererInDirectory", diagEx); }
            foreach (string name in new[] { "wallpaper64", "wallpaper32", "webwallpaper64", "webwallpaper32", "ui32" })
            {
                try
                {
                    foreach (var p in Process.GetProcessesByName(name))
                    {
                        using (p)
                        {
                            try
                            {
                                string fn = p.MainModule.FileName;
                                if (string.IsNullOrEmpty(fn)) continue;
                                if (!fn.StartsWith(normDir + "\\", StringComparison.OrdinalIgnoreCase)) continue;
                                if (!p.CloseMainWindow() || !p.WaitForExit(1000))
                                {
                                    p.Kill();
                                    p.WaitForExit(1500);
                                }
                            }
                            catch (Exception diagEx) { DiagLog.Swallow("WallpaperEngineUpgrader.StopRendererInDirectory", diagEx); }
                        }
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("WallpaperEngineUpgrader.StopRendererInDirectory", diagEx); }
            }
        }

        private static void RestoreConfigAndMarkers(string targetDir, byte[] savedConfig)
        {
            try
            {
                Directory.CreateDirectory(targetDir);
                string cfgPath = Path.Combine(targetDir, "config.json");
                if (savedConfig != null && savedConfig.Length > 0)
                {
                    File.WriteAllBytes(cfgPath, savedConfig);
                    WallpaperEngineController.PatchRendererConfigCefCommandLine(cfgPath);
                }
                File.WriteAllText(Path.Combine(targetDir, ".deskpilot-renderer"), "DeskPilot", new UTF8Encoding(false));
                File.WriteAllText(Path.Combine(targetDir, ".deskpilot-renderer-2.7.3"), "DeskPilot", new UTF8Encoding(false));
            }
            catch (Exception diagEx) { DiagLog.Swallow("WallpaperEngineUpgrader.RestoreConfigAndMarkers", diagEx); }
        }

        private static void CleanupEngineUpdateTemp(string targetDir)
        {
            foreach (string rel in new[] { @"steamapps\downloading", @"steamapps\temp" })
            {
                try
                {
                    string d = Path.Combine(targetDir, rel);
                    if (Directory.Exists(d)) Directory.Delete(d, true);
                }
                catch (Exception diagEx) { DiagLog.Swallow("WallpaperEngineUpgrader.CleanupEngineUpdateTemp", diagEx); }
            }
        }

        private static void CopyDirectoryIncremental(string sourceDir, string destDir)
        {
            Directory.CreateDirectory(destDir);
            foreach (string srcFile in Directory.GetFiles(sourceDir))
            {
                string dstFile = Path.Combine(destDir, Path.GetFileName(srcFile));
                try
                {
                    if (File.Exists(dstFile))
                    {
                        var sfi = new FileInfo(srcFile);
                        var dfi = new FileInfo(dstFile);
                        if (sfi.Length == dfi.Length && sfi.LastWriteTimeUtc == dfi.LastWriteTimeUtc)
                            continue;
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("WallpaperEngineUpgrader.CopyDirectoryIncremental", diagEx); }
                CopyFileWithRetry(srcFile, dstFile);
            }
            foreach (string sub in Directory.GetDirectories(sourceDir))
            {
                string name = Path.GetFileName(sub);
                if (string.Equals(name, "preview", StringComparison.OrdinalIgnoreCase)) continue;
                CopyDirectoryIncremental(sub, Path.Combine(destDir, name));
            }
        }

        private static void CopyFileWithRetry(string src, string dst)
        {
            for (int attempt = 0; attempt < 4; attempt++)
            {
                try
                {
                    File.Copy(src, dst, true);
                    return;
                }
                catch (IOException)
                {
                    if (attempt == 3) throw;
                    Thread.Sleep(220);
                }
                catch (UnauthorizedAccessException)
                {
                    if (attempt == 3) throw;
                    Thread.Sleep(220);
                }
            }
        }

        private static void ReportProgress(Action<WorkshopProgress> cb, string stage, int pct)
        {
            if (cb == null) return;
            try
            {
                cb(new WorkshopProgress { Stage = stage, Percent = pct });
            }
            catch (Exception diagEx) { DiagLog.Swallow("WallpaperEngineUpgrader.ReportProgress", diagEx); }
        }
    }
}
