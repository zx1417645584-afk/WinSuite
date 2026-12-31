using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Interop;
using Microsoft.Win32;


namespace DeskPilot
{
    public static partial class Program
    {
        private static int zoneRefreshPending;
        private static void SyncDesktopZoneFrames()
        {
            if (_reallyExiting || Application.Current == null) return;
            if (Interlocked.Exchange(ref zoneRefreshPending, 1) != 0) return;
            Application.Current.Dispatcher.BeginInvoke(new Action(delegate
            {
                Interlocked.Exchange(ref zoneRefreshPending, 0);
                if (_reallyExiting) return;
                if (!_engine.Config.ShowDesktopZoneFrames)
                {
                    CloseAllZoneFrames();
                    return;
                }
                if (_quickHideService != null && _quickHideService.IsHiddenByPolicy)
                {
                    // Keep warm ZoneFrame HWNDs hidden instead of tearing them down so double-click restore is instant (<2ms)!
                    for (int i = 0; i < _zoneFrames.Count; i++)
                        _zoneFrames[i].SetQuickHidden(true, false);
                    return;
                }
                if (!Win32Desktop.AreDesktopIconsVisible())
                {
                    for (int i = 0; i < _zoneFrames.Count; i++)
                        _zoneFrames[i].SetQuickHidden(true, false);
                    return;
                }

                var metrics = Win32Desktop.GetRealDesktopMetrics();
                var rects = _engine.ComputeZonePixelRects(metrics);
                var zones = _engine.GetZonesSnapshot();
                var snap = _engine.LatestSnapshot;

                var validIds = new HashSet<string>(zones.Select(z => z.Id));
                for (int i = _zoneFrames.Count - 1; i >= 0; i--)
                {
                    if (!validIds.Contains(_zoneFrames[i].ZoneId))
                    {
                        try { _zoneFrames[i].Close(); } catch (Exception diagEx) { DiagLog.Swallow("Program.SyncDesktopZoneFrames", diagEx); }
                        _zoneFrames.RemoveAt(i);
                    }
                }

                foreach (var z in zones)
                {
                    ZonePixelRect zr;
                    if (!rects.TryGetValue(z.Id, out zr)) continue;
                    int cnt = snap != null
                        ? snap.Items.Count(it => it.ZoneId == z.Id)
                        : 0;
                    var existing = _zoneFrames.FirstOrDefault(w => w.ZoneId == z.Id);
                    // When the top-center native mini-icon capsule is active and hides native system icons,
                    // don't draw an empty "系统原生" frame underneath the capsule.
                    bool hideEmptySystemFrame = string.Equals(z.Id, "system", StringComparison.OrdinalIgnoreCase)
                        && _engine.Config.TopSystemBar != null
                        && _engine.Config.TopSystemBar.Enabled
                        && _engine.Config.TopSystemBar.HideNativeSystemIcons
                        && cnt == 0;
                    if (hideEmptySystemFrame)
                    {
                        if (existing != null)
                        {
                            try { existing.Close(); } catch (Exception diagEx) { DiagLog.Swallow("Program.SyncDesktopZoneFrames", diagEx); }
                            _zoneFrames.Remove(existing);
                        }
                        continue;
                    }
                    string style = string.IsNullOrEmpty(_engine.Config.ZoneFrameStyle) ? "liquid" : _engine.Config.ZoneFrameStyle;
                    if (existing != null)
                    {
                        existing.UpdateVisual(z, zr, metrics, cnt, style);
                        existing.ShowWithHandle();
                    }
                    else
                    {
                        var frame = new ZoneFrameWindow(
                            z,
                            zr,
                            metrics,
                            cnt,
                            style,
                            null,
                            delegate(string zid)
                            {
                                var dragBg = Task.Run(async delegate
                                {
                                    try
                                    {
                                        _engine.SaveConfig();
                                        if (_engine.LatestSnapshot == null)
                                            await _engine.ScanAsync(false).ConfigureAwait(false);
                                        _engine.ApplySingleZoneIconsLive(zid);
                                    }
                                    catch (Exception diagEx) { DiagLog.Swallow("Program.SyncDesktopZoneFrames", diagEx); }
                                    SyncDesktopZoneFrames();
                                    if (Application.Current != null)
                                    {
                                        var dragUiOp = Application.Current.Dispatcher.BeginInvoke(new Action(delegate
                                        {
                                            if (_mainWindow != null && _mainWindow.IsVisible)
                                                _mainWindow.RefreshZoneTabIfActive();
                                            else if (_mainWindow == null)
                                                NotifyConsoleChildIfRunning(new ConsoleIpcMessage { Command = ConsoleIpcCommand.RefreshTab, TabIndex = 0 });
                                        }));
                                    }
                                });
                            });
                        _zoneFrames.Add(frame);
                        frame.ShowWithHandle();
                    }
                }

                // Ensure freshly updated/created frames maintain correct desktop Z-order (especially after Explorer restart!)
                if (_zoneFrames.Count > 0)
                {
                    _overlaySyncHandles.Clear();
                    for (int zi = 0; zi < _zoneFrames.Count; zi++)
                        _zoneFrames[zi].CollectOverlayHandles(_overlaySyncHandles);
                    if (_topSystemBar != null) _topSystemBar.CheckFullscreen(_overlaySyncHandles);
                    if (_dockWindow != null) _dockWindow.CheckFullscreen(_overlaySyncHandles);
                    Win32Desktop.SyncDesktopOverlaysZOrder(_overlaySyncHandles);
                }
            }));
        }

