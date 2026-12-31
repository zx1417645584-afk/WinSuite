using System;
using System.Diagnostics;
using System.IO;
using System.Reflection;
using System.Runtime.InteropServices;

namespace DeskPilot
{
    /// <summary>
    /// Launches user applications, shortcuts, folders and shell URIs detached from DeskPilot's own
    /// process tree (re-parented to the Windows shell / explorer.exe or rs-shell.exe):
    /// 1) Zero resident overhead (invoked strictly on click, zero background threads/timers).
    /// 2) Apps launched from Dock / TopSystemBar / Launchpad / QuickSearch no longer appear under
    ///    DeskPilot's process group in Task Manager, nor inherit DeskPilot handles or suffer when
    ///    DeskPilot restarts/updates.
    /// 3) Three-tier launch pipeline:
    ///    - Direct .exe: Win32 CreateProcessW + PROC_THREAD_ATTRIBUTE_PARENT_PROCESS (<0.5 ms, works
    ///      both with Explorer and pure WinRust rs-shell).
    ///    - Shortcuts (.lnk), folders, shell:/ms-settings: URIs, or elevated .exe: out-of-process
    ///      Explorer COM IShellDispatch2.ShellExecute (runs inside explorer.exe).
    ///    - Universal fallback: standard Process.Start(UseShellExecute = true) so launch never breaks.
    /// </summary>
    public static class DetachedProcessLauncher
    {
        private const uint PROCESS_CREATE_PROCESS = 0x0080;
        private const uint EXTENDED_STARTUPINFO_PRESENT = 0x00080000;
        private const uint CREATE_UNICODE_ENVIRONMENT = 0x00000400;
        private const uint CREATE_NEW_PROCESS_GROUP = 0x00000200;
        private const uint STARTF_USESHOWWINDOW = 0x00000001;
        private const short SW_SHOWNORMAL = 1;
        private static readonly IntPtr PROC_THREAD_ATTRIBUTE_PARENT_PROCESS = new IntPtr(0x00020000);

        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
        private struct STARTUPINFOW
        {
            public int cb;
            public string lpReserved;
            public string lpDesktop;
            public string lpTitle;
            public int dwX;
            public int dwY;
            public int dwXSize;
            public int dwYSize;
            public int dwXCountChars;
            public int dwYCountChars;
            public int dwFillAttribute;
            public uint dwFlags;
            public short wShowWindow;
            public short cbReserved2;
            public IntPtr lpReserved2;
            public IntPtr hStdInput;
            public IntPtr hStdOutput;
            public IntPtr hStdError;
        }

        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
        private struct STARTUPINFOEXW
        {
            public STARTUPINFOW StartupInfo;
            public IntPtr lpAttributeList;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct PROCESS_INFORMATION
        {
            public IntPtr hProcess;
            public IntPtr hThread;
            public uint dwProcessId;
            public uint dwThreadId;
        }

        [DllImport("user32.dll")]
        private static extern IntPtr GetShellWindow();

        [DllImport("user32.dll")]
        private static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern IntPtr OpenProcess(uint dwDesiredAccess, [MarshalAs(UnmanagedType.Bool)] bool bInheritHandle, uint dwProcessId);

