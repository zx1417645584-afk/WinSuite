using System;
using System.Collections;
using System.Collections.Generic;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.IO.Compression;
using System.Linq;
using System.Net;
using System.Net.Http;
using System.Security.Cryptography;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;
using System.Threading.Tasks;
using System.Web.Script.Serialization;
using System.Windows;
using System.Windows.Media;
using System.Windows.Media.Imaging;

namespace DeskPilot
{
    internal static partial class WorkshopService
    {
        internal static Task<string> InstallOfficialSteamCmdAsync(Action<WorkshopProgress> onProgress, CancellationToken ct)
        {
            return Task.Run(async delegate
            {
                Report(onProgress, "正在下载 Valve 官方 SteamCMD 引导包…", 10, 0, 0, false);
                Directory.CreateDirectory(DefaultSteamCmdDir);
                string exePath = Path.Combine(DefaultSteamCmdDir, "steamcmd.exe");
                string zipPath = Path.Combine(DefaultSteamCmdDir, "steamcmd.zip");
                using (var resp = await Http.GetAsync(OfficialSteamCmdZipUrl, ct).ConfigureAwait(false))
                {
                    resp.EnsureSuccessStatusCode();
                    byte[] bytes = await resp.Content.ReadAsByteArrayAsync().ConfigureAwait(false);
                    if (bytes == null || bytes.Length < 1024)
                        throw new IOException("下载官方 SteamCMD 压缩包失败。");
                    File.WriteAllBytes(zipPath, bytes);
                }
                Report(onProgress, "正在解压 SteamCMD…", 25, 0, 0, false);
                try
                {
                    using (var archive = ZipFile.OpenRead(zipPath))
                    {
                        foreach (var entry in archive.Entries)
                        {
                            if (string.IsNullOrEmpty(entry.Name)) continue;
                            string dest = Path.Combine(DefaultSteamCmdDir, entry.Name);
                            entry.ExtractToFile(dest, true);
                        }
                    }
                }
                finally
                {
                    try { if (File.Exists(zipPath)) File.Delete(zipPath); } catch (Exception diagEx) { DiagLog.Swallow("WorkshopSteamCmdRunner.InstallOfficialSteamCmdAsync", diagEx); }
                }
                if (!File.Exists(exePath))
                    throw new FileNotFoundException("解压完成但未找到 steamcmd.exe。");

                var cfg = LoadConfig();
                cfg.SteamCmdPath = exePath;
                SaveConfig(cfg);

                // Run one silent self-update pass so the user never sees a black console later.
                if (!File.Exists(Path.Combine(DefaultSteamCmdDir, "steamclient.dll")))
                {
                    Report(onProgress, "正在后台静默初始化 SteamCMD 组件（首次约 30 MB）…", 35, 0, 0, false);
                    await RunHiddenSteamCmdAsync(exePath, "+quit", null, 0, null, onProgress, ct).ConfigureAwait(false);
                }

                Report(onProgress, "✓ 官方下载引擎已就绪", 100, 0, 0, false);
                return exePath;
            }, ct);
        }

        internal static Task<WorkshopRunResult> VerifyLoginAsync(WorkshopConfig cfg, string plainPassword, string guardCode, Action<WorkshopProgress> onProgress, CancellationToken ct)
        {
            return Task.Run(async delegate
            {
                if (cfg == null) cfg = LoadConfig();
                string user = (cfg.SteamUsername ?? "").Trim();
                if (string.IsNullOrEmpty(user))
                    return new WorkshopRunResult { Success = false, NeedsLogin = true, Message = "请先填写 Steam 用户名。" };

                string steamCmd = ResolveSteamCmdPath(cfg);
                if (string.IsNullOrEmpty(steamCmd) || !File.Exists(steamCmd))
                {
                    try { steamCmd = await InstallOfficialSteamCmdAsync(onProgress, ct).ConfigureAwait(false); }
                    catch (Exception ex) { return new WorkshopRunResult { Success = false, Message = "安装官方 SteamCMD 失败：" + ex.Message }; }
                }

                string pass = !string.IsNullOrEmpty(plainPassword) ? plainPassword : UnprotectSecret(cfg.EncryptedPassword);
                bool hasToken = HasCachedSteamToken(steamCmd, user);
                bool tryCachedOnly = hasToken && string.IsNullOrWhiteSpace(guardCode);
                string startupPrefix = BuildFastStartupPrefix(steamCmd);
                string args = startupPrefix + BuildLoginArgs(user, tryCachedOnly ? "" : pass, guardCode, tryCachedOnly) + " +quit";
                Report(onProgress, tryCachedOnly ? "检测到本地持久登录态，正在快速验证连接…" : "正在后台连接 Steam 并验证账号…", -1, 0, 0, false);

                var res = await RunHiddenSteamCmdAsync(steamCmd, args, null, 0, null, onProgress, ct, tryCachedOnly).ConfigureAwait(false);
                if (!res.Cancelled && !res.Success && tryCachedOnly && !string.IsNullOrEmpty(pass))
                {
                    Report(onProgress, "本地令牌已失效，正在使用密码重新认证…", -1, 0, 0, false);
                    string retryArgs = startupPrefix + BuildLoginArgs(user, pass, guardCode, false) + " +quit";
                    res = await RunHiddenSteamCmdAsync(steamCmd, retryArgs, null, 0, null, onProgress, ct, false).ConfigureAwait(false);
                }
                if (res.Success)
                {
                    cfg.SteamCmdPath = steamCmd;
                    cfg.LoginVerified = true;
                    if (!string.IsNullOrEmpty(pass) && cfg.RememberPassword)
                        cfg.EncryptedPassword = ProtectSecret(pass);
                    SaveConfig(cfg);
                    res.Message = "✓ Steam 账号登录验证成功！已在本机独立沙盒持久化保存官方登录态，后续下载免重复登录。";
                }
                return res;
            }, ct);
        }