        private static void CloseAllZoneFrames()
        {
            foreach (var f in _zoneFrames)
            {
                try { f.Close(); } catch (Exception diagEx) { DiagLog.Swallow("Program.CloseAllZoneFrames", diagEx); }
            }
            _zoneFrames.Clear();
        }

        internal static void RefreshAllLiquidGlassNow()
        {
            SharedWallpaperTextureHub.NotifyWallpaperChanged();
            if (_reallyExiting || Application.Current == null) return;
            Application.Current.Dispatcher.BeginInvoke(new Action(delegate
            {
                if (_reallyExiting) return;
                if (_dockWindow != null) _dockWindow.RefreshLiquidGlassBackdrop();
                if (_topSystemBar != null) _topSystemBar.RefreshLiquidGlassBackdrop();
            }));
        }

        private static void SyncBeautyModules()
        {
            SyncBeautyModules(false);
        }

        private static void SyncBeautyModules(bool syncTaskbarNow)
        {
            if (_reallyExiting) return;

            // Dirty-check Taskbar & NativeWallpaper so toggling unrelated widgets/organizer has 0ms overhead!
            var tb = _engine.Config.TaskbarBeauty;
            string tbSig = tb == null ? "" : string.Format("{0}|{1}|{2}|{3}|{4}|{5}|{6}|{7}|{8}|{9}|{10}|{11}",
                tb.Enabled, tb.Style, tb.CenterIcons, tb.SmoothAnimation, tb.OpaqueOnMaximize,
                tb.AutoHideTaskbar, tb.RevealOnFullscreenEdge, tb.SkipEdgeRevealInGames,
                tb.HideDesktopIcons, tb.HideTaskbarSearch, tb.HideTaskbarTaskView, tb.BackgroundAlpha);
            if (_taskbarBeautifier != null && (syncTaskbarNow || !string.Equals(tbSig, _lastTaskbarSyncSig, StringComparison.Ordinal)))
            {
                _lastTaskbarSyncSig = tbSig;
                if (syncTaskbarNow) _taskbarBeautifier.SyncWithConfig();
                else _taskbarBeautifier.SyncWithConfigAsync();
            }

            var nw = _engine.Config.NativeWallpaper;
            string nwSig = nw == null ? "" : string.Format("{0}|{1}|{2}|{3}|{4}|{5}",
                nw.Enabled, nw.ActiveWallpaperId, nw.TargetFps, nw.PauseOnOccluded, nw.AutoPauseWe, nw.ForceCompatPresent);
            if (!string.Equals(nwSig, _lastNativeWpSyncSig, StringComparison.Ordinal))
            {
                _lastNativeWpSyncSig = nwSig;
                ScheduleNativeSync();
            }
            if (_monitor != null) _monitor.Notify();

            if (Application.Current == null) return;
            Application.Current.Dispatcher.BeginInvoke(new Action(delegate
            {
                if (_reallyExiting) return;
                var dockCfg = _engine.Config.Dock;
                if (dockCfg != null && dockCfg.Enabled)
                {
                    if (_dockWindow == null)
                    {
                        _dockWindow = new DockBarWindow(
                            _engine,
                            delegate { OpenConsoleWindowToTab(4); },
                            delegate
                            {
                                if (_mainWindow != null && _mainWindow.IsVisible)
                                    _mainWindow.RefreshBeautyTabIfActive();
                                else if (_mainWindow == null)
                                    NotifyConsoleChildIfRunning(new ConsoleIpcMessage { Command = ConsoleIpcCommand.RefreshTab, TabIndex = 4 });
                            },
                            SyncDesktopZoneFrames);
                        _dockWindow.Show();
                    }
                    else
                    {
                        _dockWindow.RebuildDockIfChanged();
                        if (!_dockWindow.IsVisible) _dockWindow.Show();
                    }
                }
                else
                {
                    if (_dockWindow != null)
                    {
                        try { _dockWindow.Close(); } catch (Exception diagEx) { DiagLog.Swallow("Program.SyncBeautyModules", diagEx); }
                        _dockWindow = null;
                    }
                }

                // Sync Top-Center Native System Mini-Icon Capsule & reversible desktop icon hiding
                var sysBarCfg = _engine.Config.TopSystemBar;
                if (sysBarCfg == null)
                {
                    sysBarCfg = new TopSystemBarConfig();
                    _engine.Config.TopSystemBar = sysBarCfg;
                }
                if (sysBarCfg.OriginalIconStates == null)
                    sysBarCfg.OriginalIconStates = new Dictionary<string, int>();

                string hideSig = sysBarCfg.Enabled + "|" + sysBarCfg.HideNativeSystemIcons;
                bool hideChanged = !string.Equals(hideSig, _lastTopBarHideSig, StringComparison.Ordinal);
                _lastTopBarHideSig = hideSig;

                if (sysBarCfg.Enabled)
                {
                    if (hideChanged)
                    {
                        if (sysBarCfg.HideNativeSystemIcons)
                            ScheduleNativeSystemIconToggle(true, sysBarCfg.OriginalIconStates);
                        else if (sysBarCfg.OriginalIconStates.Count > 0)
                            ScheduleNativeSystemIconToggle(false, sysBarCfg.OriginalIconStates);
                    }

                    if (_topSystemBar == null)
                    {
                        _topSystemBar = new TopSystemBarWindow(
                            _engine,
                            delegate { OpenConsoleWindowToTab(4); },
                            delegate
                            {
                                SyncBeautyModules();
                                SyncDesktopZoneFrames();
                                RebuildTrayMenu();
                                if (_mainWindow != null && _mainWindow.IsVisible)
                                {
                                    _mainWindow.RefreshBeautyTabIfActive();
                                    _mainWindow.RefreshZoneTabIfActive();
                                }
                                else if (_mainWindow == null)
                                {
                                    NotifyConsoleChildIfRunning(new ConsoleIpcMessage { Command = ConsoleIpcCommand.RefreshTab, TabIndex = 4 });
                                    NotifyConsoleChildIfRunning(new ConsoleIpcMessage { Command = ConsoleIpcCommand.RefreshTab, TabIndex = 0 });
                                }
                            });
                        _topSystemBar.Show();
                    }
                    else
                    {
                        _topSystemBar.RebuildVisualIfChanged();
                        if (!_topSystemBar.IsVisible) _topSystemBar.Show();
                    }
                }
                else
                {
                    if (_topSystemBar != null)
                    {
                        try { _topSystemBar.Close(); } catch (Exception diagEx) { DiagLog.Swallow("Program.SyncBeautyModules", diagEx); }
                        _topSystemBar = null;
                    }
                    if (hideChanged && sysBarCfg.OriginalIconStates.Count > 0)
                    {
                        ScheduleNativeSystemIconToggle(false, sysBarCfg.OriginalIconStates);
                    }
                }
                if (_quickHideService != null)
                {
                    _quickHideService.ApplyConfig(_engine.Config.QuickHide);
                }
                // Desktop widgets, organizer, and dynamic island are hosted exclusively by deskpilot-host.

                string hkSig = string.Format("{0}|{1}|{2}|{3}|{4}|{5}|{6}|{7}|{8}|{9}|{10}",
                    _engine.Config.RadialMenu != null && _engine.Config.RadialMenu.Enabled,
                    _engine.Config.RadialMenu != null ? _engine.Config.RadialMenu.Hotkey : "",
                    _engine.Config.Dock != null && _engine.Config.Dock.Enabled && _engine.Config.Dock.SummonHotkeyEnabled,
                    _engine.Config.Dock != null ? _engine.Config.Dock.SummonHotkey : "",
                    _engine.Config.ClipboardHistory != null && _engine.Config.ClipboardHistory.Enabled,
                    _engine.Config.ClipboardHistory != null ? _engine.Config.ClipboardHistory.Hotkey : "",
                    _engine.Config.ClipboardHistory != null && _engine.Config.ClipboardHistory.FilterSensitive,
                    _engine.Config.ClipboardHistory != null ? _engine.Config.ClipboardHistory.MaxItems : 60,
                    _engine.Config.ClipboardHistory != null ? _engine.Config.ClipboardHistory.MaxImageMemoryMb : 16,
                    _engine.Config.QuickSearch != null && _engine.Config.QuickSearch.Enabled,
                    _engine.Config.QuickSearch != null ? _engine.Config.QuickSearch.Hotkey : "");
                if (!string.Equals(hkSig, _lastAuxHotkeySig, StringComparison.Ordinal))
                {
                    _lastAuxHotkeySig = hkSig;
                    SyncAuxiliaryHotkeys();
                    SyncClipboardListener();
                }
            }));
        }

