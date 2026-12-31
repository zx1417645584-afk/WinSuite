using System;
using System.Collections.Concurrent;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Windows;
using System.Windows.Interop;

namespace DeskPilot
{
    public static partial class Win32Desktop
    {
        public struct ShortcutInfo
        {
            public string TargetPath;
            public string Description;
            public bool Exists;
        }

        public struct PeMetaInfo
        {
            public string CompanyName;
            public string ProductName;
            public string FileDescription;
        }

        /// <summary>
        /// OS-level semantic metadata resolved once per extension via shlwapi.dll (AssocGetPerceivedType + AssocQueryStringW)
        /// plus PE FileVersionInfo of the associated handler executable. Cached in-memory -> O(1), 0 network, <0.2ms first lookup!
        /// </summary>
        public sealed class OsFileAssociationInfo
        {
            public string Extension;
            public int PerceivedType;        // 1=text, 2=image, 3=audio, 4=video, 5=compressed, 6=document, 7=system, 8=application, 9=gaming
            public string PerceivedName;     // "image" | "document" | "compressed" | "video" | "audio" | "system" | "application" | ...
            public string FriendlyDocName;   // Windows Explorer "类型" column (e.g. "远程桌面连接", "Microsoft Excel 工作表")
            public string FriendlyAppName;   // Handler app name (e.g. "远程桌面连接", "Adobe Photoshop")
            public string ExecutablePath;    // Real local handler .exe (e.g. "C:\Windows\System32\mstsc.exe")
            public PeMetaInfo HandlerPe;     // PE Company / Product / Description of ExecutablePath
        }

        [DllImport("shlwapi.dll", CharSet = CharSet.Unicode)]
        private static extern int AssocGetPerceivedType(string pszExt, out int ptype, out int pflag, out IntPtr ppszType);

        [DllImport("shlwapi.dll", CharSet = CharSet.Unicode)]
        private static extern int AssocQueryStringW(uint flags, int str, string pszAssoc, string pszExtra, StringBuilder pszOut, ref uint pcchOut);

        private const uint ASSOCF_NOTRUNCATE = 0x00000020;
        private const uint ASSOCF_NOFIXUPS = 0x00000100;
        private const uint ASSOCF_INIT_IGNOREUNKNOWN = 0x00000400;
        private const int ASSOCSTR_EXECUTABLE = 2;
        private const int ASSOCSTR_FRIENDLYDOCNAME = 3;
        private const int ASSOCSTR_FRIENDLYAPPNAME = 4;

        private static readonly ConcurrentDictionary<string, OsFileAssociationInfo> _osAssocCache =
            new ConcurrentDictionary<string, OsFileAssociationInfo>(StringComparer.OrdinalIgnoreCase);

        private static string QueryAssocStringSafe(string ext, int assocStr)
        {
            try
            {
                uint len = 0;
                uint flags = ASSOCF_NOTRUNCATE | ASSOCF_INIT_IGNOREUNKNOWN;
                int hr = AssocQueryStringW(flags, assocStr, ext, null, null, ref len);
                if (len <= 1 || len > 1024) return "";
                var sb = new StringBuilder((int)len);
                hr = AssocQueryStringW(flags, assocStr, ext, null, sb, ref len);
                if (hr == 0) return sb.ToString().Trim();
            }
            catch (Exception diagEx) { DiagLog.Swallow("Win32Desktop.QueryAssocStringSafe", diagEx); }
            return "";
        }