        internal static Task<WorkshopRunResult> DownloadItemAsync(string workshopId, long expectedBytes, WorkshopConfig cfg, string plainPassword, string guardCode, Action<WorkshopProgress> onProgress, CancellationToken ct)
        {
            return Task.Run(async delegate
            {
                if (string.IsNullOrWhiteSpace(workshopId))
                    return new WorkshopRunResult { Success = false, Message = "无效的工坊壁纸 ID。" };
                if (cfg == null) cfg = LoadConfig();

                string user = (cfg.SteamUsername ?? "").Trim();
                if (string.IsNullOrEmpty(user))
                    return new WorkshopRunResult { Success = false, NeedsLogin = true, Message = "请先登录你拥有 Wallpaper Engine 的 Steam 账号。" };

                string steamCmd = ResolveSteamCmdPath(cfg);
                if (string.IsNullOrEmpty(steamCmd) || !File.Exists(steamCmd))
                {
                    try { steamCmd = await InstallOfficialSteamCmdAsync(onProgress, ct).ConfigureAwait(false); }
                    catch (Exception ex) { return new WorkshopRunResult { Success = false, Message = "自动安装官方 SteamCMD 失败：" + ex.Message }; }
                }

                string downloadRoot = GetDownloadRootDir(cfg);
                Directory.CreateDirectory(downloadRoot);
                try { WallpaperImports.AddDirectory(downloadRoot); } catch (Exception diagEx) { DiagLog.Swallow("WorkshopSteamCmdRunner.DownloadItemAsync", diagEx); }

                string pass = !string.IsNullOrEmpty(plainPassword) ? plainPassword : UnprotectSecret(cfg.EncryptedPassword);
                bool hasToken = HasCachedSteamToken(steamCmd, user);
                bool tryCachedOnly = (cfg.LoginVerified || hasToken) && string.IsNullOrWhiteSpace(guardCode) && string.IsNullOrEmpty(plainPassword);
                string startupPrefix = BuildFastStartupPrefix(steamCmd);
                string accelCvars = BuildFastDownloadCvars();
                string loginPart = BuildLoginArgs(user, tryCachedOnly ? "" : pass, guardCode, tryCachedOnly);
                string args = string.Format(
                    "{0}{1}+force_install_dir \"{2}\" {3} +workshop_download_item {4} {5} +quit",
                    startupPrefix,
                    accelCvars,
                    downloadRoot.Replace("\"", ""),
                    loginPart,
                    WallpaperEngineAppId,
                    workshopId);

                Report(onProgress, tryCachedOnly ? "极速模式：正在复用持久化会话接入高速节点…" : "正在连接 Steam 并准备高速下载壁纸…", -1, 0, expectedBytes, false);
                var res = await RunHiddenSteamCmdAsync(steamCmd, args, workshopId, expectedBytes, downloadRoot, onProgress, ct, tryCachedOnly).ConfigureAwait(false);

                // If cached session expired and we have a saved encrypted password, silently fall back to password login once.
                if (!res.Cancelled && res.NeedsLogin && tryCachedOnly && !string.IsNullOrEmpty(pass))
                {
                    Report(onProgress, "持久化登录令牌已过期，正在使用加密密码静默续期…", -1, 0, expectedBytes, false);
                    string retryArgs = string.Format(
                        "{0}{1}+force_install_dir \"{2}\" {3} +workshop_download_item {4} {5} +quit",
                        startupPrefix,
                        accelCvars,
                        downloadRoot.Replace("\"", ""),
                        BuildLoginArgs(user, pass, guardCode, false),
                        WallpaperEngineAppId,
                        workshopId);
                    res = await RunHiddenSteamCmdAsync(steamCmd, retryArgs, workshopId, expectedBytes, downloadRoot, onProgress, ct, false).ConfigureAwait(false);
                }

                if (res.Cancelled)
                {
                    CleanupTransientJunk(cfg, true);
                    return res;
                }

                // Locate newly downloaded files (only fall back to pre-existing final folder if SteamCMD itself succeeded!)
                string foundSource = FindDownloadedItemFolder(downloadRoot, Path.GetDirectoryName(steamCmd), workshopId, res.Success);
                if (!string.IsNullOrEmpty(foundSource))
                {
                    string cleanTarget = Path.Combine(downloadRoot, workshopId);
                    string finalDir = MoveOrSyncToTargetDir(foundSource, cleanTarget);
                    CleanupTransientJunk(cfg, false);
                    try { WallpaperImports.AddDirectory(downloadRoot); } catch (Exception diagEx) { DiagLog.Swallow("WorkshopSteamCmdRunner.DownloadItemAsync", diagEx); }
                    cfg.LoginVerified = true;
                    SaveConfig(cfg);
                    Report(onProgress, "✓ 下载完成，已自动入库", 100, expectedBytes, expectedBytes, false);
                    return new WorkshopRunResult
                    {
                        Success = true,
                        OutputPath = finalDir,
                        Message = "壁纸已下载至 " + finalDir
                    };
                }

                if (res.NeedsLogin || res.NeedsGuardCode) return res;
                CleanupTransientJunk(cfg, false);
                return new WorkshopRunResult
                {
                    Success = false,
                    Message = string.IsNullOrEmpty(res.Message)
                        ? "未能检测到下载完成的壁纸文件，请确认该 Steam 账号已拥有 Wallpaper Engine 且网络畅通。"
                        : res.Message
                };
            }, ct);
        }