        [DllImport("kernel32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static extern bool CloseHandle(IntPtr hObject);

        [DllImport("kernel32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static extern bool InitializeProcThreadAttributeList(
            IntPtr lpAttributeList,
            int dwAttributeCount,
            uint dwFlags,
            ref IntPtr lpSize);

        [DllImport("kernel32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static extern bool UpdateProcThreadAttribute(
            IntPtr lpAttributeList,
            uint dwFlags,
            IntPtr attribute,
            IntPtr lpValue,
            IntPtr cbSize,
            IntPtr lpPreviousValue,
            IntPtr lpReturnSize);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern void DeleteProcThreadAttributeList(IntPtr lpAttributeList);

        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static extern bool CreateProcessW(
            string lpApplicationName,
            char[] lpCommandLine,
            IntPtr lpProcessAttributes,
            IntPtr lpThreadAttributes,
            [MarshalAs(UnmanagedType.Bool)] bool bInheritHandles,
            uint dwCreationFlags,
            IntPtr lpEnvironment,
            string lpCurrentDirectory,
            ref STARTUPINFOEXW lpStartupInfo,
            out PROCESS_INFORMATION lpProcessInformation);

        // Minimal COM interfaces for out-of-process Explorer IShellDispatch2.ShellExecute
        private static readonly Guid CLSID_ShellWindows = new Guid("9BA05972-F6A8-11CF-A442-00A0C90A8F39");
        private static readonly Guid SID_STopLevelBrowser = new Guid("4C96BE40-915C-11CF-99D3-00AA004AE837");
        private static readonly Guid IID_IShellBrowser = new Guid("000214E2-0000-0000-C000-000000000046");
        private static readonly Guid IID_IDispatch = new Guid("00020400-0000-0000-C000-000000000046");
        private const int SWC_DESKTOP = 8;
        private const int SWFO_NEEDDISPATCH = 1;
        private const uint SVGIO_BACKGROUND = 0;

        [ComImport]
        [Guid("6D5140C1-7436-11CE-8034-00AA006009FA")]
        [InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        private interface IServiceProviderCom
        {
            [PreserveSig]
            int QueryService(ref Guid guidService, ref Guid riid, [MarshalAs(UnmanagedType.Interface)] out object ppvObject);
        }

        [ComImport]
        [Guid("000214E2-0000-0000-C000-000000000046")]
        [InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        private interface IShellBrowserCom
        {
            // IOleWindow
            [PreserveSig] int GetWindow(out IntPtr phwnd);
            [PreserveSig] int ContextSensitiveHelp(int fEnterMode);
            // IShellBrowser
            [PreserveSig] int InsertMenusSB(IntPtr hmenuShared, IntPtr lpMenuWidths);
            [PreserveSig] int SetMenuSB(IntPtr hmenuShared, IntPtr holemenuRes, IntPtr hwndActiveObject);
            [PreserveSig] int RemoveMenusSB(IntPtr hmenuShared);
            [PreserveSig] int SetStatusTextSB([MarshalAs(UnmanagedType.LPWStr)] string pszStatusText);
            [PreserveSig] int EnableModelessSB(int fEnable);
            [PreserveSig] int TranslateAcceleratorSB(IntPtr pmsg, ushort wID);
            [PreserveSig] int BrowseObject(IntPtr pidl, uint wFlags);
            [PreserveSig] int GetViewStateStream(uint grfMode, out IntPtr ppStrm);
            [PreserveSig] int GetControlWindow(uint id, out IntPtr lphwnd);
            [PreserveSig] int SendControlMsg(uint id, uint uMsg, IntPtr wParam, IntPtr lParam, out IntPtr pret);
            [PreserveSig] int QueryActiveShellView([MarshalAs(UnmanagedType.Interface)] out IShellViewCom ppshv);
        }

        [ComImport]
        [Guid("000214E3-0000-0000-C000-000000000046")]
        [InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        private interface IShellViewCom
        {
            // IOleWindow
            [PreserveSig] int GetWindow(out IntPtr phwnd);
            [PreserveSig] int ContextSensitiveHelp(int fEnterMode);
            // IShellView
            [PreserveSig] int TranslateAccelerator(IntPtr pmsg);
            [PreserveSig] int EnableModeless(int fEnable);
            [PreserveSig] int UIActivate(uint uState);
            [PreserveSig] int Refresh();
            [PreserveSig] int CreateViewWindow(IntPtr psvPrevious, IntPtr pfs, IntPtr psb, IntPtr prcView, out IntPtr phWnd);
            [PreserveSig] int DestroyViewWindow();
            [PreserveSig] int GetCurrentInfo(IntPtr pfs);
            [PreserveSig] int AddPropertySheetPages(uint dwReserved, IntPtr pfn, IntPtr lparam);
            [PreserveSig] int SaveViewState();
            [PreserveSig] int SelectItem(IntPtr pidlItem, uint uFlags);
            [PreserveSig] int GetItemObject(uint uItem, ref Guid riid, [MarshalAs(UnmanagedType.Interface)] out object ppv);
        }

        /// <summary>
        /// Builds a safely quoted Windows command line for CreateProcessW.
        /// </summary>
        public static string BuildCommandLine(string executablePath, string arguments)
        {
            string cleanExe = (executablePath ?? "").Trim().Trim('"');
            string quoted = "\"" + cleanExe + "\"";
            if (string.IsNullOrWhiteSpace(arguments))
                return quoted;
            return quoted + " " + arguments.Trim();
        }

        /// <summary>
        /// Determines whether a target string points directly to an existing local .exe binary.
        /// </summary>
        public static bool IsDirectExecutablePath(string target)
        {
            if (string.IsNullOrWhiteSpace(target)) return false;
            string clean = target.Trim().Trim('"');
            return clean.EndsWith(".exe", StringComparison.OrdinalIgnoreCase) && File.Exists(clean);
        }

        /// <summary>
        /// Resolves a suitable shell parent process PID (Explorer desktop shell first, then running
        /// explorer.exe or WinRust rs-shell.exe). Never returns DeskPilot's own PID.
        /// </summary>
        public static uint TryFindShellParentPid()
        {
            uint selfPid = (uint)Environment.ProcessId;
            try
            {
                IntPtr shellWnd = GetShellWindow();
                if (shellWnd != IntPtr.Zero)
                {
                    uint shellPid;
                    GetWindowThreadProcessId(shellWnd, out shellPid);
                    if (shellPid != 0 && shellPid != selfPid)
                        return shellPid;
                }
            }
            catch (Exception ex)
            {
                DiagLog.Swallow("DetachedProcessLauncher.GetShellWindow", ex);
            }

            foreach (string name in new[] { "explorer", "rs-shell" })
            {
                try
                {
                    var procs = Process.GetProcessesByName(name);
                    try
                    {
                        for (int i = 0; i < procs.Length; i++)
                        {
                            uint pid = (uint)procs[i].Id;
                            if (pid != 0 && pid != selfPid)
                                return pid;
                        }
                    }
                    finally
                    {
                        for (int i = 0; i < procs.Length; i++)
                        {
                            try { procs[i].Dispose(); }
                            catch (Exception diagEx) { DiagLog.Swallow("DetachedProcessLauncher.DisposeProcess", diagEx); }
                        }
                    }
                }
                catch (Exception diagEx)
                {
                    DiagLog.Swallow("DetachedProcessLauncher.FindShellProcess", diagEx);
                }
            }
            return 0;
        }

        /// <summary>
        /// Launches a direct .exe via CreateProcessW with PROC_THREAD_ATTRIBUTE_PARENT_PROCESS set
        /// to the shell PID so it never attaches to DeskPilot's process tree.
        /// Returns the spawned PID on success, or 0 if unable (e.g., UAC elevation required).
        /// </summary>
        public static uint TryLaunchExecutableDetached(string exePath, string arguments = null, string workingDirectory = null, short showWindow = SW_SHOWNORMAL)
        {
            if (!IsDirectExecutablePath(exePath)) return 0;
            uint parentPid = TryFindShellParentPid();
            if (parentPid == 0) return 0;

            string cleanExe = exePath.Trim().Trim('"');
            string workDir = !string.IsNullOrWhiteSpace(workingDirectory) && Directory.Exists(workingDirectory)
                ? workingDirectory
                : Path.GetDirectoryName(cleanExe);

            IntPtr hParent = IntPtr.Zero;
            IntPtr attrList = IntPtr.Zero;
            IntPtr parentHandleMem = IntPtr.Zero;
            bool attrInitialized = false;

            try
            {
                hParent = OpenProcess(PROCESS_CREATE_PROCESS, false, parentPid);
                if (hParent == IntPtr.Zero)
                    return 0;

                IntPtr attrSize = IntPtr.Zero;
                InitializeProcThreadAttributeList(IntPtr.Zero, 1, 0, ref attrSize);
                if (attrSize == IntPtr.Zero)
                    return 0;

                attrList = Marshal.AllocHGlobal(attrSize);
                if (!InitializeProcThreadAttributeList(attrList, 1, 0, ref attrSize))
                    return 0;
                attrInitialized = true;

                parentHandleMem = Marshal.AllocHGlobal(IntPtr.Size);
                Marshal.WriteIntPtr(parentHandleMem, hParent);

                if (!UpdateProcThreadAttribute(
                    attrList,
                    0,
                    PROC_THREAD_ATTRIBUTE_PARENT_PROCESS,
                    parentHandleMem,
                    new IntPtr(IntPtr.Size),
                    IntPtr.Zero,
                    IntPtr.Zero))
                {
                    return 0;
                }

                var si = new STARTUPINFOEXW();
                si.StartupInfo.cb = Marshal.SizeOf<STARTUPINFOEXW>();
                si.StartupInfo.dwFlags = STARTF_USESHOWWINDOW;
                si.StartupInfo.wShowWindow = showWindow;
                si.lpAttributeList = attrList;

                string cmdLine = BuildCommandLine(cleanExe, arguments);
                char[] cmdBuf = (cmdLine + "\0").ToCharArray();

                PROCESS_INFORMATION pi;
                uint flags = EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | CREATE_NEW_PROCESS_GROUP;
                bool ok = CreateProcessW(
                    cleanExe,
                    cmdBuf,
                    IntPtr.Zero,
                    IntPtr.Zero,
                    false,
                    flags,
                    IntPtr.Zero,
                    workDir,
                    ref si,
                    out pi);

                if (!ok)
                    return 0;

                uint spawnedPid = pi.dwProcessId;
                if (pi.hThread != IntPtr.Zero) CloseHandle(pi.hThread);
                if (pi.hProcess != IntPtr.Zero) CloseHandle(pi.hProcess);
                return spawnedPid;
            }
            catch (Exception ex)
            {
                DiagLog.Swallow("DetachedProcessLauncher.TryLaunchExecutableDetached", ex);
                return 0;
            }
            finally
            {
                if (attrInitialized && attrList != IntPtr.Zero)
                {
                    try { DeleteProcThreadAttributeList(attrList); }
                    catch (Exception diagEx) { DiagLog.Swallow("DetachedProcessLauncher.DeleteProcThreadAttributeList", diagEx); }
                }
                if (parentHandleMem != IntPtr.Zero) Marshal.FreeHGlobal(parentHandleMem);
                if (attrList != IntPtr.Zero) Marshal.FreeHGlobal(attrList);
                if (hParent != IntPtr.Zero) CloseHandle(hParent);
            }
        }

        /// <summary>
        /// Resolves Explorer's out-of-process desktop IShellDispatch2 object via ShellWindows COM.
        /// Caller must release the returned COM object via Marshal.FinalReleaseComObject / ReleaseComObject.
        /// </summary>
        internal static bool TryResolveExplorerShellDispatch(out object shellDispatch)
        {
            shellDispatch = null;
            object shellWindows = null;
            object desktopDisp = null;
            object browserObj = null;
            IShellViewCom shellView = null;
            object folderViewDisp = null;

            try
            {
                Type swType = Type.GetTypeFromCLSID(CLSID_ShellWindows);
                if (swType == null) return false;
                shellWindows = Activator.CreateInstance(swType);
                if (shellWindows == null) return false;

                object[] findArgs = new object[] { Type.Missing, Type.Missing, SWC_DESKTOP, 0, SWFO_NEEDDISPATCH };
                var mods = new ParameterModifier[] { new ParameterModifier(5) };
                mods[0][3] = true; // out hwnd
                desktopDisp = swType.InvokeMember(
                    "FindWindowSW",
                    BindingFlags.InvokeMethod,
                    null,
                    shellWindows,
                    findArgs,
                    mods,
                    null,
                    null);
                if (desktopDisp == null) return false;

                var sp = desktopDisp as IServiceProviderCom;
                if (sp == null) return false;

                Guid sid = SID_STopLevelBrowser;
                Guid iidBrowser = IID_IShellBrowser;
                if (sp.QueryService(ref sid, ref iidBrowser, out browserObj) != 0 || browserObj == null)
                    return false;

                var browser = browserObj as IShellBrowserCom;
                if (browser == null) return false;

                if (browser.QueryActiveShellView(out shellView) != 0 || shellView == null)
                    return false;

                Guid iidDisp = IID_IDispatch;
                if (shellView.GetItemObject(SVGIO_BACKGROUND, ref iidDisp, out folderViewDisp) != 0 || folderViewDisp == null)
                    return false;

                shellDispatch = folderViewDisp.GetType().InvokeMember(
                    "Application",
                    BindingFlags.GetProperty,
                    null,
                    folderViewDisp,
                    null);
                return shellDispatch != null;
            }
            catch (Exception ex)
            {
                DiagLog.Swallow("DetachedProcessLauncher.TryResolveExplorerShellDispatch", ex);
                return false;
            }
            finally
            {
                ReleaseComQuietly(folderViewDisp);
                ReleaseComQuietly(shellView);
                ReleaseComQuietly(browserObj);
                ReleaseComQuietly(desktopDisp);
                ReleaseComQuietly(shellWindows);
            }
        }

        /// <summary>
        /// Executes any file, shortcut (.lnk), folder, or URI out-of-process inside explorer.exe via
        /// IShellDispatch2.ShellExecute so the spawned app is parented to Explorer instead of DeskPilot.
        /// </summary>
        public static bool TryLaunchViaExplorerShell(string target, string arguments = null, string workingDirectory = null)
        {
            if (string.IsNullOrWhiteSpace(target)) return false;

            object shellDispatch = null;
            try
            {
                if (!TryResolveExplorerShellDispatch(out shellDispatch) || shellDispatch == null)
                    return false;

                string cleanTarget = target.Trim();
                string unquoted = cleanTarget.Trim('"');
                string workDir = !string.IsNullOrWhiteSpace(workingDirectory) && Directory.Exists(workingDirectory)
                    ? workingDirectory.Trim()
                    : "";
                if (string.IsNullOrEmpty(workDir) && IsDirectExecutablePath(unquoted))
                {
                    workDir = Path.GetDirectoryName(unquoted) ?? "";
                }

                shellDispatch.GetType().InvokeMember(
                    "ShellExecute",
                    BindingFlags.InvokeMethod,
                    null,
                    shellDispatch,
                    new object[] { unquoted, arguments ?? "", workDir, "", (int)SW_SHOWNORMAL });
                return true;
            }
            catch (Exception ex)
            {
                DiagLog.Swallow("DetachedProcessLauncher.TryLaunchViaExplorerShell", ex);
                return false;
            }
            finally
            {
                ReleaseComQuietly(shellDispatch);
            }
        }

        /// <summary>
        /// Launches any target (executable, .lnk shortcut, folder, shell: / ms-settings: URI, document)
        /// detached from DeskPilot's process tree via out-of-process Explorer Shell COM (Tier 1) without
        /// PPID spoofing, falling back cleanly to Process.Start(UseShellExecute=true) (Tier 2).
        /// </summary>
        public static void Launch(string target, string arguments = null, string workingDirectory = null)
        {
            if (string.IsNullOrWhiteSpace(target)) return;

            // Tier 1: Out-of-process Explorer COM IShellDispatch2.ShellExecute
            // (handles .lnk shortcuts, direct .exe, folders, documents, and shell:/ms-settings: URIs
            // natively under explorer.exe without PPID spoofing).
            if (TryLaunchViaExplorerShell(target, arguments, workingDirectory))
                return;

            // Tier 2: Universal fallback (guarantees launch never fails even without Explorer desktop shell).
            string unquoted = target.Trim().Trim('"');
            var psi = new ProcessStartInfo(unquoted) { UseShellExecute = true };
            if (!string.IsNullOrEmpty(arguments))
                psi.Arguments = arguments;
            if (!string.IsNullOrWhiteSpace(workingDirectory) && Directory.Exists(workingDirectory))
                psi.WorkingDirectory = workingDirectory.Trim();
            else if (IsDirectExecutablePath(unquoted))
                psi.WorkingDirectory = Path.GetDirectoryName(unquoted) ?? "";
            Process.Start(psi);
        }

        private static void ReleaseComQuietly(object obj)
        {
            if (obj == null) return;
            try
            {
                if (Marshal.IsComObject(obj))
                    Marshal.ReleaseComObject(obj);
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("DetachedProcessLauncher.ReleaseComQuietly", diagEx);
            }
        }
    }
}