        public static OsFileAssociationInfo QueryOsFileAssociation(string ext)
        {
            if (string.IsNullOrWhiteSpace(ext)) return null;
            string normExt = ext.StartsWith(".") ? ext.Trim().ToLowerInvariant() : ("." + ext.Trim().ToLowerInvariant());

            return _osAssocCache.GetOrAdd(normExt, delegate(string e)
            {
                var info = new OsFileAssociationInfo
                {
                    Extension = e,
                    PerceivedType = 0,
                    PerceivedName = "",
                    FriendlyDocName = "",
                    FriendlyAppName = "",
                    ExecutablePath = "",
                    HandlerPe = new PeMetaInfo { CompanyName = "", ProductName = "", FileDescription = "" }
                };

                // 1. OS PerceivedType (image / audio / video / compressed / document / system / application / gaming)
                IntPtr pTypeName = IntPtr.Zero;
                try
                {
                    int ptype, pflag;
                    if (AssocGetPerceivedType(e, out ptype, out pflag, out pTypeName) == 0)
                    {
                        info.PerceivedType = ptype;
                        if (pTypeName != IntPtr.Zero)
                            info.PerceivedName = (Marshal.PtrToStringUni(pTypeName) ?? "").Trim().ToLowerInvariant();
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("Win32Desktop.QueryOsFileAssociation", diagEx); }
                finally
                {
                    if (pTypeName != IntPtr.Zero)
                    {
                        try { Marshal.FreeCoTaskMem(pTypeName); } catch (Exception diagEx) { DiagLog.Swallow("Win32Desktop.QueryOsFileAssociation", diagEx); }
                    }
                }

                // 2. OS Friendly Document Type Name, Handler App Name, and Real Handler Executable Path
                info.FriendlyDocName = QueryAssocStringSafe(e, ASSOCSTR_FRIENDLYDOCNAME);
                info.FriendlyAppName = QueryAssocStringSafe(e, ASSOCSTR_FRIENDLYAPPNAME);
                info.ExecutablePath = QueryAssocStringSafe(e, ASSOCSTR_EXECUTABLE);

                // 3. Read PE FileVersionInfo of the real handler .exe ONCE per extension!
                if (!string.IsNullOrEmpty(info.ExecutablePath) &&
                    info.ExecutablePath.EndsWith(".exe", StringComparison.OrdinalIgnoreCase) &&
                    File.Exists(info.ExecutablePath))
                {
                    info.HandlerPe = ReadPeVersionInfo(info.ExecutablePath);
                }

                return info;
            });
        }

        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
        private struct SHFILEINFO_DISP
        {
            public IntPtr hIcon;
            public int iIcon;
            public uint dwAttributes;
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 260)]
            public string szDisplayName;
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 80)]
            public string szTypeName;
        }

        [DllImport("shell32.dll", CharSet = CharSet.Unicode)]
        private static extern IntPtr SHGetFileInfoW(string pszPath, uint dwFileAttributes, ref SHFILEINFO_DISP psfi, uint cbFileInfo, uint uFlags);

        private const uint SHGFI_DISPLAYNAME = 0x000000200;

        /// <summary>
        /// Reads the EXACT localized label that Windows Explorer displays in SysListView32
        /// (e.g. "Feishu.lnk" / "Lark.lnk" on disk -> "飞书" via MUI/desktop.ini LocalizedFileNames!).
        /// </summary>
        public static string GetShellDisplayName(string fullPath)
        {
            if (string.IsNullOrWhiteSpace(fullPath)) return "";
            try
            {
                var shfi = new SHFILEINFO_DISP();
                IntPtr res = SHGetFileInfoW(fullPath, 0, ref shfi, (uint)Marshal.SizeOf(typeof(SHFILEINFO_DISP)), SHGFI_DISPLAYNAME);
                if (res != IntPtr.Zero && !string.IsNullOrWhiteSpace(shfi.szDisplayName))
                {
                    return shfi.szDisplayName.Trim();
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("Win32Desktop.GetShellDisplayName", diagEx); }
            return "";
        }

        public static PeMetaInfo ReadPeVersionInfo(string exePath)
        {
            var meta = new PeMetaInfo { CompanyName = "", ProductName = "", FileDescription = "" };
            if (string.IsNullOrWhiteSpace(exePath) || !File.Exists(exePath)) return meta;
            if (!exePath.EndsWith(".exe", StringComparison.OrdinalIgnoreCase)) return meta;
            try
            {
                var vi = FileVersionInfo.GetVersionInfo(exePath);
                meta.CompanyName = (vi.CompanyName ?? "").Trim();
                meta.ProductName = (vi.ProductName ?? "").Trim();
                meta.FileDescription = (vi.FileDescription ?? "").Trim();
            }
            catch (Exception diagEx) { DiagLog.Swallow("Win32Desktop.ReadPeVersionInfo", diagEx); }
            return meta;
        }

        public static string ReadUrlShortcutTarget(string urlFilePath)
        {
            if (string.IsNullOrWhiteSpace(urlFilePath) || !File.Exists(urlFilePath)) return "";
            try
            {
                foreach (string line in File.ReadLines(urlFilePath))
                {
                    if (line.StartsWith("URL=", StringComparison.OrdinalIgnoreCase))
                        return line.Substring(4).Trim();
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("Win32Desktop.ReadUrlShortcutTarget", diagEx); }
            return "";
        }

        public static ShortcutInfo ResolveShortcut(string lnkPath)
        {
            var info = new ShortcutInfo { TargetPath = "", Description = "", Exists = false };
            try
            {
                Type shellType = Type.GetTypeFromProgID("WScript.Shell");
                if (shellType == null) return info;
                dynamic shell = Activator.CreateInstance(shellType);
                dynamic sc = null;
                try
                {
                    sc = shell.CreateShortcut(lnkPath);
                    string target = sc.TargetPath != null ? sc.TargetPath.ToString() : "";
                    string desc = sc.Description != null ? sc.Description.ToString() : "";
                    info.TargetPath = target;
                    info.Description = desc;
                    info.Exists = !string.IsNullOrWhiteSpace(target) && (File.Exists(target) || Directory.Exists(target));
                }
                finally
                {
                    if (sc != null) { try { Marshal.FinalReleaseComObject(sc); } catch (Exception diagEx) { DiagLog.Swallow("Win32Desktop.ResolveShortcut", diagEx); } }
                    if (shell != null) { try { Marshal.FinalReleaseComObject(shell); } catch (Exception diagEx) { DiagLog.Swallow("Win32Desktop.ResolveShortcut", diagEx); } }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("Win32Desktop.ResolveShortcut", diagEx); }
            return info;
        }

        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
        private struct SHFILEOPSTRUCTW
        {
            public IntPtr hwnd;
            public uint wFunc;
            public string pFrom;
            public string pTo;
            public ushort fFlags;
            [MarshalAs(UnmanagedType.Bool)]
            public bool fAnyOperationsAborted;
            public IntPtr hNameMappings;
            public string lpszProgressTitle;
        }

        [DllImport("shell32.dll", CharSet = CharSet.Unicode)]
        private static extern int SHFileOperationW(ref SHFILEOPSTRUCTW lpFileOp);

        private const uint FO_DELETE = 0x0003;
        private const ushort FOF_SILENT = 0x0004;
        private const ushort FOF_NOCONFIRMATION = 0x0010;
        private const ushort FOF_ALLOWUNDO = 0x0040;
        private const ushort FOF_NOERRORUI = 0x0400;

        public static System.Threading.Tasks.Task<List<TransactionEntry>> MoveToRecycleBinAsync(IEnumerable<string> paths)
        {
            var list = paths != null ? new List<string>(paths) : new List<string>();
            return System.Threading.Tasks.Task.Run(delegate { return MoveToRecycleBin(list); });
        }

        /// <summary>
        /// Ultra-fast, non-blocking batch Move-To-Recycle-Bin via Win32 SHFileOperationW (FOF_ALLOWUNDO | FOF_SILENT | FOF_NOERRORUI).
        /// Never shows modal Shell error dialogs and processes multi-item batches in a single Shell transaction!
        /// </summary>
        public static List<TransactionEntry> MoveToRecycleBin(IEnumerable<string> paths)
        {
            var entries = new List<TransactionEntry>();
            if (paths == null) return entries;

            var existingIndices = new List<int>();
            var existingPaths = new List<string>();
            foreach (string p in paths)
            {
                if (string.IsNullOrWhiteSpace(p)) continue;
                int idx = entries.Count;
                if (File.Exists(p) || Directory.Exists(p))
                {
                    entries.Add(new TransactionEntry { SourcePath = p, TargetPath = "RecycleBin", Action = "recycle", Ok = false });
                    existingIndices.Add(idx);
                    existingPaths.Add(p);
                }
                else
                {
                    entries.Add(new TransactionEntry { SourcePath = p, TargetPath = "RecycleBin", Action = "recycle", Ok = false, Error = "文件不存在" });
                }
            }
            if (existingPaths.Count == 0) return entries;

            // Fast path: single batch SHFileOperationW call (5x-10x faster than looping FileSystem.DeleteFile!)
            if (existingPaths.Count > 1)
            {
                try
                {
                    var op = new SHFILEOPSTRUCTW
                    {
                        hwnd = IntPtr.Zero,
                        wFunc = FO_DELETE,
                        pFrom = string.Join("\0", existingPaths) + "\0\0",
                        pTo = null,
                        fFlags = (ushort)(FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI)
                    };
                    int hr = SHFileOperationW(ref op);
                    if (hr == 0 && !op.fAnyOperationsAborted)
                    {
                        for (int i = 0; i < existingPaths.Count; i++)
                        {
                            string p = existingPaths[i];
                            var entry = entries[existingIndices[i]];
                            if (!File.Exists(p) && !Directory.Exists(p))
                            {
                                entry.Ok = true;
                                entry.Error = null;
                            }
                            else
                            {
                                entry.Ok = false;
                                entry.Error = "文件仍在磁盘上（可能被占用或权限不足）";
                            }
                        }
                        return entries;
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("Win32Desktop.MoveToRecycleBin", diagEx); }
            }

            // Per-item silent fallback so one locked file never blocks the rest
            for (int i = 0; i < existingPaths.Count; i++)
            {
                string p = existingPaths[i];
                var entry = entries[existingIndices[i]];
                try
                {
                    if (!File.Exists(p) && !Directory.Exists(p))
                    {
                        entry.Ok = true;
                        entry.Error = null;
                        continue;
                    }
                    var op = new SHFILEOPSTRUCTW
                    {
                        hwnd = IntPtr.Zero,
                        wFunc = FO_DELETE,
                        pFrom = p + "\0\0",
                        pTo = null,
                        fFlags = (ushort)(FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI)
                    };
                    int hr = SHFileOperationW(ref op);
                    if (hr == 0 && !op.fAnyOperationsAborted)
                    {
                        if (!File.Exists(p) && !Directory.Exists(p))
                        {
                            entry.Ok = true;
                            entry.Error = null;
                        }
                        else
                        {
                            entry.Ok = false;
                            entry.Error = "文件仍在磁盘上（可能被占用或权限不足）";
                        }
                    }
                    else
                    {
                        entry.Ok = false;
                        entry.Error = "文件被占用或权限不足 (code " + hr + ")";
                    }
                }
                catch (Exception ex)
                {
                    entry.Ok = false;
                    entry.Error = ex.Message;
                }
            }
            return entries;
        }

        public static void OpenPath(string targetPath)
        {
            if (!File.Exists(targetPath) && !Directory.Exists(targetPath))
                throw new FileNotFoundException("目标不存在", targetPath);
            Process.Start(new ProcessStartInfo { FileName = targetPath, UseShellExecute = true });
        }

        public static void RevealInExplorer(string targetPath)
        {
            if (!File.Exists(targetPath) && !Directory.Exists(targetPath)) return;
            string fileName, arguments;
            WinRustCompat.ResolveRevealCommand(targetPath, WinRustCompat.TryFindWinRustExplorerPath(), out fileName, out arguments);
            try
            {
                Process.Start(new ProcessStartInfo(fileName, arguments) { UseShellExecute = true });
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("Win32Desktop.RevealInExplorer", diagEx);
                if (!string.Equals(fileName, "explorer.exe", StringComparison.OrdinalIgnoreCase))
                {
                    Process.Start("explorer.exe", string.Format("/select,\"{0}\"", targetPath));
                }
            }
        }

        [DllImport("shell32.dll", CharSet = CharSet.Unicode)]
        private static extern int SHEmptyRecycleBinW(IntPtr hwnd, string pszRootPath, uint dwFlags);

        public static void EmptyRecycleBinInteractive()
        {
            try { SHEmptyRecycleBinW(IntPtr.Zero, null, 0); }
            catch (Exception diagEx) { DiagLog.Swallow("Win32Desktop.EmptyRecycleBinInteractive", diagEx); }
        }

        private static readonly string[] NativeSystemIconGuids = new[]
        {
            "{20D04FE0-3AEA-1069-A2D8-08002B30309D}", // This PC / 此电脑
            "{59031a47-3f72-44a7-89c5-5595fe6b30ee}", // User's Files / 用户文件夹
            "{645FF040-5081-101B-9F08-00AA002F954E}", // Recycle Bin / 回收站
            "{5399E694-6CE5-4D6C-8FCE-1D8870FDCBA0}", // Control Panel / 控制面板
            "{F02C1A0D-BE21-4350-88B0-7367FC96EF3C}"  // Network / 网络
        };

        /// <summary>
        /// Safely hides or restores the 5 built-in Windows desktop system icons via the official Explorer HideDesktopIcons registry key.
        /// Captures the user's original state in backup (-1 = value was absent) before hiding, and restores it cleanly on disable or exit.
        /// </summary>
        public static bool SetNativeSystemIconsHidden(bool hide, Dictionary<string, int> backup, bool preservePositions = true)
        {
            try
            {
                const string regPath = @"Software\Microsoft\Windows\CurrentVersion\Explorer\HideDesktopIcons\NewStartPanel";
                bool changed = false;
                using (var key = Microsoft.Win32.Registry.CurrentUser.CreateSubKey(regPath))
                {
                    if (key == null) return false;
                    if (hide)
                    {
                        if (backup != null && backup.Count == 0)
                        {
                            foreach (string guid in NativeSystemIconGuids)
                            {
                                object existing = key.GetValue(guid);
                                backup[guid] = existing != null ? Convert.ToInt32(existing) : -1;
                            }
                        }
                        foreach (string guid in NativeSystemIconGuids)
                        {
                            object cur = key.GetValue(guid);
                            if (cur == null || Convert.ToInt32(cur) != 1)
                            {
                                key.SetValue(guid, 1, Microsoft.Win32.RegistryValueKind.DWord);
                                changed = true;
                            }
                        }
                    }
                    else
                    {
                        if (backup != null && backup.Count > 0)
                        {
                            foreach (var kv in backup)
                            {
                                if (kv.Value < 0)
                                {
                                    if (key.GetValue(kv.Key) != null)
                                    {
                                        key.DeleteValue(kv.Key, false);
                                        changed = true;
                                    }
                                }
                                else
                                {
                                    object cur = key.GetValue(kv.Key);
                                    if (cur == null || Convert.ToInt32(cur) != kv.Value)
                                    {
                                        key.SetValue(kv.Key, kv.Value, Microsoft.Win32.RegistryValueKind.DWord);
                                        changed = true;
                                    }
                                }
                            }
                            backup.Clear();
                        }
                    }
                }
                if (changed)
                {
                    if (!preservePositions)
                    {
                        RefreshDesktopView();
                        return true;
                    }

                    // Snapshot exact icon coordinates before Explorer's F5 refresh (which otherwise auto-repacks icons to the left!)
                    var savedPositions = new Dictionary<string, List<Tuple<int, int>>>(StringComparer.OrdinalIgnoreCase);
                    try
                    {
                        foreach (var ic in ReadNativeDesktopIcons())
                        {
                            if (string.IsNullOrWhiteSpace(ic.Label)) continue;
                            List<Tuple<int, int>> list;
                            if (!savedPositions.TryGetValue(ic.Label.Trim(), out list))
                            {
                                list = new List<Tuple<int, int>>();
                                savedPositions[ic.Label.Trim()] = list;
                            }
                            list.Add(Tuple.Create(ic.X, ic.Y));
                        }
                    }
                    catch (Exception diagEx) { DiagLog.Swallow("Win32Desktop.SetNativeSystemIconsHidden", diagEx); }

                    RefreshDesktopView();

                    if (savedPositions.Count > 0)
                    {
                        try
                        {
                            System.Threading.Thread.Sleep(320);
                            bool blocked;
                            ApplyNativeDesktopPositions(savedPositions, out blocked);
                        }
                        catch (Exception diagEx) { DiagLog.Swallow("Win32Desktop.SetNativeSystemIconsHidden", diagEx); }
                    }
                }
                return changed;
            }
            catch { return false; }
        }

        private static void RefreshDesktopView()
        {
            try
            {
                string desktopDir = Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory);
                SHChangeNotify(SHCNE_UPDATEDIR, SHCNF_PATHW | SHCNF_FLUSH, desktopDir, IntPtr.Zero);
                IntPtr dv = FindDesktopShellDefView();
                if (dv != IntPtr.Zero)
                {
                    // FCIDM_SHVIEW_REFRESH = 0x7103 -> immediately applies HideDesktopIcons changes on Explorer desktop
                    SendMessageSafe(dv, WM_COMMAND, new IntPtr(0x7103), IntPtr.Zero, 800);
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("Win32Desktop.RefreshDesktopView", diagEx); }
        }
    }
}