        internal static string BuildFastStartupPrefix(string steamCmdExe)
        {
            if (string.IsNullOrWhiteSpace(steamCmdExe)) return "";
            try
            {
                string cmdDir = Path.GetDirectoryName(steamCmdExe);
                if (!string.IsNullOrEmpty(cmdDir) && File.Exists(Path.Combine(cmdDir, "steamclient.dll")))
                    return "-skipinitialbootstrap ";
            }
            catch (Exception diagEx) { DiagLog.Swallow("WorkshopSteamCmdRunner.BuildFastStartupPrefix", diagEx); }
            return "";
        }

        internal static string BuildFastDownloadCvars()
        {
            // Official Valve SteamCMD download throughput tuning:
            // - Enable HTTP/2 on Windows release branch with larger per-stream/connection windows
            // - Double initial parallel CDN download sources (4 -> 8) and evaluate connection scale-up every 3s
            // - Ensure zero artificial rate limit and skip redundant post-download re-hash pass
            return "+@nClientDownloadEnableHTTP2RelBranch 1 "
                 + "+@nClientDownloadProbUseHTTP2IfAvailable 100 "
                 + "+@nClientDownloadInitWindowSizeHTTP2Stream 4194304 "
                 + "+@nClientDownloadInitWindowSizeHTTP2Connection 16777216 "
                 + "+@cDefaultInitialDownloadSources 8 "
                 + "+@csecUpdateTargetNumConnectionsEpoch 3 "
                 + "+@fMinDataRateToAttemptTwoConnectionsMbps 0.5 "
                 + "+@fDownloadRateImprovementToAddAnotherConnection 1.05 "
                 + "+@nCSClientRateLimitKbps 0 "
                 + "+bVerifyAllDownloads 0 ";
        }

        internal static string BuildLoginArgs(string user, string pass, string guardCode, bool noPromptForPassword)
        {
            string u = (user ?? "").Replace("\"", "");
            string p = (pass ?? "").Replace("\"", "");
            string g = (guardCode ?? "").Trim().Replace("\"", "");
            var sb = new StringBuilder();
            if (noPromptForPassword)
                sb.Append("+@NoPromptForPassword 1 ");
            if (!string.IsNullOrEmpty(g))
                sb.Append("+set_steam_guard_code \"").Append(g).Append("\" ");
            sb.Append("+login \"").Append(u).Append("\"");
            if (!string.IsNullOrEmpty(p))
                sb.Append(" \"").Append(p).Append("\"");
            return sb.ToString();
        }

