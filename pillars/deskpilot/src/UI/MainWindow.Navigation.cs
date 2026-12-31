using System;
using System.Collections.Generic;
using System.Linq;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Media.Imaging;
using System.Windows.Shapes;

namespace DeskPilot
{
    public partial class MainWindow
    {
        private void SetStatus(string msg)
        {
            _statusBarText.Text = string.Format("[{0}] {1}", DateTime.Now.ToString("HH:mm:ss"), msg);
        }

        public async Task RefreshDataAsync(bool forceFastNoCleanup = false)
        {
            SetStatus("正在异步扫描桌面...");
            await Task.Run(delegate { _engine.SyncRealScreenGrid(); });
            int requestedTab = _activeTab;
            bool includeCleanup = !forceFastNoCleanup && (requestedTab == 1 || requestedTab == 3);
            await _engine.ScanAsync(includeCleanup);
            _loosePlan = _engine.BuildLooseFilePlan();
            UpdateHeaderStats();
            RebuildNav();
            if (requestedTab == _activeTab && requestedTab <= 4) RenderActiveTab();
            if (_onSyncZoneFrames != null) _onSyncZoneFrames();
            if (_onRefreshTray != null) _onRefreshTray();
            if (_engine.LatestSnapshot != null)
            {
                SetStatus(string.Format("扫描完成：共 {0} 项（{1}），{2}，散落文件 {3} 项",
                    _engine.LatestSnapshot.Items.Count,
                    FormatUtil.FormatBytes(_engine.LatestSnapshot.TotalSizeBytes),
                    _engine.LatestSnapshot.CleanupAnalyzed ? "可优化 " + _engine.LatestSnapshot.Cleanup.TotalFindings + " 项" : "清理体检按需运行",
                    _loosePlan.Count));
            }
        }

        private void UpdateHeaderStats()
        {
            var s = _engine.LatestSnapshot;
            if (s == null) return;
            if (!s.CleanupAnalyzed) { _headerStatsText.Text = "桌面 " + s.Items.Count + " 项 · 占用 " + FormatUtil.FormatBytes(s.TotalSizeBytes); return; }
            _headerStatsText.Text = string.Format("桌面 {0} 项 · 占用 {1} · 健康分 {2}/100 · 可释放 {3}",
                s.Items.Count,
                FormatUtil.FormatBytes(s.TotalSizeBytes),
                s.Cleanup.HealthScore,
                FormatUtil.FormatBytes(s.Cleanup.TotalReclaimBytes));
        }

        private int ActiveTopGroup()
        {
            if (_activeTab == 0 || _activeTab == 3) return 0; // 桌面空间
            if (_activeTab == 7) return _wpCenterMode == "workshop" ? 2 : 1; // 1: 我的壁纸 | 2: 创意工坊
            if (_activeTab == 4) return 3;                    // 桌面美化
            if (_activeTab == 1 || _activeTab == 2 || _activeTab == 5) return 4; // 清理维护
            if (_activeTab == 9) return 6;                    // 设置
            return 5;                                         // AI 工具 (8, 6)
        }

        private void OpenSettingsSection(string section)
        {
            _settingsSection = NormalizeSettingsSection(section);
            NavigateToTabAsync(9);
        }

