using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;
using System.Web.Script.Serialization;

namespace DeskPilot
{
    public static partial class SoftwareMoveEngine
    {
        private const uint GENERIC_WRITE = 0x40000000;
        private const uint FILE_SHARE_READ = 0x00000001;
        private const uint FILE_SHARE_WRITE = 0x00000002;
        private const uint FILE_SHARE_DELETE = 0x00000004;
        private const uint OPEN_EXISTING = 3;
        private const uint FILE_FLAG_BACKUP_SEMANTICS = 0x02000000;
        private const uint FILE_FLAG_OPEN_REPARSE_POINT = 0x00200000;
        private const uint FSCTL_SET_REPARSE_POINT = 0x000900A4;
        private const uint IO_REPARSE_TAG_MOUNT_POINT = 0xA0000003;

        [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        private static extern IntPtr CreateFileW(
            string lpFileName,
            uint dwDesiredAccess,
            uint dwShareMode,
            IntPtr lpSecurityAttributes,
            uint dwCreationDisposition,
            uint dwFlagsAndAttributes,
            IntPtr hTemplateFile);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool DeviceIoControl(
            IntPtr hDevice,
            uint dwIoControlCode,
            byte[] lpInBuffer,
            uint nInBufferSize,
            IntPtr lpOutBuffer,
            uint nOutBufferSize,
            out uint lpBytesReturned,
            IntPtr lpOverlapped);

        [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        private static extern bool RemoveDirectoryW(string lpPathName);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool CloseHandle(IntPtr hObject);

        /// <summary>
        /// Zero-restart on-demand elevated worker invoked via: DeskPilot.exe --elevated-move "<planPath>"
        /// </summary>
        public static void RunElevatedMovePlan(string planPath)
        {
            var result = new SoftwareMoveResult { Ok = false, ErrorMessage = "未执行任何搬家计划" };
            string resPath = planPath + ".result.json";
            string progPath = planPath + ".progress.json";
            var ser = new JavaScriptSerializer { MaxJsonLength = 16 * 1024 * 1024 };
            var progSw = Stopwatch.StartNew();

            Action<SoftwareMoveProgress> writeProgress = delegate(SoftwareMoveProgress p)
            {
                if (progSw.ElapsedMilliseconds < 350) return;
                progSw.Restart();
                try { File.WriteAllText(progPath, ser.Serialize(p), Encoding.UTF8); } catch (Exception diagEx) { DiagLog.Swallow("SoftwareMoveEngine.WriteElevatedProgress", diagEx); }
            };

            try
            {
                if (!File.Exists(planPath)) return;
                var plan = ser.Deserialize<ElevatedMovePlan>(File.ReadAllText(planPath, Encoding.UTF8));
                if (plan == null) return;

                if (string.Equals(plan.Action, "move", StringComparison.OrdinalIgnoreCase))
                {
                    int expF;
                    long expB;
                    MeasureDirectoryExact(plan.SourceDir, out expF, out expB);
                    result = ExecuteMoveLocalCore(
                        plan.AppId, plan.AppName, plan.Publisher, plan.DisplayIcon,
                        NormalizeDir(plan.SourceDir), NormalizeDir(plan.TargetDir),
                        expF, expB, plan.ProcessIdsToKill, writeProgress, plan.LedgerPath);
                }
                else if (string.Equals(plan.Action, "undo", StringComparison.OrdinalIgnoreCase))
                {
                    int expF;
                    long expB;
                    MeasureDirectoryExact(plan.TargetDir, out expF, out expB);
                    var rec = new SoftwareMoveRecord
                    {
                        Id = plan.RecordId,
                        AppName = plan.AppName,
                        SourceDir = plan.SourceDir,
                        TargetDir = plan.TargetDir
                    };
                    result = ExecuteUndoLocalCore(
                        rec, NormalizeDir(plan.SourceDir), NormalizeDir(plan.TargetDir),
                        expF, expB, plan.ProcessIdsToKill, writeProgress, plan.LedgerPath);
                }
            }
            catch (Exception ex)
            {
                result = new SoftwareMoveResult { Ok = false, ErrorMessage = ex.Message };
                DiagLog.Swallow("SoftwareMoveEngine.RunElevatedMovePlan", ex);
            }
            finally
            {
                try { File.WriteAllText(resPath, ser.Serialize(result), Encoding.UTF8); } catch (Exception diagEx) { DiagLog.Swallow("SoftwareMoveEngine.WriteElevatedResult", diagEx); }
            }
        }

        private static SoftwareMoveResult InvokeElevatedMoveHelper(ElevatedMovePlan plan, Action<SoftwareMoveProgress> onProgress)
        {
            var res = new SoftwareMoveResult { Ok = false, ErrorMessage = "提权搬家助手未返回结果" };
            string exePath = Process.GetCurrentProcess().MainModule.FileName;
            string planPath = Path.Combine(Path.GetTempPath(), "deskpilot-move-" + Guid.NewGuid().ToString("N") + ".json");
            string resPath = planPath + ".result.json";
            string progPath = planPath + ".progress.json";
            var ser = new JavaScriptSerializer { MaxJsonLength = 16 * 1024 * 1024 };

            try
            {
                File.WriteAllText(planPath, ser.Serialize(plan), Encoding.UTF8);
                var psi = new ProcessStartInfo(exePath, "--elevated-move \"" + planPath + "\"")
                {
                    UseShellExecute = true,
                    Verb = "runas",
                    WindowStyle = ProcessWindowStyle.Hidden
                };
                using (var p = Process.Start(psi))
                {
                    if (p != null)
                    {
                        while (!p.WaitForExit(350))
                        {
                            if (onProgress != null && File.Exists(progPath))
                            {
                                try
                                {
                                    var prog = ser.Deserialize<SoftwareMoveProgress>(File.ReadAllText(progPath, Encoding.UTF8));
                                    if (prog != null) onProgress(prog);
                                }
                                catch (Exception diagEx) { DiagLog.Swallow("SoftwareMoveEngine.PollElevatedProgress", diagEx); }
                            }
                        }
                    }
                }

                if (File.Exists(resPath))
                {
                    var parsed = ser.Deserialize<SoftwareMoveResult>(File.ReadAllText(resPath, Encoding.UTF8));
                    if (parsed != null) res = parsed;
                }
            }
            catch (System.ComponentModel.Win32Exception ex)
            {
                if (ex.NativeErrorCode == 1223)
                    return new SoftwareMoveResult { Ok = false, UacCancelled = true, ErrorMessage = "已取消管理员权限授权（UAC）" };
                res.ErrorMessage = ex.Message;
            }
            catch (Exception ex)
            {
                res.ErrorMessage = ex.Message;
                DiagLog.Swallow("SoftwareMoveEngine.InvokeElevatedMoveHelper", ex);
            }
            finally
            {
                try { if (File.Exists(planPath)) File.Delete(planPath); } catch (Exception diagEx) { DiagLog.Swallow("SoftwareMoveEngine.DeleteTempPlan", diagEx); }
                try { if (File.Exists(resPath)) File.Delete(resPath); } catch (Exception diagEx) { DiagLog.Swallow("SoftwareMoveEngine.DeleteTempResult", diagEx); }
                try { if (File.Exists(progPath)) File.Delete(progPath); } catch (Exception diagEx) { DiagLog.Swallow("SoftwareMoveEngine.DeleteTempProgress", diagEx); }
            }
            return res;
        }

        // =========================================================================
        // Native Win32 NTFS Directory Junction (Zero cmd.exe, Zero Black Window)
        // =========================================================================

        public static bool IsDirectoryJunction(string path)
        {
            if (string.IsNullOrWhiteSpace(path)) return false;
            try
            {
                if (!Directory.Exists(path)) return false;
                return (File.GetAttributes(path) & FileAttributes.ReparsePoint) != 0;
            }
            catch { return false; }
        }

        public static bool CreateDirectoryJunction(string junctionPath, string targetPath, out int win32Error)
        {
            win32Error = 0;
            string normJunction = NormalizeDir(junctionPath);
            string normTarget = NormalizeDir(targetPath);

            try
            {
                if (Directory.Exists(normJunction) || File.Exists(normJunction))
                {
                    win32Error = 183; // ERROR_ALREADY_EXISTS
                    return false;
                }

                Directory.CreateDirectory(normJunction);
                IntPtr handle = CreateFileW(
                    normJunction,
                    GENERIC_WRITE,
                    FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                    IntPtr.Zero,
                    OPEN_EXISTING,
                    FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                    IntPtr.Zero);

                if (handle == IntPtr.Zero || handle == new IntPtr(-1))
                {
                    win32Error = Marshal.GetLastWin32Error();
                    try { Directory.Delete(normJunction, false); } catch (Exception diagEx) { DiagLog.Swallow("SoftwareMoveEngine.CleanupOpenFailedJunction", diagEx); }
                    return false;
                }

                try
                {
                    string substituteName = @"\??\" + normTarget;
                    string printName = normTarget;
                    byte[] subBytes = Encoding.Unicode.GetBytes(substituteName);
                    byte[] prtBytes = Encoding.Unicode.GetBytes(printName);

                    int reparseDataLen = 8 + subBytes.Length + 2 + prtBytes.Length + 2;
                    byte[] buf = new byte[8 + reparseDataLen];

                    // REPARSE_DATA_BUFFER header
                    BitConverter.GetBytes(IO_REPARSE_TAG_MOUNT_POINT).CopyTo(buf, 0);
                    BitConverter.GetBytes((ushort)reparseDataLen).CopyTo(buf, 4);
                    BitConverter.GetBytes((ushort)0).CopyTo(buf, 6);

                    // MountPointReparseBuffer header
                    BitConverter.GetBytes((ushort)0).CopyTo(buf, 8);
                    BitConverter.GetBytes((ushort)subBytes.Length).CopyTo(buf, 10);
                    BitConverter.GetBytes((ushort)(subBytes.Length + 2)).CopyTo(buf, 12);
                    BitConverter.GetBytes((ushort)prtBytes.Length).CopyTo(buf, 14);

                    Buffer.BlockCopy(subBytes, 0, buf, 16, subBytes.Length);
                    Buffer.BlockCopy(prtBytes, 0, buf, 16 + subBytes.Length + 2, prtBytes.Length);

                    uint bytesReturned;
                    bool ok = DeviceIoControl(handle, FSCTL_SET_REPARSE_POINT, buf, (uint)buf.Length, IntPtr.Zero, 0, out bytesReturned, IntPtr.Zero);
                    if (!ok)
                    {
                        win32Error = Marshal.GetLastWin32Error();
                        return false;
                    }
                    return true;
                }
                finally
                {
                    CloseHandle(handle);
                    if (win32Error != 0)
                    {
                        try { Directory.Delete(normJunction, false); } catch (Exception diagEx) { DiagLog.Swallow("SoftwareMoveEngine.CleanupFailedJunction", diagEx); }
                    }
                }
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("SoftwareMoveEngine.CreateDirectoryJunction", diagEx);
                try { if (Directory.Exists(normJunction) && !IsDirectoryJunction(normJunction)) Directory.Delete(normJunction, false); } catch (Exception cleanEx) { DiagLog.Swallow("SoftwareMoveEngine.CleanupExceptedJunction", cleanEx); }
                return false;
            }
        }

        public static bool RemoveJunctionOnly(string junctionPath)
        {
            string norm = NormalizeDir(junctionPath);
            if (!IsDirectoryJunction(norm)) return false;
            return RemoveDirectoryW(norm);
        }

        private static bool VerifyJunctionReadable(string junctionPath)
        {
            try
            {
                if (!IsDirectoryJunction(junctionPath)) return false;
                using (var e = Directory.EnumerateFileSystemEntries(junctionPath).GetEnumerator())
                {
                    e.MoveNext();
                }
                return true;
            }
            catch { return false; }
        }

        // =========================================================================
        // File Copy, Verification & Directory Utilities
        // =========================================================================

        private static bool CopyDirectoryVerified(
            string srcDir,
            string dstDir,
            int totalFiles,
            long totalBytes,
            ref int copiedFiles,
            ref long copiedBytes,
            Stopwatch progressSw,
            Action<SoftwareMoveProgress> onProgress,
            out string errorMessage)
        {
            errorMessage = "";
            try
            {
                Directory.CreateDirectory(dstDir);
                var stack = new Stack<Tuple<string, string>>();
                stack.Push(Tuple.Create(srcDir, dstDir));

                while (stack.Count > 0)
                {
                    var pair = stack.Pop();
                    string curSrc = pair.Item1;
                    string curDst = pair.Item2;
                    Directory.CreateDirectory(curDst);

                    foreach (string file in Directory.EnumerateFiles(curSrc))
                    {
                        var fi = new FileInfo(file);
                        if ((fi.Attributes & FileAttributes.ReparsePoint) != 0) continue;
                        string name = Path.GetFileName(file);
                        string targetFile = Path.Combine(curDst, name);
                        File.Copy(file, targetFile, true);
                        try
                        {
                            File.SetLastWriteTimeUtc(targetFile, fi.LastWriteTimeUtc);
                            FileAttributes cleanAttr = fi.Attributes & ~FileAttributes.ReadOnly;
                            if (cleanAttr != 0) File.SetAttributes(targetFile, cleanAttr);
                        }
                        catch (Exception diagEx) { DiagLog.Swallow("SoftwareMoveEngine.PreserveFileMetadata", diagEx); }

                        copiedFiles++;
                        copiedBytes += fi.Length;

                        if (onProgress != null && progressSw.ElapsedMilliseconds >= 220)
                        {
                            progressSw.Restart();
                            ReportProgress(onProgress, "正在安全复制文件...", copiedFiles, totalFiles, copiedBytes, totalBytes);
                        }
                    }

                    foreach (string sub in Directory.EnumerateDirectories(curSrc))
                    {
                        var attr = File.GetAttributes(sub);
                        if ((attr & FileAttributes.ReparsePoint) != 0) continue;
                        string subName = Path.GetFileName(sub);
                        stack.Push(Tuple.Create(sub, Path.Combine(curDst, subName)));
                    }
                }
                return true;
            }
            catch (Exception ex)
            {
                errorMessage = ex.Message;
                return false;
            }
        }

        private static void MeasureDirectoryFast(string root, out int fileCount, out long totalBytes, CancellationToken token)
        {
            fileCount = 0;
            totalBytes = 0;
            if (string.IsNullOrEmpty(root) || !Directory.Exists(root)) return;
            if (NativeScanInterop.TryMeasureDirStats(root, -1, 100000, 3000, out NativeScanInterop.DpDirStats stats))
            {
                fileCount = (int)Math.Min((ulong)int.MaxValue, stats.FileCount);
                totalBytes = (long)Math.Min((ulong)long.MaxValue, stats.TotalBytes);
                return;
            }
            MeasureDirectoryExact(root, out fileCount, out totalBytes, token);
        }

        private static void MeasureDirectoryExact(string root, out int fileCount, out long totalBytes, CancellationToken token = default(CancellationToken))
        {
            fileCount = 0;
            totalBytes = 0;
            try
            {
                var stack = new Stack<DirectoryInfo>();
                stack.Push(new DirectoryInfo(root));
                while (stack.Count > 0 && !token.IsCancellationRequested)
                {
                    var cur = stack.Pop();
                    IEnumerable<FileSystemInfo> entries;
                    try { entries = cur.EnumerateFileSystemInfos(); } catch { continue; }
                    foreach (var fsi in entries)
                    {
                        if (token.IsCancellationRequested) return;
                        try
                        {
                            if ((fsi.Attributes & FileAttributes.ReparsePoint) != 0) continue;
                            var fi = fsi as FileInfo;
                            if (fi != null)
                            {
                                fileCount++;
                                totalBytes += fi.Length;
                            }
                            else if (fsi is DirectoryInfo di)
                            {
                                stack.Push(di);
                            }
                        }
                        catch (Exception diagEx) { DiagLog.Swallow("SoftwareMoveEngine.MeasureEntry", diagEx); }
                    }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("SoftwareMoveEngine.MeasureDirectoryExact", diagEx); }
        }

        private static bool HasEnoughFreeSpace(string driveRoot, long neededBytes, out long freeBytes)
        {
            freeBytes = 0;
            try
            {
                var di = new DriveInfo(driveRoot);
                if (!di.IsReady) return false;
                freeBytes = di.AvailableFreeSpace;
                return freeBytes >= neededBytes;
            }
            catch { return false; }
        }

        private static bool CanWriteToParentDirectory(string path)
        {
            try
            {
                string parent = Path.GetDirectoryName(NormalizeDir(path));
                if (string.IsNullOrEmpty(parent)) return false;
                while (!string.IsNullOrEmpty(parent) && !Directory.Exists(parent))
                {
                    string next = Path.GetDirectoryName(parent);
                    if (string.Equals(next, parent, StringComparison.OrdinalIgnoreCase)) break;
                    parent = next;
                }
                if (string.IsNullOrEmpty(parent) || !Directory.Exists(parent)) return false;

                string probe = Path.Combine(parent, ".dp_perm_probe_" + Guid.NewGuid().ToString("N").Substring(0, 8));
                using (File.Create(probe, 1, FileOptions.DeleteOnClose)) { }
                return true;
            }
            catch { return false; }
        }

        private static bool TryDeleteDirectoryForce(string dir)
        {
            if (string.IsNullOrEmpty(dir) || !Directory.Exists(dir)) return true;
            try
            {
                var stack = new Stack<string>();
                stack.Push(dir);
                while (stack.Count > 0)
                {
                    string cur = stack.Pop();
                    try
                    {
                        var attr = File.GetAttributes(cur);
                        if ((attr & FileAttributes.ReparsePoint) != 0) continue;
                        if ((attr & FileAttributes.ReadOnly) != 0) File.SetAttributes(cur, attr & ~FileAttributes.ReadOnly);
                        foreach (string f in Directory.EnumerateFiles(cur))
                        {
                            try
                            {
                                var fa = File.GetAttributes(f);
                                if ((fa & FileAttributes.ReadOnly) != 0) File.SetAttributes(f, fa & ~FileAttributes.ReadOnly);
                            }
                            catch (Exception diagEx) { DiagLog.Swallow("SoftwareMoveEngine.ClearFileReadOnly", diagEx); }
                        }
                        foreach (string d in Directory.EnumerateDirectories(cur)) stack.Push(d);
                    }
                    catch (Exception diagEx) { DiagLog.Swallow("SoftwareMoveEngine.ClearDirReadOnly", diagEx); }
                }
                Directory.Delete(dir, true);
                return !Directory.Exists(dir);
            }
            catch
            {
                return !Directory.Exists(dir);
            }
        }

        private static string SanitizeFolderName(string raw)
        {
            if (string.IsNullOrWhiteSpace(raw)) return "MovedApp";
            string cleaned = Regex.Replace(raw.Trim(), @"[<>:""/\\|?*\x00-\x1F]+", "_");
            cleaned = cleaned.Trim('.', ' ');
            if (cleaned.Length > 48) cleaned = cleaned.Substring(0, 48).Trim('.', ' ');
            return string.IsNullOrWhiteSpace(cleaned) ? "MovedApp" : cleaned;
        }

        private static string NormalizeDir(string path)
        {
            if (string.IsNullOrWhiteSpace(path)) return "";
            string full = Path.GetFullPath(path.Trim());
            string root = Path.GetPathRoot(full) ?? "";
            if (full.Length > root.Length) full = full.TrimEnd('\\', '/');
            return full;
        }

        private static bool IsPathSameOrChild(string path, string parent)
        {
            string p = NormalizeDir(path).ToLowerInvariant();
            string par = NormalizeDir(parent).ToLowerInvariant();
            if (string.IsNullOrEmpty(p) || string.IsNullOrEmpty(par)) return false;
            return p == par || p.StartsWith(par + "\\");
        }

        private static void ReportProgress(Action<SoftwareMoveProgress> cb, string stage, int filesDone, int totalFiles, long bytesDone, long totalBytes)
        {
            if (cb == null) return;
            try
            {
                cb(new SoftwareMoveProgress
                {
                    Stage = stage,
                    FilesDone = filesDone,
                    TotalFiles = totalFiles,
                    BytesDone = bytesDone,
                    TotalBytes = totalBytes
                });
            }
            catch (Exception diagEx) { DiagLog.Swallow("SoftwareMoveEngine.ReportProgress", diagEx); }
        }
    }
}