        internal static Task<WorkshopRunResult> DownloadBatchAsync(
            List<Tuple<string, string, long>> batchItems,
            WorkshopConfig cfg,
            Action<WorkshopProgress> onProgress,
            CancellationToken ct)
        {
            return Task.Run(async delegate
            {
                if (batchItems == null || batchItems.Count == 0)
                    return new WorkshopRunResult { Success = false, Message = "下载队列为空。" };
                if (batchItems.Count == 1)
                    return await DownloadItemAsync(batchItems[0].Item1, batchItems[0].Item3, cfg, null, null, onProgress, ct).ConfigureAwait(false);

                if (cfg == null) cfg = LoadConfig();
                string user = (cfg.SteamUsername ?? "").Trim();
                if (string.IsNullOrEmpty(user))
                    return new WorkshopRunResult { Success = false, NeedsLogin = true, Message = "请先登录 Steam 账号。" };

                string steamCmd = ResolveSteamCmdPath(cfg);
                if (string.IsNullOrEmpty(steamCmd) || !File.Exists(steamCmd))
                {
                    try { steamCmd = await InstallOfficialSteamCmdAsync(onProgress, ct).ConfigureAwait(false); }
                    catch (Exception ex) { return new WorkshopRunResult { Success = false, Message = "安装 SteamCMD 失败：" + ex.Message }; }
                }

                string downloadRoot = GetDownloadRootDir(cfg);
                Directory.CreateDirectory(downloadRoot);
                try { WallpaperImports.AddDirectory(downloadRoot); } catch (Exception diagEx) { DiagLog.Swallow("WorkshopSteamCmdRunner.DownloadBatchAsync", diagEx); }

                string pass = UnprotectSecret(cfg.EncryptedPassword);
                bool tryCachedOnly = cfg.LoginVerified || HasCachedSteamToken(steamCmd, user);
                string startupPrefix = BuildFastStartupPrefix(steamCmd);
                string accelCvars = BuildFastDownloadCvars();
                long totalExpected = 0;
                var itemsCmd = new StringBuilder();
                foreach (var it in batchItems)
                {
                    itemsCmd.Append("+workshop_download_item ").Append(WallpaperEngineAppId).Append(" ").Append(it.Item1).Append(" ");
                    totalExpected += Math.Max(0, it.Item3);
                }

                Func<bool, string> buildBatchArgs = delegate(bool cachedMode)
                {
                    return startupPrefix
                        + accelCvars
                        + "+@ShutdownOnFailedCommand 0 "
                        + "+force_install_dir \"" + downloadRoot.Replace("\"", "") + "\" "
                        + BuildLoginArgs(user, cachedMode ? "" : pass, null, cachedMode) + " "
                        + itemsCmd.ToString()
                        + "+quit";
                };

                Report(onProgress, string.Format("极速批量通道：单次连接下载 {0} 张壁纸（HTTP/2 多源加速）…", batchItems.Count), -1, 0, totalExpected, false);
                var res = await RunHiddenSteamCmdAsync(steamCmd, buildBatchArgs(tryCachedOnly), batchItems[0].Item1, totalExpected, downloadRoot, onProgress, ct, tryCachedOnly).ConfigureAwait(false);
                if (!res.Cancelled && res.NeedsLogin && tryCachedOnly && !string.IsNullOrEmpty(pass))
                {
                    Report(onProgress, "持久化登录令牌已过期，正在静默续期并继续批量下载…", -1, 0, totalExpected, false);
                    res = await RunHiddenSteamCmdAsync(steamCmd, buildBatchArgs(false), batchItems[0].Item1, totalExpected, downloadRoot, onProgress, ct, false).ConfigureAwait(false);
                }
                if (res.Cancelled) { CleanupTransientJunk(cfg, true); return res; }

                int okCount = 0;
                string lastOut = "";
                string cmdDir = Path.GetDirectoryName(steamCmd);
                foreach (var it in batchItems)
                {
                    string found = FindDownloadedItemFolder(downloadRoot, cmdDir, it.Item1, res.Success);
                    if (!string.IsNullOrEmpty(found))
                    {
                        lastOut = MoveOrSyncToTargetDir(found, Path.Combine(downloadRoot, it.Item1));
                        okCount++;
                    }
                }
                CleanupTransientJunk(cfg, false);
                if (okCount > 0)
                {
                    try { WallpaperImports.AddDirectory(downloadRoot); } catch (Exception diagEx) { DiagLog.Swallow("WorkshopSteamCmdRunner.DownloadBatchAsync", diagEx); }
                    cfg.LoginVerified = true;
                    SaveConfig(cfg);
                    return new WorkshopRunResult
                    {
                        Success = true,
                        OutputPath = lastOut,
                        Message = string.Format("批量下载完成：成功入库 {0}/{1} 张壁纸", okCount, batchItems.Count)
                    };
                }
                return res;
            }, ct);
        }

