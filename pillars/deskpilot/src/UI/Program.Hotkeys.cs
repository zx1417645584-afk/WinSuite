using System;
using System.Collections.Generic;
using System.Drawing;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Interop;
using System.Windows.Media.Imaging;
using Microsoft.Win32;


namespace DeskPilot
{
    public static partial class Program
    {
        private static void UnregisterTranslateHotkey()
        {
            try
            {
                if (_translateHotkeyRegistered && _events != null && _events.Handle != IntPtr.Zero)
                {
                    UnregisterHotKey(_events.Handle, HOTKEY_SCREENSHOT_TRANSLATE_ID);
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("Program.UnregisterTranslateHotkey", diagEx); }
            _translateHotkeyRegistered = false;
            _translateHotkeyError = "";
        }

        internal static bool TryParseTranslateHotkey(string hotkeySpec, out uint mods, out uint vk)
        {
            mods = 0;
            vk = 0;
            if (string.IsNullOrWhiteSpace(hotkeySpec)) return false;
            string[] parts = hotkeySpec.Split(new[] { '+' }, StringSplitOptions.RemoveEmptyEntries);
            for (int i = 0; i < parts.Length; i++)
            {
                string p = parts[i].Trim().ToUpperInvariant();
                if (p == "ALT") mods |= MOD_ALT;
                else if (p == "CTRL" || p == "CONTROL") mods |= MOD_CONTROL;
                else if (p == "SHIFT") mods |= MOD_SHIFT;
                else if (p.Length == 1 && p[0] >= 'A' && p[0] <= 'Z') vk = (uint)p[0];
                else if (p.Length == 1 && p[0] >= '0' && p[0] <= '9') vk = (uint)p[0];
                else if (p == "SPACE") vk = 0x20;
                else if (p == "TAB") vk = 0x09;
                else if (p == "F1") vk = 0x70;
                else if (p == "F2") vk = 0x71;
                else if (p == "F3") vk = 0x72;
                else if (p == "F4") vk = 0x73;
                else if (p == "F5") vk = 0x74;
                else if (p == "F6") vk = 0x75;
                else if (p == "F7") vk = 0x76;
                else if (p == "F8") vk = 0x77;
                else if (p == "F9") vk = 0x78;
                else if (p == "F10") vk = 0x79;
                else if (p == "F11") vk = 0x7A;
                else if (p == "F12") vk = 0x7B;
            }
            return vk != 0;
        }

        private static void SyncTranslateHotkey()
        {
            SyncTranslateHotkeyInternal(true);
        }

        private static void SyncTranslateHotkeyInternal(bool scheduleRetryOnConflict)
        {
            Interlocked.Increment(ref _hotkeyRetryVersion);
            UnregisterTranslateHotkey();
            if (_reallyExiting || _events == null || _events.Handle == IntPtr.Zero || _engine == null || _engine.Config == null)
                return;
            var tCfg = _engine.Config.Translate;
            if (tCfg == null || !tCfg.GlobalHotkeyEnabled || string.IsNullOrWhiteSpace(tCfg.ScreenshotHotkey))
                return;

            uint mods, vk;
            if (!TryParseTranslateHotkey(tCfg.ScreenshotHotkey, out mods, out vk))
            {
                _translateHotkeyError = "无效的快捷键格式：" + tCfg.ScreenshotHotkey;
                return;
            }

            try
            {
                bool ok = RegisterHotKey(_events.Handle, HOTKEY_SCREENSHOT_TRANSLATE_ID, mods | MOD_NOREPEAT, vk);
                int err = ok ? 0 : Marshal.GetLastWin32Error();
                if (!ok && err == 87)
                {
                    // Fallback without MOD_NOREPEAT on older/custom keyboard drivers
                    ok = RegisterHotKey(_events.Handle, HOTKEY_SCREENSHOT_TRANSLATE_ID, mods, vk);
                    err = ok ? 0 : Marshal.GetLastWin32Error();
                }
                _translateHotkeyRegistered = ok;
                if (ok)
                {
                    _translateHotkeyError = "";
                }
                else
                {
                    _translateHotkeyError = err == 1409
                        ? string.Format("快捷键 {0} 已被其他软件占用，请在设置中更换", tCfg.ScreenshotHotkey)
                        : string.Format("快捷键 {0} 注册失败 (错误码 {1})", tCfg.ScreenshotHotkey, err);
                    if (scheduleRetryOnConflict && err == 1409)
                    {
                        int myVer = Thread.VolatileRead(ref _hotkeyRetryVersion);
                        var retryBg = Task.Run(async delegate
                        {
                            int[] delays = new[] { 600, 1500, 3000 };
                            for (int i = 0; i < delays.Length; i++)
                            {
                                await Task.Delay(delays[i]).ConfigureAwait(false);
                                if (_reallyExiting || myVer != Thread.VolatileRead(ref _hotkeyRetryVersion) || _translateHotkeyRegistered)
                                    return;
                                if (Application.Current == null) return;
                                var tcs = new TaskCompletionSource<bool>();
                                var op = Application.Current.Dispatcher.BeginInvoke(new Action(delegate
                                {
                                    try
                                    {
                                        if (!_reallyExiting && myVer == Thread.VolatileRead(ref _hotkeyRetryVersion) && !_translateHotkeyRegistered)
                                        {
                                            SyncTranslateHotkeyInternal(false);
                                            if (_translateHotkeyRegistered && _mainWindow != null && _mainWindow.IsVisible)
                                                _mainWindow.RefreshTranslateTabIfActive();
                                            else if (_translateHotkeyRegistered && _mainWindow == null)
                                                NotifyConsoleChildIfRunning(new ConsoleIpcMessage { Command = ConsoleIpcCommand.RefreshTab, TabIndex = 8 });
                                        }
                                    }
                                    finally { tcs.TrySetResult(_translateHotkeyRegistered); }
                                }));
                                if (await tcs.Task.ConfigureAwait(false)) return;
                            }
                        });
                    }
                }
            }
            catch (Exception ex)
            {
                _translateHotkeyRegistered = false;
                _translateHotkeyError = "快捷键注册异常：" + ex.Message;
            }
        }

        private static void TriggerScreenshotTranslate(bool hideMainWindowFirst)
        {
            TriggerScreenshotTranslateAsync(hideMainWindowFirst).SafeFireAndForget("Program.TriggerScreenshotTranslate");
        }

        private static async Task TriggerScreenshotTranslateAsync(bool hideMainWindowFirst)
        {
            if (_reallyExiting || ScreenshotCaptureOverlayWindow.IsCapturing) return;

            bool hidMain = false;
            if (hideMainWindowFirst && _mainWindow != null && _mainWindow.IsVisible)
            {
                try
                {
                    _mainWindow.Hide();
                    hidMain = true;
                    await Task.Delay(170);
                }
                catch (Exception diagEx) { DiagLog.Swallow("Program.TriggerScreenshotTranslate", diagEx); }
            }

            if (_reallyExiting) return;

            ScreenshotCaptureOverlayWindow.BeginCapture(
                delegate(Bitmap cropBmp, System.Drawing.Rectangle screenRectPx, Bitmap fullScreenBmp, System.Drawing.Rectangle virtualScreenPx, BitmapSource fullScreenSource)
                {
                    if (_reallyExiting)
                    {
                        if (cropBmp != null) try { cropBmp.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("Program.TriggerScreenshotTranslate", diagEx); }
                        if (fullScreenBmp != null) try { fullScreenBmp.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("Program.TriggerScreenshotTranslate", diagEx); }
                        return;
                    }
                    // Close any existing unpinned overlay so screen stays tidy
                    for (int i = _translatePopups.Count - 1; i >= 0; i--)
                    {
                        var existing = _translatePopups[i];
                        if (!existing.IsPinned)
                        {
                            try { existing.Close(); } catch (Exception diagEx) { DiagLog.Swallow("Program.TriggerScreenshotTranslate", diagEx); }
                        }
                    }

                    var popup = new ScreenshotTranslatePopupWindow(
                        _engine,
                        cropBmp,
                        screenRectPx,
                        fullScreenBmp,
                        virtualScreenPx,
                        delegate { TriggerScreenshotTranslate(false); },
                        delegate(string orig, string trans)
                        {
                            ConsoleWindow().OpenTranslateWithText(orig ?? "", trans ?? "");
                        },
                        delegate(TranslateHistoryItem hist)
                        {
                            if (_mainWindow != null) _mainWindow.RecordTranslateHistory(hist);
                            else
                            {
                                MainWindow.AddTranslateHistoryStatic(hist);
                                NotifyConsoleChildIfRunning(new ConsoleIpcMessage
                                {
                                    Command = ConsoleIpcCommand.RecordTranslateHistory,
                                    PayloadJson = ConsoleHostIpc.SerializePayload(hist)
                                });
                            }
                        },
                        fullScreenSource);
                    popup.Closed += delegate
                    {
                        _translatePopups.Remove(popup);
                        ScheduleConsoleIdleCheckIfNeeded();
                    };
                    _translatePopups.Add(popup);
                    popup.Show();
                    popup.Activate();
                },
                delegate
                {
                    if (hidMain && !_reallyExiting && _mainWindow != null)
                    {
                        try { _mainWindow.OpenToTab(8); } catch (Exception diagEx) { DiagLog.Swallow("Program.TriggerScreenshotTranslate", diagEx); }
                    }
                    ScheduleConsoleIdleCheckIfNeeded();
                });
        }

        private static void UnregisterAuxiliaryHotkeys()
        {
            try
            {
                if (_radialHotkeyRegistered && _events != null && _events.Handle != IntPtr.Zero)
                    UnregisterHotKey(_events.Handle, HOTKEY_RADIAL_MENU_ID);
            }
            catch (Exception diagEx) { DiagLog.Swallow("Program.UnregisterAuxiliaryHotkeys", diagEx); }
            try
            {
                if (_dockHotkeyRegistered && _events != null && _events.Handle != IntPtr.Zero)
                    UnregisterHotKey(_events.Handle, HOTKEY_DOCK_SUMMON_ID);
            }
            catch (Exception diagEx) { DiagLog.Swallow("Program.UnregisterAuxiliaryHotkeys", diagEx); }
            try
            {
                if (_clipboardHotkeyRegistered && _events != null && _events.Handle != IntPtr.Zero)
                    UnregisterHotKey(_events.Handle, HOTKEY_CLIPBOARD_HISTORY_ID);
            }
            catch (Exception diagEx) { DiagLog.Swallow("Program.UnregisterAuxiliaryHotkeys", diagEx); }
            try
            {
                if (_quickSearchHotkeyRegistered && _events != null && _events.Handle != IntPtr.Zero)
                    UnregisterHotKey(_events.Handle, HOTKEY_QUICK_SEARCH_ID);
            }
            catch (Exception diagEx) { DiagLog.Swallow("Program.UnregisterAuxiliaryHotkeys", diagEx); }
            _radialHotkeyRegistered = false;
            _radialHotkeyError = "";
            _dockHotkeyRegistered = false;
            _clipboardHotkeyRegistered = false;
            _clipboardHotkeyError = "";
            _quickSearchHotkeyRegistered = false;
            _quickSearchHotkeyError = "";
        }

        private static void SyncAuxiliaryHotkeys()
        {
            UnregisterAuxiliaryHotkeys();
            if (_reallyExiting || _events == null || _events.Handle == IntPtr.Zero || _engine == null || _engine.Config == null)
                return;

            var rm = _engine.Config.RadialMenu;
            if (rm != null && rm.Enabled && !string.IsNullOrWhiteSpace(rm.Hotkey))
            {
                uint mods, vk;
                if (TryParseTranslateHotkey(rm.Hotkey, out mods, out vk))
                {
                    try
                    {
                        bool ok = RegisterHotKey(_events.Handle, HOTKEY_RADIAL_MENU_ID, mods | MOD_NOREPEAT, vk);
                        int err = ok ? 0 : Marshal.GetLastWin32Error();
                        if (!ok && err == 87)
                        {
                            ok = RegisterHotKey(_events.Handle, HOTKEY_RADIAL_MENU_ID, mods, vk);
                            err = ok ? 0 : Marshal.GetLastWin32Error();
                        }
                        _radialHotkeyRegistered = ok;
                        if (ok)
                        {
                            _radialHotkeyError = "";
                        }
                        else
                        {
                            // Never fall back to blocking WH_KEYBOARD_LL: surface conflict cleanly so user can choose Alt+W / F3.
                            _radialHotkeyError = err == 1409
                                ? string.Format("快捷键 {0} 已被系统或其他软件占用，请在设置中更换为 Alt+W 或 F3", rm.Hotkey)
                                : string.Format("快捷键 {0} 注册失败 (错误码 {1})，请切换为 Alt+W 或 F3", rm.Hotkey, err);
                        }
                    }
                    catch (Exception ex)
                    {
                        _radialHotkeyError = "热键注册异常：" + ex.Message;
                    }
                }
                else
                {
                    _radialHotkeyError = "无效的快捷键格式：" + rm.Hotkey;
                }
            }

            var dock = _engine.Config.Dock;
            if (dock != null && dock.Enabled && dock.SummonHotkeyEnabled && !string.IsNullOrWhiteSpace(dock.SummonHotkey))
            {
                uint mods, vk;
                if (TryParseTranslateHotkey(dock.SummonHotkey, out mods, out vk))
                {
                    try
                    {
                        bool ok = RegisterHotKey(_events.Handle, HOTKEY_DOCK_SUMMON_ID, mods | MOD_NOREPEAT, vk);
                        if (!ok) ok = RegisterHotKey(_events.Handle, HOTKEY_DOCK_SUMMON_ID, mods, vk);
                        _dockHotkeyRegistered = ok;
                    }
                    catch (Exception diagEx) { DiagLog.Swallow("Program.SyncAuxiliaryHotkeys", diagEx); }
                }
            }

            var cb = _engine.Config.ClipboardHistory;
            if (cb != null && cb.Enabled && !string.IsNullOrWhiteSpace(cb.Hotkey))
            {
                if (WinRustCompat.ShouldYieldClipboardHotkey(cb.Hotkey, WinRustCompat.IsClipboardXRunning()))
                {
                    _clipboardHotkeyRegistered = false;
                    _clipboardHotkeyError = "";
                }
                else
                {
                    uint mods, vk;
                    if (TryParseTranslateHotkey(cb.Hotkey, out mods, out vk))
                    {
                        try
                        {
                            bool ok = RegisterHotKey(_events.Handle, HOTKEY_CLIPBOARD_HISTORY_ID, mods | MOD_NOREPEAT, vk);
                            int err = ok ? 0 : Marshal.GetLastWin32Error();
                            if (!ok && err == 87)
                            {
                                ok = RegisterHotKey(_events.Handle, HOTKEY_CLIPBOARD_HISTORY_ID, mods, vk);
                                err = ok ? 0 : Marshal.GetLastWin32Error();
                            }
                            _clipboardHotkeyRegistered = ok;
                            _clipboardHotkeyError = ok ? "" : (err == 1409
                                ? string.Format("快捷键 {0} 已被占用，请在设置中更换", cb.Hotkey)
                                : string.Format("快捷键 {0} 注册失败 (错误码 {1})", cb.Hotkey, err));
                        }
                        catch (Exception ex) { _clipboardHotkeyError = "热键注册异常：" + ex.Message; }
                    }
                    else
                    {
                        _clipboardHotkeyError = "无效的快捷键格式：" + cb.Hotkey;
                    }
                }
            }

            var qs = _engine.Config.QuickSearch;
            if (qs != null && qs.Enabled && !string.IsNullOrWhiteSpace(qs.Hotkey))
            {
                uint mods, vk;
                if (TryParseTranslateHotkey(qs.Hotkey, out mods, out vk))
                {
                    try
                    {
                        bool ok = RegisterHotKey(_events.Handle, HOTKEY_QUICK_SEARCH_ID, mods | MOD_NOREPEAT, vk);
                        int err = ok ? 0 : Marshal.GetLastWin32Error();
                        if (!ok && err == 87)
                        {
                            ok = RegisterHotKey(_events.Handle, HOTKEY_QUICK_SEARCH_ID, mods, vk);
                            err = ok ? 0 : Marshal.GetLastWin32Error();
                        }
                        _quickSearchHotkeyRegistered = ok;
                        _quickSearchHotkeyError = ok ? "" : (err == 1409
                            ? string.Format("快捷键 {0} 已被占用，请在设置中更换", qs.Hotkey)
                            : string.Format("快捷键 {0} 注册失败 (错误码 {1})", qs.Hotkey, err));
                    }
                    catch (Exception ex) { _quickSearchHotkeyError = "热键注册异常：" + ex.Message; }
                }
                else
                {
                    _quickSearchHotkeyError = "无效的快捷键格式：" + qs.Hotkey;
                }
            }
        }

        private static void EnsureClipboardServiceInitialized()
        {
            if (_clipboardService == null)
                _clipboardService = new ClipboardHistoryService();
            var cb = (_engine != null && _engine.Config != null) ? _engine.Config.ClipboardHistory : null;
            string dataDir = _engine != null ? _engine.DataDir : null;
            _clipboardService.Configure(cb, dataDir);
        }

        private static void SyncClipboardListener()
        {
            if (_reallyExiting || _events == null || _events.Handle == IntPtr.Zero || _engine == null || _engine.Config == null)
                return;

            var cb = _engine.Config.ClipboardHistory;
            bool enabled = cb != null && cb.Enabled;
            bool clipboardXActive = WinRustCompat.IsClipboardXRunning();
            if (WinRustCompat.ShouldSuspendBuiltInClipboardCapture(enabled, clipboardXActive))
            {
                StopClipboardListener();
                if (_clipboardService != null)
                    _clipboardService.ClearThumbnailCache();
                return;
            }

            EnsureClipboardServiceInitialized();
            if (!_clipboardListenerActive)
            {
                try { _clipboardListenerActive = AddClipboardFormatListener(_events.Handle); }
                catch (Exception diagEx) { DiagLog.Swallow("Program.SyncClipboardListener", diagEx); }
            }
        }

        private static void StopClipboardListener()
        {
            if (_clipboardListenerActive && _events != null && _events.Handle != IntPtr.Zero)
            {
                try { RemoveClipboardFormatListener(_events.Handle); }
                catch (Exception diagEx) { DiagLog.Swallow("Program.StopClipboardListener", diagEx); }
            }
            _clipboardListenerActive = false;
        }

        internal static void ClearClipboardHistory(bool clearAll)
        {
            if (_clipboardService == null) EnsureClipboardServiceInitialized();
            if (clearAll) _clipboardService.ClearAll();
            else _clipboardService.ClearUnpinned();
        }

        internal static void TriggerClipboardHistoryNow()
        {
            if (_reallyExiting) return;
            // Dual-mode ClipboardX compatibility: when ClipboardX is active, hand off summon triggers cleanly to ClipboardX.
            // Built-in clipboard popup is now hosted exclusively by deskpilot-host.
            WinRustCompat.TrySummonClipboardX();
        }

        internal static void TriggerQuickSearchNow()
        {
            // Retired legacy WPF popup — hosted exclusively by deskpilot-host.
        }

        internal static void TriggerLaunchpadNow()
        {
            // Retired legacy WPF popup — hosted exclusively by deskpilot-host.
        }

        internal static void TriggerControlCenterNow(double anchorRightDip, double anchorTopDip)
        {
            // Retired legacy WPF popup — hosted exclusively by deskpilot-host.
        }

        internal static void TriggerRadialMenuNow()
        {
            // Retired legacy WPF popup — hosted exclusively by deskpilot-host.
        }
    }
}