        private static void ScheduleNativeSystemIconToggle(bool hide, Dictionary<string, int> backup)
        {
            int ver = Interlocked.Increment(ref _sysIconToggleVersion);
            var toggleBg = Task.Run(async delegate
            {
                try
                {
                    if (_reallyExiting || ver != _sysIconToggleVersion) return;
                    int prevBackupCount = backup != null ? backup.Count : 0;
                    bool regChanged = Win32Desktop.SetNativeSystemIconsHidden(hide, backup, true);
                    if ((!hide && regChanged) || (hide && prevBackupCount == 0 && backup != null && backup.Count > 0))
                        _engine.SaveConfig();
                    if (regChanged && !_reallyExiting && ver == _sysIconToggleVersion)
                    {
                        // Wait briefly for Explorer to finish refreshing, then re-scan & re-align zone frames WITHOUT forcing a full desktop relayout!
                        await Task.Delay(320).ConfigureAwait(false);
                        if (_reallyExiting || ver != _sysIconToggleVersion) return;
                        await _engine.ScanAsync(false).ConfigureAwait(false);
                        if (_reallyExiting || ver != _sysIconToggleVersion) return;
                        SyncDesktopZoneFrames();
                        if (Application.Current != null)
                        {
                            var toggleUiOp = Application.Current.Dispatcher.BeginInvoke(new Action(delegate
                            {
                                if (_mainWindow != null && _mainWindow.IsVisible)
                                    _mainWindow.RefreshZoneTabIfActive();
                                else if (_mainWindow == null)
                                    NotifyConsoleChildIfRunning(new ConsoleIpcMessage { Command = ConsoleIpcCommand.RefreshTab, TabIndex = 0 });
                            }));
                        }
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("Program.ScheduleNativeSystemIconToggle", diagEx); }
            });
        }

        private static void SetupTrayIcon()
        {
            bool ownsIcon;
            IntPtr hIcon = IconService.GetDeskPilotTrayHIcon(out ownsIcon);
            _tray = new NativeTrayIcon(hIcon, ownsIcon, "DeskPilot · 原生桌面分区与清理管家");
            _tray.DoubleClick += delegate
            {
                OpenConsoleWindowToTab(0);
            };
            RebuildTrayMenu();
            _tray.Visible = true;
        }

        private static void RebuildTrayMenu()
        {
            if (_tray == null) return;
            var items = new List<NativeTrayMenuItem>();

            items.Add(NativeTrayMenuItem.Item("🗺 打开桌面分区画布", delegate { OpenConsoleWindowToTab(0); }));
            items.Add(NativeTrayMenuItem.Item("🧹 打开清理体检雷达", delegate { OpenConsoleWindowToTab(1); }));
            items.Add(NativeTrayMenuItem.Item("📂 散落文件归类与撤销", delegate { OpenConsoleWindowToTab(2); }));
            items.Add(NativeTrayMenuItem.Item("✨ 桌面美化（任务栏 & Dock）", delegate { OpenConsoleWindowToTab(4); }));
            items.Add(NativeTrayMenuItem.Item("🖼 动态壁纸（独立 4K 引擎 & WE）", delegate { OpenConsoleWindowToTab(7); }));
            items.Add(NativeTrayMenuItem.Item("📦 软件卸载 & 系统维护", delegate { OpenConsoleWindowToTab(5); }));
            items.Add(NativeTrayMenuItem.Item("🌐 AI 翻译（DeepSeek 文本 / 截屏）", delegate { OpenConsoleWindowToTab(8); }));
            string scHk = "";
            if (_engine.Config.Translate != null && _engine.Config.Translate.GlobalHotkeyEnabled && !string.IsNullOrEmpty(_engine.Config.Translate.ScreenshotHotkey))
            {
                scHk = string.IsNullOrEmpty(_translateHotkeyError)
                    ? string.Format(" ({0})", _engine.Config.Translate.ScreenshotHotkey)
                    : string.Format(" ({0} 冲突)", _engine.Config.Translate.ScreenshotHotkey);
            }
            items.Add(NativeTrayMenuItem.Item("📷 截屏翻译" + scHk, delegate { TriggerScreenshotTranslate(false); }));
            items.Add(NativeTrayMenuItem.Separator());

            items.Add(NativeTrayMenuItem.Item("📂 立即收散落(图/文档/压缩包) + 排布", async delegate
            {
                await _engine.ScanAsync();
                var plan = _engine.BuildLooseFilePlan();
                int movedOk = 0;
                if (plan.Count > 0)
                {
                    var rec = await Task.Run(delegate { return _engine.ExecuteLooseFileMoves(plan, string.Format("托盘一键归类散落文件 ({0} 项)", plan.Count)); });
                    movedOk = rec.Entries.Count(e => e.Ok);
                    await Task.Delay(600);
                    await _engine.ScanAsync();
                }
                string res = await Task.Run(delegate
                {
                    bool blocked;
                    return _engine.ApplyZonesToNativeDesktop(out blocked);
                });
                SyncDesktopZoneFrames();
                string tip = movedOk > 0
                    ? string.Format("已归类 {0} 个散落文件并重排桌面图标", movedOk)
                    : res.Split('\n')[0];
                if (_tray != null) _tray.ShowBalloonTip(3000, "DeskPilot", tip);
            }));

            items.Add(NativeTrayMenuItem.Item("✨ 仅按分区排布原生桌面图标", async delegate
            {
                await _engine.ScanAsync();
                string res = await Task.Run(delegate
                {
                    bool blocked;
                    return _engine.ApplyZonesToNativeDesktop(out blocked);
                });
                SyncDesktopZoneFrames();
                if (_tray != null) _tray.ShowBalloonTip(3000, "DeskPilot", res.Split('\n')[0]);
            }));

            string frameLabel = _engine.Config.ShowDesktopZoneFrames ? "✓ 显示桌面透明分区边框（点击隐藏）" : "显示桌面透明分区边框";
            items.Add(NativeTrayMenuItem.Item(frameLabel, delegate
            {
                _engine.Config.ShowDesktopZoneFrames = !_engine.Config.ShowDesktopZoneFrames;
                _engine.SaveConfig();
                SyncDesktopZoneFrames();
                RebuildTrayMenu();
            }));

            string tbLabel = _engine.Config.TaskbarBeauty.Enabled ? "✓ 任务栏透明居中（点击还原）" : "启用任务栏透明居中（TaskbarX）";
            items.Add(NativeTrayMenuItem.Item(tbLabel, delegate
            {
                _engine.Config.TaskbarBeauty.Enabled = !_engine.Config.TaskbarBeauty.Enabled;
                _engine.SaveConfig();
                SyncBeautyModules();
                SyncDesktopZoneFrames();
                RebuildTrayMenu();
                if (_mainWindow != null && _mainWindow.IsVisible) _mainWindow.RefreshBeautyTabIfActive();
                else if (_mainWindow == null) NotifyConsoleChildIfRunning(new ConsoleIpcMessage { Command = ConsoleIpcCommand.RefreshTab, TabIndex = 4 });
            }));

            string dockLabel = _engine.Config.Dock.Enabled ? "✓ 底部悬浮 Dock 栏（点击关闭）" : "启用底部悬浮 Dock 栏（Nexus风）";
            items.Add(NativeTrayMenuItem.Item(dockLabel, delegate
            {
                _engine.Config.Dock.Enabled = !_engine.Config.Dock.Enabled;
                _engine.SaveConfig();
                SyncBeautyModules();
                RebuildTrayMenu();
                if (_mainWindow != null && _mainWindow.IsVisible) _mainWindow.RefreshBeautyTabIfActive();
                else if (_mainWindow == null) NotifyConsoleChildIfRunning(new ConsoleIpcMessage { Command = ConsoleIpcCommand.RefreshTab, TabIndex = 4 });
            }));

            if (_engine.Config.TopSystemBar == null) _engine.Config.TopSystemBar = new TopSystemBarConfig();
            string sysBarLabel = _engine.Config.TopSystemBar.Enabled ? "✓ 顶部系统原生小图标条（点击关闭）" : "🖥 启用顶部系统原生小图标条";
            items.Add(NativeTrayMenuItem.Item(sysBarLabel, delegate
            {
                _engine.Config.TopSystemBar.Enabled = !_engine.Config.TopSystemBar.Enabled;
                _engine.SaveConfig();
                SyncBeautyModules();
                SyncDesktopZoneFrames();
                RebuildTrayMenu();
                if (_mainWindow != null && _mainWindow.IsVisible)
                {
                    _mainWindow.RefreshBeautyTabIfActive();
                    _mainWindow.RefreshZoneTabIfActive();
                }
                else if (_mainWindow == null)
                {
                    NotifyConsoleChildIfRunning(new ConsoleIpcMessage { Command = ConsoleIpcCommand.RefreshTab, TabIndex = 4 });
                    NotifyConsoleChildIfRunning(new ConsoleIpcMessage { Command = ConsoleIpcCommand.RefreshTab, TabIndex = 0 });
                }
            }));

            if (_engine.Config.NativeWallpaper == null) _engine.Config.NativeWallpaper = new NativeWallpaperConfig();
            string wpLabel = _engine.Config.NativeWallpaper.Enabled ? "✓ 独立 4K 动态壁纸（点击停止）" : "🌊 开启独立 4K 动态壁纸（免 WE）";
            items.Add(NativeTrayMenuItem.Item(wpLabel, delegate
            {
                _engine.Config.NativeWallpaper.Enabled = !_engine.Config.NativeWallpaper.Enabled;
                _engine.SaveConfig();
                SyncBeautyModules();
                RebuildTrayMenu();
                if (_mainWindow != null && _mainWindow.IsVisible) _mainWindow.RefreshWallpaperTabIfActive();
                else if (_mainWindow == null) NotifyConsoleChildIfRunning(new ConsoleIpcMessage { Command = ConsoleIpcCommand.RefreshTab, TabIndex = 7 });
            }));

            string watchLabel = _engine.Config.AutoWatch.Enabled ? "✓ 后台自动入区守护（点击关闭）" : "启用后台自动入区守护";
            items.Add(NativeTrayMenuItem.Item(watchLabel, delegate
            {
                _engine.Config.AutoWatch.Enabled = !_engine.Config.AutoWatch.Enabled;
                _engine.SaveConfig();
                _daemon.StartOrRestart();
                RebuildTrayMenu();
            }));

            items.Add(NativeTrayMenuItem.Item("✦ 呼出液态玻璃快捷轮盘", delegate { TriggerRadialMenuNow(); }));
            items.Add(NativeTrayMenuItem.Item("📋 剪贴板历史 (" + ((_engine.Config.ClipboardHistory != null && !string.IsNullOrEmpty(_engine.Config.ClipboardHistory.Hotkey)) ? _engine.Config.ClipboardHistory.Hotkey : "Alt+V") + ")", delegate { TriggerClipboardHistoryNow(); }));
            items.Add(NativeTrayMenuItem.Item("⚡ 全局秒搜 (" + ((_engine.Config.QuickSearch != null && !string.IsNullOrEmpty(_engine.Config.QuickSearch.Hotkey)) ? _engine.Config.QuickSearch.Hotkey : "Alt+D") + ")", delegate { TriggerQuickSearchNow(); }));
            items.Add(NativeTrayMenuItem.Item("👁 显隐桌面图标与分区", delegate
            {
                if (_quickHideService != null) _quickHideService.ToggleNow();
                else
                {
                    Win32Desktop.SetDesktopIconsVisible(!Win32Desktop.AreDesktopIconsVisible());
                    SyncDesktopZoneFrames();
                }
            }));
            items.Add(NativeTrayMenuItem.Separator());
            items.Add(NativeTrayMenuItem.Item("✕ 彻底退出 DeskPilot", delegate { ExitApplication(); }));

            _tray.SetMenuItems(items);
        }

        private static void ExitApplication()
        {
            ExitApplicationInternal(false);
        }

        private static void ExitApplicationInternal(bool handoffToRecovery)
        {
            if (_reallyExiting) return;
            _reallyExiting = true;
            try { UnregisterTranslateHotkey(); } catch (Exception diagEx) { DiagLog.Swallow("Program.ExitApplicationInternal", diagEx); }
            try { UnregisterAuxiliaryHotkeys(); } catch (Exception diagEx) { DiagLog.Swallow("Program.ExitApplicationInternal", diagEx); }
            try { StopClipboardListener(); } catch (Exception diagEx) { DiagLog.Swallow("Program.ExitApplicationInternal", diagEx); }
            try { if (_clipboardService != null) _clipboardService.SavePersistedToDisk(); } catch (Exception diagEx) { DiagLog.Swallow("Program.ExitApplicationInternal", diagEx); }
            try { if (_quickHideService != null) { _quickHideService.Dispose(); _quickHideService = null; } } catch (Exception diagEx) { DiagLog.Swallow("Program.ExitApplicationInternal", diagEx); }
            try
            {
                foreach (var p in _translatePopups.ToList())
                {
                    try { p.Close(); } catch (Exception diagEx) { DiagLog.Swallow("Program.ExitApplicationInternal", diagEx); }
                }
                _translatePopups.Clear();
            }
            catch (Exception diagEx) { DiagLog.Swallow("Program.ExitApplicationInternal", diagEx); }
            try { WorkshopService.AbortActiveSteamCmd(); } catch (Exception diagEx) { DiagLog.Swallow("Program.ExitApplicationInternal", diagEx); }
            if (!handoffToRecovery)
            {
                try { lock (nativeSync) WallpaperEngineController.StopRenderer(); } catch (Exception diagEx) { DiagLog.Swallow("Program.ExitApplicationInternal", diagEx); }
            }

            if (_monitor != null) _monitor.Dispose();
            if (_events != null) _events.Dispose();
            try { if (_displayChangedHandler != null) SystemEvents.DisplaySettingsChanged -= _displayChangedHandler; } catch (Exception diagEx) { DiagLog.Swallow("Program.ExitApplicationInternal", diagEx); }
            try { if (_gracefulExitWait != null) _gracefulExitWait.Unregister(null); } catch (Exception diagEx) { DiagLog.Swallow("Program.ExitApplicationInternal", diagEx); }
            try { if (_gracefulExitEvent != null) _gracefulExitEvent.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("Program.ExitApplicationInternal", diagEx); }
            try { if (_showConsoleWait != null) _showConsoleWait.Unregister(null); } catch (Exception diagEx) { DiagLog.Swallow("Program.ExitApplicationInternal", diagEx); }
            try { if (_showConsoleEvent != null) _showConsoleEvent.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("Program.ExitApplicationInternal", diagEx); }

            try { if (_nativeWallpaper != null) _nativeWallpaper.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("Program.ExitApplicationInternal", diagEx); }
            if (handoffToRecovery)
            {
                try { if (_taskbarBeautifier != null) _taskbarBeautifier.StopForHandoff(); } catch (Exception diagEx) { DiagLog.Swallow("Program.ExitApplicationInternal", diagEx); }
            }
            else
            {
                try { if (_taskbarBeautifier != null) _taskbarBeautifier.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("Program.ExitApplicationInternal", diagEx); }
            }
            try { if (_dockWindow != null) { _dockWindow.Close(); _dockWindow = null; } } catch (Exception diagEx) { DiagLog.Swallow("Program.ExitApplicationInternal", diagEx); }
            try { if (_topSystemBar != null) { _topSystemBar.Close(); _topSystemBar = null; } } catch (Exception diagEx) { DiagLog.Swallow("Program.ExitApplicationInternal", diagEx); }
            if (!handoffToRecovery)
            {
                try
                {
                    if (_engine != null && _engine.Config != null && _engine.Config.TopSystemBar != null
                        && _engine.Config.TopSystemBar.OriginalIconStates != null && _engine.Config.TopSystemBar.OriginalIconStates.Count > 0)
                    {
                        Win32Desktop.SetNativeSystemIconsHidden(false, _engine.Config.TopSystemBar.OriginalIconStates, false);
                        _engine.SaveConfig();
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("Program.ExitApplicationInternal", diagEx); }
            }
            try { CloseAllZoneFrames(); } catch (Exception diagEx) { DiagLog.Swallow("Program.ExitApplicationInternal", diagEx); }
            try { if (_daemon != null) _daemon.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("Program.ExitApplicationInternal", diagEx); }
            try { if (_tray != null) { _tray.Visible = false; _tray.Dispose(); _tray = null; } } catch (Exception diagEx) { DiagLog.Swallow("Program.ExitApplicationInternal", diagEx); }
            try { StopResidentIpcAndChild(); } catch (Exception diagEx) { DiagLog.Swallow("Program.ExitApplicationInternal", diagEx); }
            try { if (_mainWindow != null) { _mainWindow.Close(); _mainWindow = null; } } catch (Exception diagEx) { DiagLog.Swallow("Program.ExitApplicationInternal", diagEx); }
            try
            {
                if (_singleInstanceMutex != null)
                {
                    try { _singleInstanceMutex.ReleaseMutex(); } catch (Exception diagEx) { DiagLog.Swallow("Program.ExitApplicationInternal", diagEx); }
                    _singleInstanceMutex.Dispose();
                    _singleInstanceMutex = null;
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("Program.ExitApplicationInternal", diagEx); }
            if (Application.Current != null)
            {
                try { Application.Current.Shutdown(); } catch (Exception diagEx) { DiagLog.Swallow("Program.ExitApplicationInternal", diagEx); }
            }
            if (handoffToRecovery)
            {
                // Failsafe: if a poisoned WPF render thread stalls Dispatcher shutdown, guarantee fast exit so the replacement instance takes over cleanly.
                ThreadPool.QueueUserWorkItem(delegate
                {
                    Thread.Sleep(350);
                    Environment.Exit(0);
                });
            }
        }
    }
}