        internal static Task<WorkshopRunResult> RunHiddenSteamCmdAsync(
            string steamCmdExe,
            string args,
            string workshopId,
            long expectedBytes,
            string downloadRoot,
            Action<WorkshopProgress> onProgress,
            CancellationToken ct,
            bool reusingCachedSession = false)
        {
            return Task.Run(delegate
            {
                string cmdDir = Path.GetDirectoryName(steamCmdExe);
                string consoleLogPath = Path.Combine(cmdDir, @"logs\console_log.txt");
                string bootstrapLogPath = Path.Combine(cmdDir, @"logs\bootstrap_log.txt");
                string connectionLogPath = Path.Combine(cmdDir, @"logs\connection_log.txt");
                string workshopLogPath = Path.Combine(cmdDir, @"logs\workshop_log.txt");
                long consoleOffset = GetFileLengthSafe(consoleLogPath);
                long bootstrapOffset = GetFileLengthSafe(bootstrapLogPath);
                long connectionOffset = GetFileLengthSafe(connectionLogPath);
                long workshopOffset = GetFileLengthSafe(workshopLogPath);

                var psi = new ProcessStartInfo(steamCmdExe, args)
                {
                    WorkingDirectory = cmdDir,
                    UseShellExecute = false,
                    CreateNoWindow = true,
                    RedirectStandardOutput = true,
                    RedirectStandardError = true,
                    RedirectStandardInput = true
                };

                Process proc = null;
                try
                {
                    proc = Process.Start(psi);
                    if (proc == null)
                        return new WorkshopRunResult { Success = false, Message = "无法启动后台 SteamCMD 进程。" };
                    lock (ActiveSteamCmdLock) { _activeSteamCmdProc = proc; }

                    var liveStdOut = new StringBuilder();
                    var stdOutLock = new object();
                    var stdoutTask = Task.Run(delegate
                    {
                        try
                        {
                            char[] buf = new char[1024];
                            int n;
                            while ((n = proc.StandardOutput.Read(buf, 0, buf.Length)) > 0)
                            {
                                lock (stdOutLock) liveStdOut.Append(buf, 0, n);
                            }
                        }
                        catch (Exception diagEx) { DiagLog.Swallow("WorkshopSteamCmdRunner.RunHiddenSteamCmdAsync", diagEx); }
                    });
                    var stderrTask = proc.StandardError.ReadToEndAsync();

                    var logBuf = new StringBuilder();
                    int stdOutConsumed = 0;
                    bool needsLogin = false;
                    bool needsGuard = false;
                    bool waitingMobile = false;
                    bool invalidPass = false;
                    bool loginOk = false;
                    string lastStage = "正在启动 Steam 官方引擎…";
                    int lastPercent = -1;
                    long lastBytes = 0;
                    long speedSampleBytes = 0;
                    var speedClock = Stopwatch.StartNew();
                    double smoothedBps = 0;

                    while (!proc.WaitForExit(120))
                    {
                        if (ct.IsCancellationRequested)
                        {
                            TryKill(proc);
                            return new WorkshopRunResult { Success = false, Cancelled = true, Message = "已取消下载。" };
                        }

                        string newConsole = ReadAppendedText(consoleLogPath, ref consoleOffset);
                        string newBoot = ReadAppendedText(bootstrapLogPath, ref bootstrapOffset);
                        string newConn = ReadAppendedText(connectionLogPath, ref connectionOffset);
                        string newWs = ReadAppendedText(workshopLogPath, ref workshopOffset);
                        string newOut = "";
                        lock (stdOutLock)
                        {
                            if (liveStdOut.Length > stdOutConsumed)
                            {
                                newOut = liveStdOut.ToString(stdOutConsumed, liveStdOut.Length - stdOutConsumed);
                                stdOutConsumed = liveStdOut.Length;
                            }
                        }

                        string combined = newConsole + "\n" + newBoot + "\n" + newConn + "\n" + newWs + "\n" + newOut;
                        if (combined.Length > 4)
                        {
                            logBuf.Append(combined);
                            AnalyzeSteamLogChunk(combined, ref lastStage, ref lastPercent, ref needsLogin, ref needsGuard, ref waitingMobile, ref invalidPass, ref loginOk, reusingCachedSession);
                        }

                        // Stop immediately once Steam tells us it sent an email/2FA code or rejected password, so GUI pops up within <1s!
                        if (needsLogin || needsGuard || invalidPass)
                        {
                            TryKill(proc);
                            break;
                        }

                        if (!string.IsNullOrEmpty(workshopId))
                        {
                            long curBytes = MeasureDownloadingBytes(downloadRoot, cmdDir, workshopId);
                            if (curBytes > lastBytes)
                            {
                                double dt = speedClock.Elapsed.TotalSeconds;
                                if (dt >= 0.45)
                                {
                                    double inst = (curBytes - speedSampleBytes) / dt;
                                    smoothedBps = smoothedBps <= 0 ? inst : (smoothedBps * 0.55 + inst * 0.45);
                                    speedSampleBytes = curBytes;
                                    speedClock.Restart();
                                }
                                lastBytes = curBytes;
                                int pct = expectedBytes > 0
                                    ? Math.Min(99, Math.Max(1, (int)(curBytes * 100L / expectedBytes)))
                                    : -1;
                                lastPercent = pct;
                                string speedSuffix = smoothedBps >= 1024 ? (" · " + FormatBytes((long)smoothedBps) + "/s") : "";
                                lastStage = expectedBytes > 0
                                    ? string.Format("高速下载中… {0} / {1} ({2}%){3}", FormatBytes(curBytes), FormatBytes(expectedBytes), pct, speedSuffix)
                                    : string.Format("高速下载中… 已接收 {0}{1}", FormatBytes(curBytes), speedSuffix);
                            }
                        }

                        Report(onProgress, lastStage, lastPercent, lastBytes, expectedBytes, waitingMobile);
                    }

                    string tailConsole = ReadAppendedText(consoleLogPath, ref consoleOffset);
                    string tailConn = ReadAppendedText(connectionLogPath, ref connectionOffset);
                    if (!string.IsNullOrEmpty(tailConsole)) logBuf.Append(tailConsole);
                    if (!string.IsNullOrEmpty(tailConn)) logBuf.Append(tailConn);

                    try { stdoutTask.Wait(1200); } catch (Exception diagEx) { DiagLog.Swallow("WorkshopSteamCmdRunner.RunHiddenSteamCmdAsync", diagEx); }
                    try { stderrTask.Wait(400); } catch (Exception diagEx) { DiagLog.Swallow("WorkshopSteamCmdRunner.RunHiddenSteamCmdAsync", diagEx); }

                    string stdOut;
                    lock (stdOutLock) stdOut = liveStdOut.ToString();

                    string fullText = logBuf.ToString() + "\n" + stdOut;
                    AnalyzeSteamLogChunk(fullText, ref lastStage, ref lastPercent, ref needsLogin, ref needsGuard, ref waitingMobile, ref invalidPass, ref loginOk, reusingCachedSession);

                    // Guard takes precedence over Account Logon Denied because Steam emits Account Logon Denied right after requesting an email code!
                    if (needsGuard)
                        return new WorkshopRunResult { Success = false, NeedsGuardCode = true, Message = "Steam 已向你的绑定邮箱/令牌发送了 5 位动态验证码，请输入后完成验证。" };
                    if (invalidPass)
                        return new WorkshopRunResult { Success = false, NeedsLogin = true, Message = "Steam 用户名或密码不正确，请重新输入。" };
                    if (needsLogin)
                        return new WorkshopRunResult { Success = false, NeedsLogin = true, Message = "需要输入 Steam 密码完成登录验证。" };

                    if (fullText.IndexOf("No subscription", StringComparison.OrdinalIgnoreCase) >= 0
                        || fullText.IndexOf("Access Denied", StringComparison.OrdinalIgnoreCase) >= 0)
                    {
                        return new WorkshopRunResult { Success = false, Message = "下载被拒绝：请确认当前 Steam 账号已购买正版 Wallpaper Engine。" };
                    }
                    if (fullText.IndexOf("Rate Limit Exceeded", StringComparison.OrdinalIgnoreCase) >= 0)
                    {
                        return new WorkshopRunResult { Success = false, Message = "登录尝试过于频繁（Steam 限流），请稍等几分钟后再试。" };
                    }
                    if (fullText.IndexOf("ERROR! Download item", StringComparison.OrdinalIgnoreCase) >= 0)
                    {
                        return new WorkshopRunResult { Success = false, Message = "Steam 报告下载壁纸失败（可能是网络超时或该壁纸已被作者移除）。" };
                    }

                    bool ok = proc.ExitCode == 0 || loginOk || fullText.IndexOf("Success. Downloaded item", StringComparison.OrdinalIgnoreCase) >= 0;
                    return new WorkshopRunResult
                    {
                        Success = ok,
                        Message = ok ? "操作成功" : "SteamCMD 退出（代码 " + proc.ExitCode + "），请检查网络连接或账号状态。"
                    };
                }
                catch (Exception ex)
                {
                    return new WorkshopRunResult { Success = false, Message = "后台运行 SteamCMD 出错：" + ex.Message };
                }
                finally
                {
                    lock (ActiveSteamCmdLock)
                    {
                        if (object.ReferenceEquals(_activeSteamCmdProc, proc))
                            _activeSteamCmdProc = null;
                    }
                    if (proc != null) proc.Dispose();
                }
            }, ct);
        }