        private void RebuildNav()
        {
            if (_navStack == null) return;
            _navStack.Children.Clear();
            int grp = ActiveTopGroup();

            AddTopPillTab(0, "桌面空间", 0, grp == 0, null);
            AddTopPillTab(1, "我的壁纸", 7, grp == 1, delegate
            {
                if (_wpCenterMode == "workshop") _wpCenterMode = (_weStatus != null && _weStatus.IsInstalled) ? "we" : "native";
            });
            AddTopPillTab(2, "创意工坊", 7, grp == 2, delegate
            {
                _wpCenterMode = "workshop";
                if (!_workshopLoaded && !_workshopLoading)
                {
                    var wsTask = LoadWorkshopPageAsync(1);
                }
            });
            AddTopPillTab(3, "桌面美化", 4, grp == 3, delegate { _beautySubPage = "catalog"; });
            AddTopPillTab(4, "清理维护", 1, grp == 4, null);
            AddTopPillTab(5, "AI 工具", 8, grp == 5, null);
            AddTopPillTab(6, "设置", 9, grp == 6, null);

            if (_subNavHost == null || _subNavBar == null) return;
            _subNavHost.Children.Clear();
            if (_subNavRight != null) _subNavRight.Children.Clear();

            if (grp == 0)
            {
                AddSubPillTab(0, "分区画布");
                AddSubPillTab(3, "空间排行");
                if (_subNavRight != null)
                {
                    _subNavRight.Children.Add(MakeSubActionPill("收散落并排布", true, RunOrganizeAndArrangeAsync));
                    _subNavRight.Children.Add(MakeSubActionPill("仅排布图标", false, RunArrangeOnlyAsync));
                    _subNavRight.Children.Add(MakeSubActionPill("还原位置", false, delegate
                    {
                        string res = _engine.RestorePreviousIconLayout();
                        SetStatus(res);
                        MessageBox.Show(this, res, "还原桌面图标位置", MessageBoxButton.OK, MessageBoxImage.Information);
                    }));
                }
                _subNavBar.Visibility = Visibility.Visible;
            }
            else if (grp == 4)
            {
                int findings = _engine.LatestSnapshot != null ? _engine.LatestSnapshot.Cleanup.TotalFindings : 0;
                int looseCount = _loosePlan.Count;
                AddSubPillTab(1, _engine.LatestSnapshot == null || !_engine.LatestSnapshot.CleanupAnalyzed ? "清理体检雷达" : string.Format("清理体检 ({0})", findings));
                AddSubPillTab(2, string.Format("散落文件归类 ({0})", looseCount));
                AddSubPillTab(5, "软件卸载 & 维护");
                _subNavBar.Visibility = Visibility.Visible;
            }
            else if (grp == 5)
            {
                AddSubPillTab(8, "AI 翻译");
                AddSubPillTab(10, "✨ 一句话出工具");
                AddSubPillTab(6, _engine.Config.AutoWatch.Enabled ? "自动守护 & AI（运行中）" : "自动守护 & AI");
                _subNavBar.Visibility = Visibility.Visible;
            }
            else if (grp == 6)
            {
                // Settings Workspace 2.0 uses a dedicated categorized left sidebar (zero redundant sub-nav pills!)
                _subNavBar.Visibility = Visibility.Collapsed;
            }
            else
            {
                _subNavBar.Visibility = Visibility.Collapsed;
            }
        }

        private bool _arrangeBusy;

        private void RunOrganizeAndArrangeAsync()
        {
            RunOrganizeAndArrangeInternalAsync().SafeFireAndForget("MainWindow.RunOrganizeAndArrangeAsync");
        }

