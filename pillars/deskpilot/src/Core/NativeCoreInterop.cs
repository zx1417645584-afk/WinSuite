using System;
using System.Buffers;
using System.Collections.Generic;
using System.IO;
using System.Runtime.InteropServices;

namespace DeskPilot
{
    /// <summary>
    /// .NET 8 source-generated [LibraryImport] bridge to DeskPilot.NativeCore.dll (C++20 static-CRT).
    /// Provides asynchronous Raw Input (WM_INPUT + RIDEV_INPUTSINK) mouse watcher thread + zero-allocation batched SysListView32 icon reader & hit-tester,
    /// with seamless fallback to managed Raw Input Win32 P/Invoke whenever the native DLL is absent.
    /// </summary>
    public static unsafe partial class NativeCoreInterop
    {
        private const string DllName = "DeskPilot.NativeCore.dll";
        private const uint ExpectedAbiMajor = 0x00010000u;

        [StructLayout(LayoutKind.Sequential, Pack = 4)]
        public struct DpNativeIconEntry
        {
            public int Index;
            public int X;
            public int Y;
            public ushort LabelChars;
            public ushort Reserved;
            public fixed char Label[260];
        }

        [UnmanagedFunctionPointer(CallingConvention.StdCall)]
        public delegate void MouseDoubleClickCallback(int screenX, int screenY);

        [UnmanagedFunctionPointer(CallingConvention.StdCall)]
        public delegate void MouseInputCallback();

        [UnmanagedFunctionPointer(CallingConvention.StdCall)]
        public delegate void SmtcChangedCallback();

        [StructLayout(LayoutKind.Sequential, Pack = 4)]
        private struct DpSmtcSnapshot
        {
            public int HasSession;
            public int IsPlaying;
            public ushort TitleChars;
            public ushort ArtistChars;
            public ushort SourceAppChars;
            public ushort Reserved;
            public fixed char Title[256];
            public fixed char Artist[256];
            public fixed char SourceApp[260];
        }

        [LibraryImport(DllName)]
        private static partial uint dp_core_get_version();

        [LibraryImport(DllName)]
        private static partial int dp_core_mouse_hook_start(IntPtr onDoubleClick, IntPtr onInputWake, int moveThrottleMs);

        [LibraryImport(DllName)]
        private static partial void dp_core_mouse_hook_set_notify_move(int enableMoveEvents);

        [LibraryImport(DllName)]
        private static partial void dp_core_mouse_hook_stop();

        [LibraryImport(DllName)]
        private static partial int dp_core_mouse_hook_is_active();

        [LibraryImport(DllName)]
        private static partial int dp_core_read_desktop_icons(IntPtr listViewHwnd, DpNativeIconEntry* outEntries, int maxEntries);

        [LibraryImport(DllName)]
        private static partial int dp_core_hittest_desktop_icon(IntPtr listViewHwnd, int clientX, int clientY);

        [LibraryImport(DllName)]
        private static partial int dp_core_smtc_is_available();

        [LibraryImport(DllName)]
        private static partial int dp_core_smtc_query_snapshot(DpSmtcSnapshot* outSnapshot);

        [LibraryImport(DllName)]
        private static partial int dp_core_smtc_start_watcher(IntPtr onChanged);

        [LibraryImport(DllName)]
        private static partial void dp_core_smtc_stop_watcher();

        [LibraryImport(DllName)]
        private static partial void dp_core_smtc_set_suspended(int suspended);

        [LibraryImport(DllName)]
        private static partial int dp_core_smtc_send_command(int command);

        [LibraryImport(DllName)]
        private static partial int dp_core_qjs_is_available();

        [LibraryImport(DllName)]
        private static partial IntPtr dp_core_qjs_create(uint maxMemoryBytes, uint maxStackBytes);

        [LibraryImport(DllName)]
        private static partial void dp_core_qjs_destroy(IntPtr sandboxHandle);

        [LibraryImport(DllName)]
        private static partial int dp_core_qjs_eval(
            IntPtr sandboxHandle,
            byte* codeUtf8,
            int codeLen,
            int timeoutMs,
            byte* outResultUtf8,
            int outCap,
            byte* outErrorUtf8,
            int errCap);

        [LibraryImport(DllName)]
        private static partial void dp_core_qjs_gc(IntPtr sandboxHandle);