        private static readonly object ActiveSteamCmdLock = new object();
        private static Process _activeSteamCmdProc;

        internal static void AbortActiveSteamCmd()
        {
            Process active = null;
            lock (ActiveSteamCmdLock) { active = _activeSteamCmdProc; }
            if (active != null)
            {
                TryKill(active);
            }
            try
            {
                string isolatedDir = Path.GetFullPath(DefaultSteamCmdDir).TrimEnd('\\') + "\\";
                string appRuntimeDir = Path.GetFullPath(Path.Combine(AppDomain.CurrentDomain.BaseDirectory, @"DeskPilotRuntime\SteamCMD")).TrimEnd('\\') + "\\";
                string appLocalDir = Path.GetFullPath(Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "SteamCMD")).TrimEnd('\\') + "\\";
                var procs = Process.GetProcessesByName("steamcmd");
                foreach (var p in procs)
                {
                    using (p)
                    {
                        try
                        {
                            string fn = p.MainModule.FileName;
                            if (string.IsNullOrEmpty(fn)) continue;
                            string full = Path.GetFullPath(fn);
                            if (full.StartsWith(isolatedDir, StringComparison.OrdinalIgnoreCase)
                                || full.StartsWith(appRuntimeDir, StringComparison.OrdinalIgnoreCase)
                                || full.StartsWith(appLocalDir, StringComparison.OrdinalIgnoreCase))
                            {
                                if (!p.HasExited) p.Kill();
                            }
                        }
                        catch (Exception diagEx) { DiagLog.Swallow("WorkshopSteamCmdRunner.AbortActiveSteamCmd", diagEx); }
                    }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("WorkshopSteamCmdRunner.AbortActiveSteamCmd", diagEx); }
        }