        private async Task RunOrganizeAndArrangeInternalAsync()
        {
            if (_arrangeBusy) return;
            _arrangeBusy = true;
            try
            {
                SetStatus("正在扫描散落文件...");
                await _engine.ScanAsync(false);
                var plan = _engine.BuildLooseFilePlan();
                int movedOk = 0;
                int moveFailed = 0;
                string firstError = null;

                if (plan.Count > 0)
                {
                    string previewNames = string.Join("、", plan.Take(5).Select(p => p.ItemName)) + (plan.Count > 5 ? " 等" : "");
                    var ans = MessageBox.Show(
                        this,
                        string.Format("检测到桌面上有 {0} 个散落文件（{1}）。\n\n是否先将它们安全归类进对应分类文件夹，再立即按分区排布桌面图标？", plan.Count, previewNames),
                        "一键整理散落文件并排布桌面",
                        MessageBoxButton.YesNoCancel,
                        MessageBoxImage.Question);
                    if (ans == MessageBoxResult.Cancel) return;
                    if (ans == MessageBoxResult.Yes)
                    {
                        var createdFolders = plan.Select(p => p.TargetFolderName).Distinct(StringComparer.OrdinalIgnoreCase).ToList();
                        SetStatus(string.Format("正在归类 {0} 个散落文件，请稍候...", plan.Count));
                        var rec = await Task.Run(delegate { return _engine.ExecuteLooseFileMoves(plan, string.Format("一键归类散落文件 ({0} 项)", plan.Count)); });
                        movedOk = rec.Entries.Count(e => e.Ok);
                        moveFailed = rec.Entries.Count(e => !e.Ok);
                        var errEntry = rec.Entries.FirstOrDefault(e => !e.Ok);
                        if (errEntry != null) firstError = errEntry.Error;

                        await Task.Run(async delegate
                        {
                            for (int wait = 0; wait < 10; wait++)
                            {
                                await Task.Delay(120).ConfigureAwait(false);
                                var live = Win32Desktop.ReadNativeDesktopIcons();
                                if (live.Count == 0) break;
                                var lbls = new HashSet<string>(live.Select(x => x.Label.Trim()), StringComparer.OrdinalIgnoreCase);
                                if (createdFolders.All(f => lbls.Contains(f))) break;
                            }
                        });
                        await _engine.ScanAsync(false);
                    }
                }

                SetStatus("正在高速排布原生桌面图标...");
                bool blocked = false;
                string res = await Task.Run(delegate
                {
                    bool b;
                    string r = _engine.ApplyZonesToNativeDesktop(out b);
                    blocked = b;
                    return r;
                });

                _loosePlan = _engine.BuildLooseFilePlan();
                UpdateHeaderStats();
                RenderActiveTab();
                if (_onSyncZoneFrames != null) _onSyncZoneFrames();

                string summary = movedOk > 0 ? string.Format("已归类 {0} 个散落文件，", movedOk) + res : res;
                if (moveFailed > 0)
                {
                    summary += string.Format("\n⚠ 有 {0} 个文件移动失败：{1}", moveFailed, firstError ?? "文件被占用");
                    MessageBox.Show(this, summary, "部分文件移动失败", MessageBoxButton.OK, MessageBoxImage.Warning);
                }
                else if (blocked)
                {
                    MessageBox.Show(this, summary, "需要关闭系统自动排列", MessageBoxButton.OK, MessageBoxImage.Warning);
                }
                SetStatus(summary.Replace("\n", " "));
            }
            catch (Exception diagEx) { DiagLog.Swallow("MainWindow.RunOrganizeAndArrangeAsync", diagEx); }
            finally { _arrangeBusy = false; }
        }

        private void RunArrangeOnlyAsync()
        {
            RunArrangeOnlyInternalAsync().SafeFireAndForget("MainWindow.RunArrangeOnlyAsync");
        }

        private async Task RunArrangeOnlyInternalAsync()
        {
            if (_arrangeBusy) return;
            _arrangeBusy = true;
            try
            {
                SetStatus("正在高速排布原生桌面图标...");
                await _engine.ScanAsync(false);
                bool blocked = false;
                string res = await Task.Run(delegate
                {
                    bool b;
                    string r = _engine.ApplyZonesToNativeDesktop(out b);
                    blocked = b;
                    return r;
                });
                _loosePlan = _engine.BuildLooseFilePlan();
                UpdateHeaderStats();
                RenderActiveTab();
                if (_onSyncZoneFrames != null) _onSyncZoneFrames();
                SetStatus(res.Replace("\n", " "));
                if (blocked) MessageBox.Show(this, res, "需要关闭系统自动排列", MessageBoxButton.OK, MessageBoxImage.Warning);
            }
            catch (Exception diagEx) { DiagLog.Swallow("MainWindow.RunArrangeOnlyAsync", diagEx); }
            finally { _arrangeBusy = false; }
        }

        private void AddTopPillTab(int groupIdx, string label, int defaultTabIdx, bool active, Action beforeNavigate)
        {
            bool day = UiTheme.IsDay(GlassMode);
            var bd = new Border
            {
                CornerRadius = new CornerRadius(18),
                Height = 34,
                MinWidth = 82,
                Padding = new Thickness(16, 0, 16, 0),
                Background = active ? Brushes.White : Brushes.Transparent,
                Cursor = Cursors.Hand,
                VerticalAlignment = VerticalAlignment.Center
            };
            var txt = new TextBlock
            {
                Text = label,
                FontSize = 13,
                FontWeight = active ? FontWeights.Bold : FontWeights.SemiBold,
                Foreground = active
                    ? UiTheme.BrushHex("#15171B")
                    : (day ? UiTheme.BrushHex("#6E6E73") : UiTheme.BrushHex("#FFFFFF", 195)),
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center
            };
            bd.Child = txt;
            bd.MouseEnter += delegate
            {
                if (!active) txt.Foreground = day ? UiTheme.BrushHex("#1D1D1F") : Brushes.White;
            };
            bd.MouseLeave += delegate
            {
                if (!active) txt.Foreground = day ? UiTheme.BrushHex("#6E6E73") : UiTheme.BrushHex("#FFFFFF", 195);
            };
            bd.MouseLeftButtonDown += delegate
            {
                if (beforeNavigate != null) beforeNavigate();
                NavigateToTabAsync(defaultTabIdx);
            };
            _navStack.Children.Add(bd);
        }