        private static readonly Lazy<bool> _available = new Lazy<bool>(ProbeNativeCore);

        public static bool IsAvailable => _available.Value;

        public static uint AbiVersion => IsAvailable ? dp_core_get_version() : 0u;

        private static bool ProbeNativeCore()
        {
            try
            {
                string dllPath = Path.Combine(AppContext.BaseDirectory, DllName);
                if (!File.Exists(dllPath))
                {
                    // Also check current directory for dev/test scenarios
                    if (!File.Exists(DllName)) return false;
                }
                uint ver = dp_core_get_version();
                return (ver & 0xFFFF0000u) == ExpectedAbiMajor;
            }
            catch
            {
                return false;
            }
        }

        public static bool TryReadDesktopIcons(IntPtr listViewHwnd, out List<NativeIconInfo> icons)
        {
            icons = null;
            if (!IsAvailable || listViewHwnd == IntPtr.Zero) return false;

            const int MaxIcons = 1024;
            var buffer = ArrayPool<DpNativeIconEntry>.Shared.Rent(MaxIcons);
            try
            {
                int count;
                fixed (DpNativeIconEntry* pBuf = buffer)
                {
                    count = dp_core_read_desktop_icons(listViewHwnd, pBuf, MaxIcons);
                }

                if (count < 0) return false;
                if (count > MaxIcons) count = MaxIcons;

                var list = new List<NativeIconInfo>(count);
                for (int i = 0; i < count; i++)
                {
                    string label;
                    fixed (DpNativeIconEntry* pEntry = &buffer[i])
                    {
                        int len = Math.Min((int)pEntry->LabelChars, 259);
                        label = len > 0 ? new string(pEntry->Label, 0, len) : "";
                    }
                    if (!string.IsNullOrEmpty(label))
                    {
                        list.Add(new NativeIconInfo
                        {
                            Index = buffer[i].Index,
                            Label = label,
                            X = buffer[i].X,
                            Y = buffer[i].Y
                        });
                    }
                }
                icons = list;
                return true;
            }
            finally
            {
                ArrayPool<DpNativeIconEntry>.Shared.Return(buffer, clearArray: false);
            }
        }

        public static bool TryHitTestDesktopIcon(IntPtr listViewHwnd, int clientX, int clientY, out bool hitIcon)
        {
            hitIcon = false;
            if (!IsAvailable || listViewHwnd == IntPtr.Zero) return false;
            int idx = dp_core_hittest_desktop_icon(listViewHwnd, clientX, clientY);
            hitIcon = idx >= 0;
            return true;
        }

        public static bool TryStartMouseHook(MouseDoubleClickCallback onDoubleClick, MouseInputCallback onInputWake, int moveThrottleMs)
        {
            if (!IsAvailable) return false;
            IntPtr pDbl = onDoubleClick != null ? Marshal.GetFunctionPointerForDelegate(onDoubleClick) : IntPtr.Zero;
            IntPtr pWake = onInputWake != null ? Marshal.GetFunctionPointerForDelegate(onInputWake) : IntPtr.Zero;
            return dp_core_mouse_hook_start(pDbl, pWake, moveThrottleMs) != 0;
        }

        public static void SetMouseHookNotifyMove(bool enableMoveEvents)
        {
            if (!IsAvailable) return;
            dp_core_mouse_hook_set_notify_move(enableMoveEvents ? 1 : 0);
        }

        public static void StopMouseHook()
        {
            if (!IsAvailable) return;
            dp_core_mouse_hook_stop();
        }

        public static bool IsMouseHookActive()
        {
            return IsAvailable && dp_core_mouse_hook_is_active() != 0;
        }

        public static bool IsSmtcAvailable()
        {
            return IsAvailable && dp_core_smtc_is_available() != 0;
        }