        internal static void AnalyzeSteamLogChunk(
            string chunk,
            ref string stage,
            ref int percent,
            ref bool needsLogin,
            ref bool needsGuard,
            ref bool waitingMobile,
            ref bool invalidPass,
            ref bool loginOk,
            bool reusingCachedSession = false)
        {
            if (string.IsNullOrEmpty(chunk)) return;

            var pctMatch = Regex.Match(chunk, @"\[\s*(\d{1,3})%\]\s*([^\r\n]+)");
            if (pctMatch.Success)
            {
                int p;
                if (int.TryParse(pctMatch.Groups[1].Value, out p))
                {
                    percent = Math.Min(99, Math.Max(0, p));
                    stage = "初始化组件：" + pctMatch.Groups[2].Value.Trim() + " (" + percent + "%)";
                }
            }

            if (chunk.IndexOf("Loading Steam API", StringComparison.OrdinalIgnoreCase) >= 0)
                stage = reusingCachedSession ? "正在复用已登录会话连接 Steam 下载节点…" : "正在启动 Steam 官方引擎…";
            if (chunk.IndexOf("PingWebSocketCM", StringComparison.OrdinalIgnoreCase) >= 0
                || chunk.IndexOf("Connect() starting connection", StringComparison.OrdinalIgnoreCase) >= 0)
                stage = reusingCachedSession ? "正在接入 Steam 下载通道（免重新登录）…" : "正在连接 Steam 服务器节点…";
            if (chunk.IndexOf("ConnectionCompleted", StringComparison.OrdinalIgnoreCase) >= 0
                || chunk.IndexOf("Logging on [", StringComparison.OrdinalIgnoreCase) >= 0
                || chunk.IndexOf("Logging in user", StringComparison.OrdinalIgnoreCase) >= 0)
                stage = reusingCachedSession ? "已接通下载通道，正在请求工坊壁纸…" : "已连上 Steam，正在校验账号登录状态…";
            if (chunk.IndexOf("RecvMsgClientLogOnResponse() : [", StringComparison.OrdinalIgnoreCase) >= 0
                && chunk.IndexOf("'OK'", StringComparison.OrdinalIgnoreCase) >= 0)
            {
                loginOk = true;
                waitingMobile = false;
                stage = reusingCachedSession ? "已接入工坊服务器，正在拉取壁纸数据…" : "✓ Steam 登录成功，正在拉取壁纸数据…";
            }
            if (chunk.IndexOf("Waiting for client config", StringComparison.OrdinalIgnoreCase) >= 0
                || chunk.IndexOf("Waiting for user info", StringComparison.OrdinalIgnoreCase) >= 0)
            {
                loginOk = true;
                waitingMobile = false;
                stage = reusingCachedSession ? "正在同步壁纸清单并准备下载…" : "✓ Steam 登录成功，正在同步工坊信息…";
            }
            if (chunk.IndexOf("Downloading item", StringComparison.OrdinalIgnoreCase) >= 0)
            {
                loginOk = true;
                waitingMobile = false;
                stage = "正在从 Steam 创意工坊高速下载壁纸…";
            }
            if (chunk.IndexOf("Success. Downloaded item", StringComparison.OrdinalIgnoreCase) >= 0)
            {
                loginOk = true;
                waitingMobile = false;
                percent = 100;
                stage = "✓ 下载完成，正在整理壁纸文件…";
            }

            if (chunk.IndexOf("Waiting for confirmation", StringComparison.OrdinalIgnoreCase) >= 0
                || chunk.IndexOf("Steam Mobile App", StringComparison.OrdinalIgnoreCase) >= 0
                || chunk.IndexOf("confirmation in your Steam", StringComparison.OrdinalIgnoreCase) >= 0)
            {
                waitingMobile = true;
                stage = "📱 请在手机 Steam App 中点击「允许登录」确认…";
            }

            // Steam Guard Email / 2FA code prompts (including immediate connection_log trigger!)
            if (chunk.IndexOf("cannot call UpdateAuthSessionWithSteamGuardCode", StringComparison.OrdinalIgnoreCase) >= 0
                || chunk.IndexOf("Two-factor code", StringComparison.OrdinalIgnoreCase) >= 0
                || chunk.IndexOf("Steam Guard code", StringComparison.OrdinalIgnoreCase) >= 0
                || chunk.IndexOf("Steam Guard email", StringComparison.OrdinalIgnoreCase) >= 0
                || chunk.IndexOf("check your email for the message from Steam", StringComparison.OrdinalIgnoreCase) >= 0
                || chunk.IndexOf("Two-factor code mismatch", StringComparison.OrdinalIgnoreCase) >= 0)
            {
                needsGuard = true;
                stage = "📧 Steam 已发送动态验证码，请在弹窗中输入…";
            }
            if (chunk.IndexOf("Invalid Password", StringComparison.OrdinalIgnoreCase) >= 0
                || chunk.IndexOf("InvalidPassword", StringComparison.OrdinalIgnoreCase) >= 0)
            {
                invalidPass = true;
            }
            if (chunk.IndexOf("Cached credentials not found", StringComparison.OrdinalIgnoreCase) >= 0
                || Regex.IsMatch(chunk, @"(^|\r|\n)\s*password:\s*", RegexOptions.IgnoreCase))
            {
                needsLogin = true;
            }
        }