        private void AddSubPillTab(int idx, string label)
        {
            bool active = _activeTab == idx;
            bool day = UiTheme.IsDay(GlassMode);
            var bd = new Border
            {
                CornerRadius = new CornerRadius(14),
                Padding = new Thickness(14, 5, 14, 5),
                Margin = new Thickness(0, 0, 6, 0),
                Background = active
                    ? UiTheme.AccentSolid(GlassMode)
                    : (day ? UiTheme.BrushHex("#E8E8ED") : UiTheme.BrushHex("#1C1F26")),
                Cursor = Cursors.Hand
            };
            bd.Child = new TextBlock
            {
                Text = label,
                FontSize = 12,
                FontWeight = active ? FontWeights.SemiBold : FontWeights.Medium,
                Foreground = active ? Brushes.White : UiTheme.FgSecondary(GlassMode)
            };
            bd.MouseLeftButtonDown += delegate { NavigateToTabAsync(idx); };
            _subNavHost.Children.Add(bd);
        }

        private Border MakeSubActionPill(string label, bool accent, Action onClick)
        {
            bool day = UiTheme.IsDay(GlassMode);
            var bd = new Border
            {
                CornerRadius = new CornerRadius(14),
                Padding = new Thickness(12, 5, 12, 5),
                Margin = new Thickness(0, 0, 6, 0),
                Background = accent
                    ? UiTheme.BrushHex(day ? "#0A84FF" : "#5B7BEA", 42)
                    : (day ? UiTheme.BrushHex("#E8E8ED") : UiTheme.BrushHex("#1C1F26")),
                BorderBrush = accent ? UiTheme.AccentSolid(GlassMode) : UiTheme.DividerBrush(GlassMode),
                BorderThickness = new Thickness(1),
                Cursor = Cursors.Hand
            };
            bd.Child = new TextBlock
            {
                Text = label,
                FontSize = 11.5,
                FontWeight = FontWeights.SemiBold,
                Foreground = accent ? UiTheme.FgAccent(GlassMode) : UiTheme.FgPrimary(GlassMode)
            };
            bd.MouseLeftButtonDown += delegate { if (onClick != null) onClick(); };
            return bd;
        }

        private void ClearGlobalSearch(bool rerender)
        {
            _searchQuery = "";
            if (_searchDebounceTimer != null) _searchDebounceTimer.Stop();
            if (_searchBox != null && !string.IsNullOrEmpty(_searchBox.Text))
            {
                _suppressSearchTextChanged = true;
                try { _searchBox.Clear(); }
                finally { _suppressSearchTextChanged = false; }
            }
            if (_searchClearBtn != null) _searchClearBtn.Visibility = Visibility.Collapsed;
            if (rerender) RenderActiveTab();
        }

        private void NavigateToTabAsync(int idx)
        {
            NavigateToTabInternalAsync(idx).SafeFireAndForget("MainWindow.NavigateToTabAsync");
        }