        public static bool TryQuerySmtcSnapshot(out SystemMediaSnapshot snapshot)
        {
            snapshot = new SystemMediaSnapshot();
            if (!IsAvailable) return false;

            DpSmtcSnapshot raw = default;
            if (dp_core_smtc_query_snapshot(&raw) == 0)
                return false;

            snapshot.HasSession = raw.HasSession != 0;
            snapshot.IsPlaying = raw.IsPlaying != 0;
            if (snapshot.HasSession)
            {
                int tLen = Math.Min((int)raw.TitleChars, 255);
                int aLen = Math.Min((int)raw.ArtistChars, 255);
                int sLen = Math.Min((int)raw.SourceAppChars, 259);
                snapshot.Title = tLen > 0 ? new string(raw.Title, 0, tLen) : "";
                snapshot.Artist = aLen > 0 ? new string(raw.Artist, 0, aLen) : "";
                snapshot.SourceApp = sLen > 0 ? new string(raw.SourceApp, 0, sLen) : "";
            }
            return true;
        }

        public static bool TryStartSmtcWatcher(SmtcChangedCallback onChanged)
        {
            if (!IsAvailable) return false;
            IntPtr pCb = onChanged != null ? Marshal.GetFunctionPointerForDelegate(onChanged) : IntPtr.Zero;
            return dp_core_smtc_start_watcher(pCb) != 0;
        }

        public static void StopSmtcWatcher()
        {
            if (!IsAvailable) return;
            dp_core_smtc_stop_watcher();
        }

        public static void SetSmtcSuspended(bool suspended)
        {
            if (!IsAvailable) return;
            dp_core_smtc_set_suspended(suspended ? 1 : 0);
        }

        public static bool SendSmtcCommand(int command)
        {
            return IsAvailable && dp_core_smtc_send_command(command) != 0;
        }

        public static bool IsQuickJsAvailable()
        {
            try { return IsAvailable && dp_core_qjs_is_available() != 0; }
            catch { return false; }
        }

        public static IntPtr CreateQuickJsSandbox(uint maxMemoryBytes = 6u << 20, uint maxStackBytes = 512u << 10)
        {
            if (!IsQuickJsAvailable()) return IntPtr.Zero;
            return dp_core_qjs_create(maxMemoryBytes, maxStackBytes);
        }

        public static void DestroyQuickJsSandbox(IntPtr handle)
        {
            if (handle == IntPtr.Zero) return;
            try { dp_core_qjs_destroy(handle); }
            catch (Exception diagEx) { DiagLog.Swallow("NativeCoreInterop.DestroyQuickJsSandbox", diagEx); }
        }

        public static void RunQuickJsGc(IntPtr handle)
        {
            if (handle == IntPtr.Zero) return;
            try { dp_core_qjs_gc(handle); }
            catch (Exception diagEx) { DiagLog.Swallow("NativeCoreInterop.RunQuickJsGc", diagEx); }
        }

        public static bool TryEvalQuickJs(IntPtr handle, string script, int timeoutMs, out string resultJson, out string error)
        {
            resultJson = "";
            error = "";
            if (handle == IntPtr.Zero || string.IsNullOrEmpty(script))
            {
                error = "QuickJS sandbox handle invalid or empty script";
                return false;
            }
            const int OutCap = 128 * 1024;
            const int ErrCap = 4096;
            byte[] codeBytes = System.Text.Encoding.UTF8.GetBytes(script);
            byte[] outBuf = ArrayPool<byte>.Shared.Rent(OutCap);
            byte[] errBuf = ArrayPool<byte>.Shared.Rent(ErrCap);
            try
            {
                outBuf[0] = 0;
                errBuf[0] = 0;
                int ok;
                fixed (byte* pCode = codeBytes)
                fixed (byte* pOut = outBuf)
                fixed (byte* pErr = errBuf)
                {
                    ok = dp_core_qjs_eval(handle, pCode, codeBytes.Length, timeoutMs, pOut, OutCap, pErr, ErrCap);
                }
                if (ok != 0)
                {
                    int len = Array.IndexOf<byte>(outBuf, 0, 0, OutCap);
                    if (len < 0) len = OutCap;
                    resultJson = System.Text.Encoding.UTF8.GetString(outBuf, 0, len);
                    return true;
                }
                int errLen = Array.IndexOf<byte>(errBuf, 0, 0, ErrCap);
                if (errLen < 0) errLen = ErrCap;
                error = System.Text.Encoding.UTF8.GetString(errBuf, 0, errLen);
                return false;
            }
            finally
            {
                ArrayPool<byte>.Shared.Return(outBuf, clearArray: true);
                ArrayPool<byte>.Shared.Return(errBuf, clearArray: true);
            }
        }
    }
}