        private static string FindDownloadedItemFolder(string downloadRoot, string steamCmdDir, string workshopId, bool allowPreExistingFinal = true)
        {
            var candidates = new List<string>();
            if (!string.IsNullOrEmpty(downloadRoot))
            {
                candidates.Add(Path.Combine(downloadRoot, @"steamapps\workshop\content\" + WallpaperEngineAppId + "\\" + workshopId));
            }
            if (!string.IsNullOrEmpty(steamCmdDir))
            {
                candidates.Add(Path.Combine(steamCmdDir, @"steamapps\workshop\content\" + WallpaperEngineAppId + "\\" + workshopId));
            }
            if (allowPreExistingFinal && !string.IsNullOrEmpty(downloadRoot))
            {
                candidates.Add(Path.Combine(downloadRoot, workshopId));
            }
            foreach (string c in candidates)
            {
                try
                {
                    if (Directory.Exists(c) && Directory.EnumerateFileSystemEntries(c).Any())
                        return c;
                }
                catch (Exception diagEx) { DiagLog.Swallow("WorkshopSteamCmdRunner.FindDownloadedItemFolder", diagEx); }
            }
            return null;
        }

        private static string MoveOrSyncToTargetDir(string sourceDir, string targetDir)
        {
            try
            {
                string srcNorm = Path.GetFullPath(sourceDir).TrimEnd('\\');
                string dstNorm = Path.GetFullPath(targetDir).TrimEnd('\\');
                if (srcNorm.Equals(dstNorm, StringComparison.OrdinalIgnoreCase))
                    return dstNorm;

                if (Directory.Exists(dstNorm))
                {
                    try { Directory.Delete(dstNorm, true); } catch (Exception diagEx) { DiagLog.Swallow("WorkshopSteamCmdRunner.MoveOrSyncToTargetDir", diagEx); }
                }

                if (string.Equals(Path.GetPathRoot(srcNorm), Path.GetPathRoot(dstNorm), StringComparison.OrdinalIgnoreCase))
                {
                    Directory.CreateDirectory(Path.GetDirectoryName(dstNorm));
                    Directory.Move(srcNorm, dstNorm);
                    return dstNorm;
                }

                CopyDirectory(srcNorm, dstNorm);
                try { Directory.Delete(srcNorm, true); } catch (Exception diagEx) { DiagLog.Swallow("WorkshopSteamCmdRunner.MoveOrSyncToTargetDir", diagEx); }
                return dstNorm;
            }
            catch
            {
                return sourceDir;
            }
        }

        private static void CopyDirectory(string sourceDir, string targetDir)
        {
            Directory.CreateDirectory(targetDir);
            foreach (string file in Directory.GetFiles(sourceDir))
            {
                string dest = Path.Combine(targetDir, Path.GetFileName(file));
                File.Copy(file, dest, true);
            }
            foreach (string sub in Directory.GetDirectories(sourceDir))
            {
                CopyDirectory(sub, Path.Combine(targetDir, Path.GetFileName(sub)));
            }
        }

        private static long MeasureDownloadingBytes(string downloadRoot, string steamCmdDir, string workshopId)
        {
            long max = 0;
            var dirs = new List<string>();
            if (!string.IsNullOrEmpty(downloadRoot))
            {
                dirs.Add(Path.Combine(downloadRoot, @"steamapps\workshop\downloads\" + WallpaperEngineAppId + "\\" + workshopId));
                dirs.Add(Path.Combine(downloadRoot, @"steamapps\workshop\content\" + WallpaperEngineAppId + "\\" + workshopId));
            }
            if (!string.IsNullOrEmpty(steamCmdDir))
            {
                dirs.Add(Path.Combine(steamCmdDir, @"steamapps\workshop\downloads\" + WallpaperEngineAppId + "\\" + workshopId));
                dirs.Add(Path.Combine(steamCmdDir, @"steamapps\workshop\content\" + WallpaperEngineAppId + "\\" + workshopId));
            }
            foreach (string d in dirs)
            {
                long sz = GetDirSizeSafe(d);
                if (sz > max) max = sz;
            }
            return max;
        }

        private static long GetDirSizeSafe(string dir)
        {
            if (string.IsNullOrEmpty(dir) || !Directory.Exists(dir)) return 0;
            long total = 0;
            try
            {
                foreach (string f in Directory.EnumerateFiles(dir, "*", SearchOption.AllDirectories))
                {
                    try { total += new FileInfo(f).Length; } catch (Exception diagEx) { DiagLog.Swallow("WorkshopSteamCmdRunner.GetDirSizeSafe", diagEx); }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("WorkshopSteamCmdRunner.GetDirSizeSafe", diagEx); }
            return total;
        }

        private static long GetFileLengthSafe(string path)
        {
            try { return File.Exists(path) ? new FileInfo(path).Length : 0; }
            catch { return 0; }
        }

        private static string ReadAppendedText(string path, ref long offset)
        {
            try
            {
                if (!File.Exists(path)) return "";
                using (var fs = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete))
                {
                    if (fs.Length < offset) offset = 0;
                    if (fs.Length == offset) return "";
                    fs.Seek(offset, SeekOrigin.Begin);
                    int toRead = (int)Math.Min(65536, fs.Length - offset);
                    byte[] buf = new byte[toRead];
                    int read = fs.Read(buf, 0, toRead);
                    offset += read;
                    return Encoding.UTF8.GetString(buf, 0, read);
                }
            }
            catch { return ""; }
        }

        private static void TryKill(Process p)
        {
            try { if (p != null && !p.HasExited) p.Kill(); }
            catch (Exception diagEx) { DiagLog.Swallow("WorkshopSteamCmdRunner.TryKill", diagEx); }
        }

        private static void Report(Action<WorkshopProgress> cb, string stage, int pct, long doneBytes, long totalBytes, bool mobile)
        {
            if (cb == null) return;
            try
            {
                cb(new WorkshopProgress
                {
                    Stage = stage,
                    Percent = pct,
                    DownloadedBytes = doneBytes,
                    TotalBytes = totalBytes,
                    WaitingMobileConfirm = mobile
                });
            }
            catch (Exception diagEx) { DiagLog.Swallow("WorkshopSteamCmdRunner.Report", diagEx); }
        }

    }
}