        private async Task NavigateToTabInternalAsync(int idx)
        {
            try
            {
                if (idx != 7) StopWatchingLibrary();
                if (idx != 5) CancelMaintenanceScan();
                int prevGroup = ActiveTopGroup();
                _activeTab = idx;
                int nextGroup = ActiveTopGroup();
                if (prevGroup != nextGroup && !string.IsNullOrEmpty(_searchQuery))
                    ClearGlobalSearch(false);
                if (idx == 0 && _wallpaperThumb == null) RefreshWallpaperThumbnailAsync();
                RebuildNav();
                RenderActiveTab();
                if (idx == 1 || idx == 2 || (idx == 3 && (_engine.LatestSnapshot == null || !_engine.LatestSnapshot.CleanupAnalyzed)) || (idx <= 4 && _engine.LatestSnapshot == null))
                {
                    await RefreshDataAsync();
                }
                else if (idx == 5)
                {
                    await EnsureMaintenanceDataLoadedAsync();
                }
                else if (idx == 7)
                {
                    await EnsureWallpaperDataLoadedAsync();
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("MainWindow.NavigateToTabAsync", diagEx); }
        }

        private static void CollectScrollViewers(DependencyObject root, List<ScrollViewer> list)
        {
            if (root == null) return;
            var sv = root as ScrollViewer;
            if (sv != null)
            {
                list.Add(sv);
                return;
            }
            foreach (object child in LogicalTreeHelper.GetChildren(root))
            {
                var dep = child as DependencyObject;
                if (dep != null) CollectScrollViewers(dep, list);
            }
        }

        private void RenderActiveTab()
        {
            if (_isClosed || !IsVisible) return;
            ReleasePageReferences();
            if ((_activeTab >= 1 && _activeTab <= 3) && (_engine.LatestSnapshot == null ||
                (_activeTab == 1 && !_engine.LatestSnapshot.CleanupAnalyzed)))
            {
                _contentHost.Child = new TextBlock
                {
                    Text = "正在扫描桌面文件...",
                    Foreground = UiTheme.BrushHex("#94A3B8"),
                    HorizontalAlignment = HorizontalAlignment.Center,
                    VerticalAlignment = VerticalAlignment.Center
                };
                return;
            }

            // Preserve exact scroll position when re-rendering the same tab & settings section (so clicking switches never jumps to top, while switching sections starts cleanly at top!)
            List<double> savedOffsets = null;
            string currentSettingsSec = (_activeTab == 9) ? NormalizeSettingsSection(_settingsSection) : "";
            bool sameViewContext = (_lastRenderedTab == _activeTab) && (_activeTab != 9 || string.Equals(_lastRenderedSettingsSection, currentSettingsSec, StringComparison.OrdinalIgnoreCase));
            if (sameViewContext && _contentHost.Child != null)
            {
                var oldSvs = new List<ScrollViewer>();
                CollectScrollViewers(_contentHost.Child, oldSvs);
                if (oldSvs.Count > 0)
                {
                    savedOffsets = oldSvs.Select(s => s.VerticalOffset).ToList();
                }
            }

            UIElement nextView;
            if (_activeTab == 0) nextView = BuildZoneMapView();
            else if (_activeTab == 1) nextView = BuildCleanupRadarView();
            else if (_activeTab == 2) nextView = BuildLooseFilesAndUndoView();
            else if (_activeTab == 3) nextView = BuildStorageMapView();
            else if (_activeTab == 4) nextView = BuildLumeBeautyRouterView();
            else if (_activeTab == 5) nextView = BuildUninstallerAndMaintenanceView();
            else if (_activeTab == 7) nextView = BuildWallpaperCenterView();
            else if (_activeTab == 8) nextView = BuildAiTranslateView();
            else if (_activeTab == 9) nextView = BuildSettingsView();
            else if (_activeTab == 10) nextView = BuildWidgetStudioView(false);
            else nextView = BuildAutoWatchAndAiView();

            if (UiTheme.IsDay(GlassMode))
            {
                HarmonizeDayModeTree(nextView);
            }

            _contentHost.Child = nextView;
            _lastRenderedTab = _activeTab;
            _lastRenderedSettingsSection = currentSettingsSec;

            if (savedOffsets != null && savedOffsets.Any(o => o > 0.5))
            {
                var offsetsCopy = savedOffsets;
                var viewRef = nextView;
                Dispatcher.BeginInvoke(System.Windows.Threading.DispatcherPriority.Loaded, new Action(delegate
                {
                    var newSvs = new List<ScrollViewer>();
                    CollectScrollViewers(viewRef, newSvs);
                    int n = Math.Min(newSvs.Count, offsetsCopy.Count);
                    for (int i = 0; i < n; i++)
                    {
                        if (offsetsCopy[i] > 0.5)
                            newSvs[i].ScrollToVerticalOffset(offsetsCopy[i]);
                    }
                }));
            }
        }

    }
}