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
        private async Task EnsureMaintenanceDataLoadedAsync()
        {
            if (_maintSubTab == 0 && !_appsLoaded && !_appsLoading)
            {
                await ReloadInstalledAppsAsync();
            }
            else if (_maintSubTab == 1)
            {
                try
                {
                    _startupEntries = await UninstallerEngine.ScanStartupEntriesAsync();
                    if (_activeTab == 5 && _maintSubTab == 1) RenderActiveTab();
                }
                catch (Exception diagEx) { DiagLog.Swallow("MainWindow.Maintenance.EnsureMaintenanceDataLoadedAsync", diagEx); }
            }
            else if (_maintSubTab == 2 && _junkCategories.Count == 0 && !_junkLoading)
            {
                await ReloadJunkScanAsync();
            }
            else if (_maintSubTab == 3 && !_moveLoaded && !_moveLoading)
            {
                await ReloadSoftwareMoveAsync();
            }
        }

        private System.Threading.CancellationTokenSource _maintenanceScan;
        private bool _leftoverForceMode;

        private void CancelMaintenanceScan()
        {
            if (_maintenanceScan != null) _maintenanceScan.Cancel();
            _maintenanceScan = null;
            _appsLoading = _junkLoading = _moveLoading = false;
        }

        private Task ReloadInstalledAppsAsync() { return ScanMaintenanceAsync(false); }
        private Task ReloadJunkScanAsync() { return ScanMaintenanceAsync(true); }

        private async Task ScanMaintenanceAsync(bool junk)
        {
            CancelMaintenanceScan();
            using (var scan = new System.Threading.CancellationTokenSource())
            {
                _maintenanceScan = scan;
                _junkLoading = junk;
                _appsLoading = !junk;
                RenderActiveTab();
                SetStatus(junk ? "正在扫描系统临时缓存…" : "正在扫描已安装软件…");
                try
                {
                    if (junk)
                    {
                        var result = await UninstallerEngine.ScanSystemJunkAsync(scan.Token);
                        scan.Token.ThrowIfCancellationRequested();
                        _junkCategories = result;
                        SetStatus("可清理空间 " + FormatUtil.FormatBytes(result.Sum(c => c.SizeBytes)));
                    }
                    else
                    {
                        var result = await UninstallerEngine.ScanInstalledAppsAsync(_includeUwpApps, scan.Token);
                        scan.Token.ThrowIfCancellationRequested();
                        _installedApps = result;
                        _appsLoaded = true;
                        SetStatus("共发现 " + result.Count + " 款已安装程序");
                    }
                }
                catch (OperationCanceledException)
                {
                    // Expected cancellation when switching tabs or re-triggering scan.
                }
                catch (Exception ex) { SetStatus("扫描失败：" + ex.Message); }
                finally
                {
                    if (_maintenanceScan == scan)
                    {
                        _maintenanceScan = null;
                        _appsLoading = _junkLoading = false;
                        if (_activeTab == 5) RenderActiveTab();
                    }
                }
            }
        }

        private UIElement BuildUninstallerAndMaintenanceView()
        {
            var rootGrid = new Grid();
            rootGrid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
            rootGrid.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });

            // Top sub-tab switcher pills
            var topHeader = new DockPanel { Margin = new Thickness(0, 0, 0, 12) };
            var subPills = new StackPanel { Orientation = Orientation.Horizontal };

            var subDefs = new[]
            {
                Tuple.Create(0, "📦 软件卸载 & 残留深扫"),
                Tuple.Create(1, "🚀 开机自启管理"),
                Tuple.Create(2, "🧹 大头垃圾清理"),
                Tuple.Create(3, "🚚 软件搬家 (C盘减负)")
            };
            foreach (var sd in subDefs)
            {
                int st = sd.Item1;
                bool active = (_maintSubTab == st);
                subPills.Children.Add(MakeActionBtn(sd.Item2, active ? "#0284C7" : "#1E293B", active ? "#FFFFFF" : "#CBD5E1", async delegate
                {
                    if (_maintSubTab != st) CancelMaintenanceScan();
                    _maintSubTab = st;
                    RenderActiveTab();
                    await EnsureMaintenanceDataLoadedAsync();
                }));
            }
            topHeader.Children.Add(subPills);
            Grid.SetRow(topHeader, 0);
            rootGrid.Children.Add(topHeader);

            UIElement body;
            if (_maintSubTab == 0) body = BuildInstalledAppsSubView();
            else if (_maintSubTab == 1) body = BuildStartupManagerSubView();
            else if (_maintSubTab == 2) body = BuildSystemJunkSubView();
            else body = BuildSoftwareMoveSubView();

            Grid.SetRow(body, 1);
            rootGrid.Children.Add(body);
            return rootGrid;
        }

        private UIElement BuildInstalledAppsSubView()
        {
            var grid = new Grid();
            grid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
            grid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
            grid.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });

            // Filter & sort toolbar
            var bar = new DockPanel { Margin = new Thickness(0, 0, 0, 10) };
            var rightTools = new StackPanel { Orientation = Orientation.Horizontal };
            rightTools.Children.Add(MakeActionBtn("按名称", _appSortMode == "name" ? "#0F766E" : "#1E293B", "#FFFFFF", delegate { _appSortMode = "name"; RenderActiveTab(); }));
            rightTools.Children.Add(MakeActionBtn("按体积", _appSortMode == "size" ? "#0F766E" : "#1E293B", "#FFFFFF", delegate { _appSortMode = "size"; RenderActiveTab(); }));
            rightTools.Children.Add(MakeActionBtn("按日期", _appSortMode == "date" ? "#0F766E" : "#1E293B", "#FFFFFF", delegate { _appSortMode = "date"; RenderActiveTab(); }));
            rightTools.Children.Add(MakeActionBtn("↻ 重扫", "#1E293B", "#BAE6FD", async delegate { await ReloadInstalledAppsAsync(); }));
            DockPanel.SetDock(rightTools, Dock.Right);
            bar.Children.Add(rightTools);

            int ghostCount = _installedApps.Count(a => a.IsGhostEntry);
            var leftTools = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            leftTools.Children.Add(MakeActionBtn("全部软件", _appFilterMode == "all" ? "#7C3AED" : "#1E293B", "#FFFFFF", delegate { _appFilterMode = "all"; RenderActiveTab(); }));
            leftTools.Children.Add(MakeActionBtn(">100MB 大软件", _appFilterMode == "large" ? "#7C3AED" : "#1E293B", "#FFFFFF", delegate { _appFilterMode = "large"; RenderActiveTab(); }));
            leftTools.Children.Add(MakeActionBtn(
                string.Format("👻 无效空壳 ({0})", ghostCount),
                _appFilterMode == "ghost" ? "#D97706" : (ghostCount > 0 ? "#92400E" : "#1E293B"),
                "#FFFFFF",
                delegate { _appFilterMode = "ghost"; RenderActiveTab(); }));
            if (ghostCount > 0)
            {
                leftTools.Children.Add(MakeActionBtn(
                    _maintBusy ? "⏳ 清理空壳中..." : string.Format("🧹 一键清空全部 {0} 个空壳", ghostCount),
                    _maintBusy ? "#334155" : "#E11D48",
                    "#FFFFFF",
                    async delegate
                {
                    if (_maintBusy) return;
                    var ghosts = _installedApps.Where(a => a.IsGhostEntry).ToList();
                    if (ghosts.Count == 0) return;
                    var ans = MessageBox.Show(this,
                        string.Format("共检测到 {0} 个原程序已不存在的「无效空壳」条目。\n\n是否立即一键清除这些空壳注册表项及指向它们的损坏快捷方式？", ghosts.Count),
                        "一键清空无效空壳", MessageBoxButton.YesNo, MessageBoxImage.Question);
                    if (ans != MessageBoxResult.Yes) return;

                    _maintBusy = true;
                    SetStatus(string.Format("正在后台一键清除 {0} 个无效空壳...", ghosts.Count));
                    RenderActiveTab();
                    try
                    {
                        var r = await UninstallerEngine.RemoveGhostEntriesAsync(ghosts);
                        _maintBusy = false;
                        await ReloadInstalledAppsAsync();
                        string msg = string.Format("空壳清理完成：已彻底清除 {0} 个无效空壳{1}{2}",
                            r.Item1,
                            r.Item3 > 0 ? string.Format("（同步清理 {0} 个坏快捷方式）", r.Item3) : "",
                            r.Item2 > 0 ? string.Format("；另有 {0} 个被内核/驱动锁定或取消授权未删除", r.Item2) : "");
                        SetStatus(msg);
                        if (r.Item2 > 0)
                        {
                            MessageBox.Show(this, msg + "\n\n如刚才在系统权限弹窗(UAC)点了「否」，请重试并点「是」授权。", "空壳清理结果", MessageBoxButton.OK, MessageBoxImage.Information);
                        }
                    }
                    finally
                    {
                        _maintBusy = false;
                    }
                }));
            }
            var cbUwp = new CheckBox
            {
                Content = "包含商店应用 (UWP)",
                IsChecked = _includeUwpApps,
                Foreground = UiTheme.BrushHex("#E2E8F0"),
                FontSize = 11.5,
                VerticalAlignment = VerticalAlignment.Center,
                Margin = new Thickness(8, 0, 0, 0)
            };
            cbUwp.Click += async delegate
            {
                _includeUwpApps = cbUwp.IsChecked == true;
                await ReloadInstalledAppsAsync();
            };
            leftTools.Children.Add(cbUwp);
            bar.Children.Add(leftTools);
            Grid.SetRow(bar, 0);
            grid.Children.Add(bar);

            // Deep Leftover Scan Results Panel (shown after Uninstall or Force Scan!)
            if (_leftoverTargetApp != null)
            {
                var leftCard = new Border
                {
                    CornerRadius = new CornerRadius(16),
                    Background = UiTheme.BrushHex("#1E1B4B", 180),
                    BorderBrush = UiTheme.BrushHex("#A78BFA", 170),
                    BorderThickness = new Thickness(1.2),
                    Padding = new Thickness(14, 10, 14, 10),
                    Margin = new Thickness(0, 0, 0, 10),
                    Effect = UiTheme.CardShadowFor(GlassMode)
                };
                var lsp = new StackPanel();
                var lh = new DockPanel { Margin = new Thickness(0, 0, 0, 6) };
                var closeBtn = MakeActionBtn("关闭结果", "#1E293B", "#CBD5E1", delegate
                {
                    _leftoverTargetApp = null;
                    _leftoverAppStillPresent = false;
                    _leftoverForceMode = false;
                    _leftovers.Clear();
                    RenderActiveTab();
                });
                DockPanel.SetDock(closeBtn, Dock.Right);
                lh.Children.Add(closeBtn);
                lh.Children.Add(new TextBlock
                {
                    Text = string.Format("🔍 「{0}」深度残留扫描结果（发现 {1} 项 · 已选可释放 {2}）",
                        _leftoverTargetApp.DisplayName,
                        _leftovers.Count,
                        FormatUtil.FormatBytes(_leftovers.Where(x => x.Selected).Sum(x => x.SizeBytes))),
                    FontSize = 13, FontWeight = FontWeights.Bold, Foreground = Brushes.White, VerticalAlignment = VerticalAlignment.Center
                });
                lsp.Children.Add(lh);

                if (_leftoverAppStillPresent && !_leftoverTargetApp.IsUwp)
                {
                    var warnBar = new Border
                    {
                        CornerRadius = new CornerRadius(9),
                        Background = UiTheme.BrushHex("#D97706", 55),
                        BorderBrush = UiTheme.BrushHex("#F59E0B", 160),
                        BorderThickness = new Thickness(1),
                        Padding = new Thickness(10, 6, 10, 6),
                        Margin = new Thickness(0, 0, 0, 6)
                    };
                    var wdp = new DockPanel();
                    var capWarnApp = _leftoverTargetApp;
                    var switchForceBtn = MakeActionBtn("💥 改用强力卸载", "#D97706", "#FFFFFF", async delegate
                    {
                        await RunForceUninstallFlowAsync(capWarnApp);
                    });
                    DockPanel.SetDock(switchForceBtn, Dock.Right);
                    wdp.Children.Add(switchForceBtn);
                    wdp.Children.Add(new TextBlock
                    {
                        Text = "⚠ 检测到软件本体仍在（官方卸载可能被取消或拒绝），已自动取消危险项默认勾选；如需绕过官方限制彻底移除，请点右侧「强力卸载」。",
                        FontSize = 11.5, Foreground = UiTheme.BrushHex("#FEF3C7"), TextWrapping = TextWrapping.Wrap, VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 0, 10, 0)
                    });
                    warnBar.Child = wdp;
                    lsp.Children.Add(warnBar);
                }

                if (_leftovers.Count == 0)
                {
                    lsp.Children.Add(new TextBlock { Text = "非常干净！未检测到该软件的残留目录、快捷方式或注册表项。", Foreground = UiTheme.BrushHex("#6EE7B7"), FontSize = 12, Margin = new Thickness(0, 2, 0, 2) });
                }
                else
                {
                    var itemRows = new StackPanel();
                    foreach (var lo in _leftovers)
                    {
                        var item = lo;
                        var r = new DockPanel { Margin = new Thickness(0, 2, 0, 3) };
                        var cb = new CheckBox { IsChecked = item.Selected, VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 0, 8, 0) };
                        cb.Checked += delegate { item.Selected = true; RenderActiveTab(); };
                        cb.Unchecked += delegate { item.Selected = false; RenderActiveTab(); };
                        DockPanel.SetDock(cb, Dock.Left);
                        r.Children.Add(cb);

                        string badge = item.Kind == "dir" ? "残留目录"
                            : item.Kind == "file" ? "残留文件"
                            : item.Kind == "shortcut" ? "快捷方式"
                            : item.Kind == "service" ? "⚙️ 服务"
                            : item.Kind == "reg_run" ? "自启注册表" : "注册表项";
                        string badgeCol = item.Kind == "service" ? "#EA580C"
                            : (item.Kind == "dir" || item.Kind == "file" || item.Kind == "shortcut") ? "#F59E0B" : "#38BDF8";
                        byte badgeAlpha = item.Kind == "service" ? (byte)110 : (byte)55;
                        var tag = new Border
                        {
                            CornerRadius = new CornerRadius(5),
                            Background = UiTheme.BrushHex(badgeCol, badgeAlpha),
                            Padding = new Thickness(6, 1, 6, 1),
                            Margin = new Thickness(0, 0, 8, 0),
                            VerticalAlignment = VerticalAlignment.Center,
                            Child = new TextBlock { Text = badge, FontSize = 10, Foreground = Brushes.White }
                        };
                        DockPanel.SetDock(tag, Dock.Left);
                        r.Children.Add(tag);

                        if ((item.Kind == "dir" || item.Kind == "shortcut") && !string.IsNullOrWhiteSpace(item.Path))
                        {
                            var openBtn = new Button
                            {
                                Content = "📂",
                                ToolTip = "打开所在目录",
                                FontSize = 11,
                                Padding = new Thickness(6, 1, 6, 1),
                                Margin = new Thickness(6, 0, 0, 0),
                                VerticalAlignment = VerticalAlignment.Center,
                                Cursor = Cursors.Hand,
                                Background = UiTheme.BrushHex("#1E293B", 200),
                                Foreground = UiTheme.BrushHex("#FDE68A"),
                                BorderBrush = UiTheme.BrushHex("#F59E0B", 90),
                                BorderThickness = new Thickness(1)
                            };
                            openBtn.Click += delegate
                            {
                                OpenLeftoverPathInExplorer(item);
                            };
                            DockPanel.SetDock(openBtn, Dock.Right);
                            r.Children.Add(openBtn);
                        }

                        if (item.SizeBytes > 0)
                        {
                            var sz = new TextBlock { Text = FormatUtil.FormatBytes(item.SizeBytes), FontSize = 11, Foreground = UiTheme.BrushHex("#6EE7B7"), VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(6, 0, 0, 0) };
                            DockPanel.SetDock(sz, Dock.Right);
                            r.Children.Add(sz);
                        }

                        string displayPath = item.Kind == "reg_run"
                            ? (item.Path + "\\" + item.ValueName)
                            : ((item.Kind.StartsWith("reg_") ? item.Kind.ToUpperInvariant().Replace("REG_", "") + "\\" : "") + item.Path);
                        r.Children.Add(new TextBlock
                        {
                            Text = displayPath + "  （" + item.Reason + "）",
                            FontSize = 11, Foreground = UiTheme.BrushHex("#E2E8F0"), TextTrimming = TextTrimming.CharacterEllipsis, VerticalAlignment = VerticalAlignment.Center
                        });
                        itemRows.Children.Add(r);
                    }
                    lsp.Children.Add(new ScrollViewer { MaxHeight = 160, VerticalScrollBarVisibility = ScrollBarVisibility.Auto, Content = itemRows });

                    int selCnt = _leftovers.Count(x => x.Selected);
                    bool isForceMode = _leftoverForceMode;
                    string cleanBtnText = _maintBusy
                        ? (isForceMode ? "⏳ 正在强力删除选中项..." : "⏳ 正在清理残留...")
                        : (isForceMode
                            ? $"💥 强力彻底删除选中的 {selCnt} 项（永久强删+锁死重启删）"
                            : $"✨ 彻底清理选中的 {selCnt} 项残留（文件送回收站）");
                    var cleanRow = new StackPanel { Orientation = Orientation.Horizontal, Margin = new Thickness(0, 8, 0, 0) };
                    cleanRow.Children.Add(MakeActionBtn(
                        cleanBtnText,
                        (selCnt > 0 && !_maintBusy) ? "#E11D48" : "#334155",
                        "#FFFFFF",
                        async delegate
                    {
                        if (selCnt == 0 || _maintBusy) return;
                        _maintBusy = true;
                        SetStatus(isForceMode
                            ? $"正在后台强力删除 {selCnt} 项（停服务/杀进程/提权强删/锁死写入重启队列）..."
                            : $"正在后台清理 {selCnt} 项软件残留（大目录送回收站），界面保持流畅...");
                        RenderActiveTab();
                        try
                        {
                            var summary = await UninstallerEngine.CleanSelectedLeftoversDetailedAsync(_leftovers, _leftoverTargetApp, _leftoverForceMode);

                            var statusParts = new List<string>
                            {
                                $"已删除 {summary.DeletedCount} 项",
                                $"释放 {FormatUtil.FormatBytes(summary.FreedBytes)}"
                            };
                            if (summary.ServicesStopped > 0) statusParts.Add($"停用服务 {summary.ServicesStopped} 个");
                            if (summary.ProcessesKilled > 0) statusParts.Add($"结束进程 {summary.ProcessesKilled} 个");
                            if (summary.PendingRebootCount > 0) statusParts.Add($"重启后自动删除 {summary.PendingRebootCount} 项");
                            if (summary.FailedCount > 0) statusParts.Add($"失败/拦截 {summary.FailedCount} 项");
                            string statusText = "清理完成：" + string.Join(" · ", statusParts);

                            bool needsReport = summary.RegistryPreservedDueToFileFailure
                                || summary.FailedCount > 0
                                || summary.PendingRebootCount > 0
                                || !string.IsNullOrEmpty(summary.SelfProtectionHint);

                            bool keepRemainingPanel = summary.RegistryPreservedDueToFileFailure
                                || (summary.FailedCount > 0 && summary.PendingRebootCount == 0);

                            if (keepRemainingPanel)
                            {
                                var snapshot = _leftovers.ToList();
                                var remaining = await Task.Run(delegate
                                {
                                    return snapshot.Where(x => LeftoverItemStillExists(x, summary)).ToList();
                                });
                                _leftovers = remaining;
                            }
                            else
                            {
                                _leftoverTargetApp = null;
                                _leftoverAppStillPresent = false;
                                _leftoverForceMode = false;
                                _leftovers.Clear();
                            }

                            _maintBusy = false;
                            await ReloadInstalledAppsAsync();
                            await RefreshDataAsync();
                            SetStatus(statusText);
                            if (keepRemainingPanel && _activeTab == 5 && _maintSubTab == 0)
                            {
                                RenderActiveTab();
                            }

                            if (needsReport)
                            {
                                var report = new System.Text.StringBuilder();
                                report.AppendLine("实际清理统计：");
                                report.AppendLine($"• 已删除项目：{summary.DeletedCount} 项");
                                report.AppendLine($"• 实际释放空间：{FormatUtil.FormatBytes(summary.FreedBytes)}");
                                if (summary.ServicesStopped > 0)
                                    report.AppendLine($"• 已停用/删除关联服务：{summary.ServicesStopped} 个");
                                if (summary.ProcessesKilled > 0)
                                    report.AppendLine($"• 已结束占用进程：{summary.ProcessesKilled} 个");

                                if (summary.PendingRebootCount > 0)
                                {
                                    report.AppendLine();
                                    report.AppendLine($"🕒 已加入「重启电脑后自动删除」队列：{summary.PendingRebootCount} 个被占用文件/目录（重启系统后由 Windows 在自启动前自动清除）");
                                    foreach (var p in summary.PendingRebootPaths.Take(5))
                                        report.AppendLine("  - " + p);
                                    if (summary.PendingRebootPaths.Count > 5)
                                        report.AppendLine($"  … 等共 {summary.PendingRebootPaths.Count} 条记录");
                                }

                                if (summary.RegistryPreservedDueToFileFailure)
                                {
                                    report.AppendLine();
                                    report.AppendLine("⚠️ 防假删保护生效：主安装目录完全未能删除，已保留卸载注册表项，避免软件从列表中消失但文件仍在磁盘。");
                                }

                                if (summary.BlockedPaths.Count > 0)
                                {
                                    report.AppendLine();
                                    report.AppendLine("⛔ 仍被拦截/占用的路径（前 8 项）：");
                                    foreach (var bp in summary.BlockedPaths.Take(8))
                                        report.AppendLine("  - " + bp);
                                    if (summary.BlockedPaths.Count > 8)
                                        report.AppendLine($"  … 等共 {summary.BlockedPaths.Count} 项");
                                }

                                if (!string.IsNullOrEmpty(summary.SelfProtectionHint))
                                {
                                    report.AppendLine("\n🛡️ 检测到安全软件内核自保护：\n" + summary.SelfProtectionHint);
                                }

                                MessageBox.Show(
                                    this,
                                    report.ToString().TrimEnd(),
                                    summary.RegistryPreservedDueToFileFailure || summary.FailedCount > 0 ? "清理结果与拦截明细" : "清理结果（含重启删除队列）",
                                    MessageBoxButton.OK,
                                    summary.RegistryPreservedDueToFileFailure || summary.FailedCount > 0 ? MessageBoxImage.Warning : MessageBoxImage.Information);
                            }
                        }
                        finally
                        {
                            _maintBusy = false;
                        }
                    }));
                    lsp.Children.Add(cleanRow);
                }

                leftCard.Child = lsp;
                Grid.SetRow(leftCard, 1);
                grid.Children.Add(leftCard);
            }

            // Installed apps list
            if (_appsLoading)
            {
                var loading = new TextBlock { Text = "正在扫描本机已安装软件...", Foreground = UiTheme.BrushHex("#BAE6FD"), HorizontalAlignment = HorizontalAlignment.Center, VerticalAlignment = VerticalAlignment.Center };
                Grid.SetRow(loading, 2);
                grid.Children.Add(loading);
                return grid;
            }

            IEnumerable<InstalledAppInfo> filtered = _installedApps;
            if (_appFilterMode == "large") filtered = filtered.Where(a => a.EstimatedSizeBytes >= 100L * 1024L * 1024L);
            else if (_appFilterMode == "ghost") filtered = filtered.Where(a => a.IsGhostEntry);
            if (!string.IsNullOrEmpty(_searchQuery))
            {
                filtered = filtered.Where(a =>
                    (a.DisplayName != null && a.DisplayName.IndexOf(_searchQuery, StringComparison.OrdinalIgnoreCase) >= 0) ||
                    (a.Publisher != null && a.Publisher.IndexOf(_searchQuery, StringComparison.OrdinalIgnoreCase) >= 0));
            }
            if (_appSortMode == "size") filtered = filtered.OrderByDescending(a => a.EstimatedSizeBytes);
            else if (_appSortMode == "date") filtered = filtered.OrderByDescending(a => a.InstallDate ?? "");
            else filtered = filtered.OrderBy(a => a.DisplayName);

            var visible = filtered.ToList();
            bool capped = !_showAllInstalledApps && string.IsNullOrEmpty(_searchQuery) && visible.Count > 60;
            var renderList = capped ? visible.Take(60).ToList() : visible;

            var listStack = new StackPanel();
            listStack.Children.Add(new TextBlock
            {
                Text = capped
                    ? string.Format("共 {0} 款软件（优先展示前 60 款保持丝滑流畅，底部可一键展开全部，或用顶部 🔍 搜索框实时筛选）", visible.Count)
                    : string.Format("共显示 {0} 款软件（可用顶部 🔍 搜索框实时筛选）", visible.Count),
                FontSize = 11.5, Foreground = UiTheme.BrushHex("#CBD5E1"), Margin = new Thickness(2, 0, 0, 8)
            });

            foreach (var appItem in renderList)
            {
                var app = appItem;
                var card = new Border
                {
                    CornerRadius = new CornerRadius(14),
                    Background = UiTheme.CardBg(GlassMode),
                    BorderBrush = UiTheme.JadeCardRim(GlassMode),
                    BorderThickness = new Thickness(1),
                    Padding = new Thickness(12, 8, 12, 8),
                    Margin = new Thickness(0, 0, 0, 7)
                };
                var row = new Grid();
                row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
                row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
                row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

                // App icon (ZERO UI-thread File.Exists + throttled 48x48 extraction!)
                var icoBox = new Border
                {
                    Width = 34, Height = 34, CornerRadius = new CornerRadius(9),
                    Background = UiTheme.BrushHex("#FFFFFF", 22),
                    Margin = new Thickness(0, 0, 10, 0),
                    ClipToBounds = true
                };
                if (app.HasIconFile && !string.IsNullOrEmpty(app.DisplayIcon))
                {
                    var img = new Image { Width = 28, Height = 28, Stretch = Stretch.Uniform };
                    IconService.GetSmallAppIconAsync(app.DisplayIcon).ContinueWith(delegate(Task<BitmapSource> t)
                    {
                        if (t.Status == TaskStatus.RanToCompletion && t.Result != null)
                            Dispatcher.BeginInvoke(System.Windows.Threading.DispatcherPriority.Background, new Action(delegate { img.Source = t.Result; }));
                    });
                    icoBox.Child = img;
                }
                else
                {
                    icoBox.Child = new TextBlock { Text = app.IsUwp ? "🛍" : "📦", FontSize = 16, HorizontalAlignment = HorizontalAlignment.Center, VerticalAlignment = VerticalAlignment.Center };
                }
                Grid.SetColumn(icoBox, 0);
                row.Children.Add(icoBox);

                // Metadata
                var info = new StackPanel { VerticalAlignment = VerticalAlignment.Center };
                var tLine = new StackPanel { Orientation = Orientation.Horizontal };
                tLine.Children.Add(new TextBlock { Text = app.DisplayName, FontSize = 12.5, FontWeight = FontWeights.SemiBold, Foreground = Brushes.White });
                if (!string.IsNullOrEmpty(app.DisplayVersion))
                {
                    tLine.Children.Add(new TextBlock { Text = "  v" + app.DisplayVersion, FontSize = 10.5, Foreground = UiTheme.BrushHex("#7DD3FC"), VerticalAlignment = VerticalAlignment.Center });
                }
                if (app.IsGhostEntry)
                {
                    tLine.Children.Add(new Border
                    {
                        CornerRadius = new CornerRadius(4), Background = UiTheme.BrushHex("#D97706", 190), Padding = new Thickness(5, 1, 5, 1), Margin = new Thickness(6, 0, 0, 0),
                        Child = new TextBlock { Text = "👻 无效空壳", FontSize = 9.5, FontWeight = FontWeights.Bold, Foreground = Brushes.White }
                    });
                }
                if (app.IsUwp)
                {
                    tLine.Children.Add(new Border
                    {
                        CornerRadius = new CornerRadius(4), Background = UiTheme.BrushHex("#8B5CF6", 80), Padding = new Thickness(5, 1, 5, 1), Margin = new Thickness(6, 0, 0, 0),
                        Child = new TextBlock { Text = "UWP", FontSize = 9.5, Foreground = Brushes.White }
                    });
                }
                info.Children.Add(tLine);

                string subInfo = app.IsGhostEntry && !string.IsNullOrEmpty(app.GhostReason)
                    ? (app.GhostReason + "  ·  " + (string.IsNullOrEmpty(app.Publisher) ? "未知发布者" : app.Publisher))
                    : string.Join("  ·  ", new[]
                    {
                        string.IsNullOrEmpty(app.Publisher) ? "未知发布者" : app.Publisher,
                        app.EstimatedSizeBytes > 0 ? FormatUtil.FormatBytes(app.EstimatedSizeBytes) : "未知大小",
                        string.IsNullOrEmpty(app.InstallDate) ? "" : app.InstallDate
                    }.Where(s => !string.IsNullOrEmpty(s)));
                info.Children.Add(new TextBlock { Text = subInfo, FontSize = 10.5, Foreground = UiTheme.BrushHex("#CBD5E1", 190), Margin = new Thickness(0, 2, 0, 0) });
                Grid.SetColumn(info, 1);
                row.Children.Add(info);

                // Action buttons (ZERO UI-thread Directory.Exists!)
                var acts = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(10, 0, 0, 0) };
                if (app.HasInstallDir && !string.IsNullOrEmpty(app.InstallLocation))
                {
                    acts.Children.Add(MakeActionBtn("📂 位置", "#1E293B", "#FDE68A", delegate { Win32Desktop.OpenPath(app.InstallLocation); }));
                }
                acts.Children.Add(MakeActionBtn("🔍 扫残留", "#1E293B", "#BAE6FD", async delegate
                {
                    if (_maintBusy) return;
                    _maintBusy = true;
                    SetStatus("正在后台深度扫描「" + app.DisplayName + "」的目录与注册表残留...");
                    try
                    {
                        _leftoverTargetApp = app;
                        _leftoverForceMode = false;
                        _leftoverAppStillPresent = await Task.Run(delegate { return UninstallerEngine.VerifyAppStillPresent(app); });
                        _leftovers = await UninstallerEngine.ScanLeftoversAsync(app, false);
                        SetStatus(string.Format("扫描完成：「{0}」共发现 {1} 项残留/注册表记录", app.DisplayName, _leftovers.Count));
                    }
                    finally
                    {
                        _maintBusy = false;
                    }
                    RenderActiveTab();
                }));
                if (app.IsGhostEntry)
                {
                    acts.Children.Add(MakeActionBtn("🧹 直接清除空壳", "#D97706", "#FFFFFF", async delegate
                    {
                        if (_maintBusy) return;
                        _maintBusy = true;
                        SetStatus("正在直接清除无效空壳「" + app.DisplayName + "」（如遇系统保护键将弹出一次授权）...");
                        try
                        {
                            var r = await UninstallerEngine.RemoveGhostEntriesAsync(new[] { app });
                            _leftoverTargetApp = app;
                            _leftoverForceMode = true;
                            _leftoverAppStillPresent = false;
                            _leftovers = await UninstallerEngine.ScanLeftoversAsync(app, true);
                            _maintBusy = false;
                            await ReloadInstalledAppsAsync();
                            if (r.Item2 > 0 && r.Item1 == 0)
                            {
                                SetStatus("未能清除空壳「" + app.DisplayName + "」：请在弹出的 UAC 权限框中点「是」授权，或检查是否被安全软件锁定");
                                MessageBox.Show(this,
                                    "未能删除「" + app.DisplayName + "」的系统级注册表空壳。\n\n• 如果刚才在 UAC 授权提示中点了「否」，请重试并点击「是」；\n• 如果仍被拦截，可能是杀毒软件/驱动正在锁死该注册表项。",
                                    "空壳清除受阻", MessageBoxButton.OK, MessageBoxImage.Warning);
                                return;
                            }
                            SetStatus(string.Format("已彻底清除空壳「{0}」{1}", app.DisplayName, _leftovers.Count > 0 ? string.Format("，并检出 {0} 项附加残留", _leftovers.Count) : "！"));
                        }
                        finally
                        {
                            _maintBusy = false;
                        }
                    }));
                }
                else
                {
                    if (!app.IsUwp)
                    {
                        acts.Children.Add(MakeActionBtn("💥 强力卸载", "#B45309", "#FFFFFF", async delegate
                        {
                            await RunForceUninstallFlowAsync(app);
                        }));
                    }
                    acts.Children.Add(MakeActionBtn("🗑 卸载并扫残留", "#991B1B", "#FECACA", async delegate
                    {
                        if (_maintBusy) return;
                        var ans = MessageBox.Show(this,
                            string.Format("确定要卸载「{0}」吗？\n\n卸载完成后 DeskPilot 会自动执行深度残留扫描（残留目录/快捷方式/注册表），由你确认后再安全清理。", app.DisplayName),
                            "软件卸载确认", MessageBoxButton.YesNo, MessageBoxImage.Question);
                        if (ans != MessageBoxResult.Yes) return;
                        _maintBusy = true;
                        Exception launchErr = null;
                        try
                        {
                            SetStatus("正在运行「" + app.DisplayName + "」官方卸载程序（等待卸载窗口完全关闭，主窗口保持响应）...");
                            string msg = await UninstallerEngine.RunOfficialUninstallerAsync(app, false);
                            SetStatus(msg + "，正在后台深度扫描残留...");
                            await Task.Delay(500);
                            _leftoverTargetApp = app;
                            _leftoverForceMode = false;
                            _leftoverAppStillPresent = await Task.Run(delegate { return UninstallerEngine.VerifyAppStillPresent(app); });
                            _leftovers = await UninstallerEngine.ScanLeftoversAsync(app, false);
                            _maintBusy = false;
                            await ReloadInstalledAppsAsync();
                            SetStatus(_leftoverAppStillPresent
                                ? string.Format("检测到「{0}」本体仍在（卸载可能被取消或官方拒绝）；如需强制移除请点上方「💥 改用强力卸载」", app.DisplayName)
                                : string.Format("「{0}」卸载结束，检测到 {1} 项残留可供清理", app.DisplayName, _leftovers.Count));
                        }
                        catch (Exception ex)
                        {
                            launchErr = ex;
                            _maintBusy = false;
                        }
                        finally
                        {
                            _maintBusy = false;
                        }

                        if (launchErr != null)
                        {
                            var cleanAns = MessageBox.Show(this,
                                "原软件卸载程序已不存在或无法启动（" + launchErr.Message + "）。\n\n是否立即直接清除这个空壳并执行强力扫描清理？",
                                "检测到无效空壳", MessageBoxButton.YesNo, MessageBoxImage.Question);
                            if (cleanAns == MessageBoxResult.Yes)
                            {
                                _maintBusy = true;
                                try
                                {
                                    var r = await UninstallerEngine.RemoveGhostEntriesAsync(new[] { app });
                                    _leftoverTargetApp = app;
                                    _leftoverForceMode = true;
                                    _leftoverAppStillPresent = false;
                                    _leftovers = await UninstallerEngine.ScanLeftoversAsync(app, true);
                                    _maintBusy = false;
                                    await ReloadInstalledAppsAsync();
                                    SetStatus(r.Item1 > 0
                                        ? "已彻底清除空壳「" + app.DisplayName + "」！"
                                        : "空壳清除未完成，请确认 UAC 权限授权后重试");
                                }
                                finally
                                {
                                    _maintBusy = false;
                                }
                            }
                        }
                    }));
                }
                Grid.SetColumn(acts, 2);
                row.Children.Add(acts);

                card.Child = row;
                listStack.Children.Add(card);
            }

            if (capped)
            {
                var showMoreBtn = MakeActionBtn(string.Format("展开显示全部 {0} 款软件", visible.Count), "#0284C7", "#FFFFFF", delegate
                {
                    _showAllInstalledApps = true;
                    RenderActiveTab();
                });
                showMoreBtn.HorizontalAlignment = HorizontalAlignment.Center;
                showMoreBtn.Margin = new Thickness(0, 6, 0, 10);
                listStack.Children.Add(showMoreBtn);
            }

            var scroll = new ScrollViewer { VerticalScrollBarVisibility = ScrollBarVisibility.Auto, Content = listStack };
            Grid.SetRow(scroll, 2);
            grid.Children.Add(scroll);
            return grid;
        }

        private async Task RunForceUninstallFlowAsync(InstalledAppInfo app)
        {
            if (app == null || _maintBusy) return;
            _maintBusy = true;
            SetStatus("正在分析「" + app.DisplayName + "」的独立安装目录、关联服务与占用进程...");
            string inferredDir = null;
            List<Tuple<int, string, string>> runningProcs = null;
            List<string> relatedServices = null;
            try
            {
                inferredDir = await Task.Run(delegate { return UninstallerEngine.InferSafeAppDirectory(app); });
                runningProcs = await Task.Run(delegate { return UninstallerEngine.FindRunningAppProcesses(app); });
                if (!string.IsNullOrEmpty(inferredDir))
                {
                    relatedServices = await Task.Run(delegate { return UninstallerEngine.FindServicesInDirectory(inferredDir); });
                }
            }
            finally
            {
                _maintBusy = false;
            }

            int procCount = runningProcs != null ? runningProcs.Count : 0;
            int svcCount = relatedServices != null ? relatedServices.Count : 0;

            var sb = new System.Text.StringBuilder();
            sb.AppendFormat("确定要对「{0}」执行【💥 强力卸载】吗？\n\n", app.DisplayName);
            if (!string.IsNullOrEmpty(inferredDir))
                sb.AppendFormat("• 推断安装目录：{0}\n", inferredDir);
            else
                sb.AppendLine("• 推断安装目录：未推断到专属安装目录（仅清理应用数据、快捷方式、服务与注册表）");

            if (procCount > 0)
            {
                var names = runningProcs.Select(p => p.Item2 + " (PID " + p.Item1 + ")").Take(6).ToArray();
                sb.AppendFormat("• 发现运行中进程：{0} 个（{1}{2}）\n",
                    procCount, string.Join(", ", names), procCount > 6 ? " 等" : "");
            }
            else
            {
                sb.AppendLine("• 发现运行中进程：0 个");
            }

            if (svcCount > 0)
            {
                var svcNames = relatedServices.Take(6).ToArray();
                sb.AppendFormat("• 发现关联 Windows 服务：{0} 个（{1}{2}）\n",
                    svcCount, string.Join(", ", svcNames), svcCount > 6 ? " 等" : "");
            }
            else
            {
                sb.AppendLine("• 发现关联 Windows 服务：0 个");
            }

            sb.AppendLine("\n执行说明：");
            sb.AppendLine("• 强力卸载将按顺序执行：停用并删除关联服务 → 结束占用进程 → 提权接管所有权并直接永久强删选中目录（不走回收站）→ 对锁死文件写入重启后自动删除队列。");
            sb.AppendLine("• 防假删保护：若主安装目录被内核自保护彻底拦截，绝不会假删卸载注册表项，确保所见即所得。");
            sb.AppendLine("\n下一步将列出全部待删项目由你复核后执行强力删除。");

            var ans = MessageBox.Show(this, sb.ToString(), "💥 强力卸载确认", MessageBoxButton.YesNo, MessageBoxImage.Warning);
            if (ans != MessageBoxResult.Yes) return;

            _maintBusy = true;
            try
            {
                int resistantProcs = 0;
                if (runningProcs != null && runningProcs.Count > 0)
                {
                    SetStatus(string.Format("正在结束「{0}」的 {1} 个占用进程...", app.DisplayName, runningProcs.Count));
                    var killRes = await UninstallerEngine.TerminateAppProcessesAsync(runningProcs.Select(p => p.Item1));
                    if (killRes != null && killRes.Item2 > 0)
                    {
                        resistantProcs = killRes.Item2;
                        SetStatus(string.Format("已结束 {0} 个进程，另有 {1} 个抗拒/高权限进程未能提前结束（将在提权强删阶段继续处理）...", killRes.Item1, resistantProcs));
                    }
                    await Task.Delay(350);
                }

                SetStatus("正在深度扫描「" + app.DisplayName + "」的目录、关联服务、快捷方式、自启项与注册表...");
                _leftoverTargetApp = app;
                _leftoverForceMode = true;
                _leftoverAppStillPresent = false;
                _leftovers = await UninstallerEngine.ScanLeftoversAsync(app, true);
                string resistantNote = resistantProcs > 0
                    ? string.Format("（注意：仍有 {0} 个受保护进程未能提前结束，强删时将提权处理）", resistantProcs)
                    : "";
                SetStatus(string.Format("强力扫描完成：「{0}」共定位 {1} 项{2}，请核对上方勾选后点「强力彻底删除」", app.DisplayName, _leftovers.Count, resistantNote));
            }
            finally
            {
                _maintBusy = false;
            }
            if (_activeTab == 5 && _maintSubTab == 0) RenderActiveTab();
        }

        private void OpenLeftoverPathInExplorer(LeftoverItem item)
        {
            if (item == null || string.IsNullOrWhiteSpace(item.Path)) return;
            try
            {
                if (item.Kind == "dir")
                {
                    if (!System.IO.Directory.Exists(item.Path))
                    {
                        SetStatus("目录已不存在：" + item.Path);
                        return;
                    }
                    System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo("explorer.exe", "\"" + item.Path + "\"")
                    {
                        UseShellExecute = true
                    });
                }
                else if (item.Kind == "shortcut")
                {
                    if (System.IO.File.Exists(item.Path))
                    {
                        System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo("explorer.exe", "/select,\"" + item.Path + "\"")
                        {
                            UseShellExecute = true
                        });
                    }
                    else
                    {
                        string parent = System.IO.Path.GetDirectoryName(item.Path);
                        if (!string.IsNullOrEmpty(parent) && System.IO.Directory.Exists(parent))
                        {
                            System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo("explorer.exe", "\"" + parent + "\"")
                            {
                                UseShellExecute = true
                            });
                        }
                        else
                        {
                            SetStatus("快捷方式及所在目录已不存在：" + item.Path);
                        }
                    }
                }
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("MainWindow.Maintenance.OpenLeftoverPathInExplorer", diagEx);
                SetStatus("无法打开目录：" + diagEx.Message);
            }
        }

        private static bool LeftoverItemStillExists(LeftoverItem item, CleanupExecutionSummary summary)
        {
            if (item == null) return false;
            try
            {
                if (item.IsUninstallRegistryKey && summary != null && summary.RegistryPreservedDueToFileFailure)
                    return true;

                switch (item.Kind)
                {
                    case "dir":
                        return !string.IsNullOrEmpty(item.Path) && System.IO.Directory.Exists(item.Path);
                    case "file":
                    case "shortcut":
                        return !string.IsNullOrEmpty(item.Path) && System.IO.File.Exists(item.Path);
                    case "service":
                        if (string.IsNullOrEmpty(item.Path)) return false;
                        using (var svcKey = Microsoft.Win32.Registry.LocalMachine.OpenSubKey(@"SYSTEM\CurrentControlSet\Services\" + item.Path))
                            return svcKey != null;
                    case "reg_hkcu":
                        if (string.IsNullOrEmpty(item.Path)) return false;
                        using (var k = Microsoft.Win32.Registry.CurrentUser.OpenSubKey(item.Path))
                            return k != null;
                    case "reg_hklm":
                        if (string.IsNullOrEmpty(item.Path)) return false;
                        using (var baseKey = Microsoft.Win32.RegistryKey.OpenBaseKey(Microsoft.Win32.RegistryHive.LocalMachine, Microsoft.Win32.RegistryView.Registry64))
                        using (var k = baseKey.OpenSubKey(item.Path))
                            return k != null;
                    case "reg_hklm32":
                        if (string.IsNullOrEmpty(item.Path)) return false;
                        using (var baseKey = Microsoft.Win32.RegistryKey.OpenBaseKey(Microsoft.Win32.RegistryHive.LocalMachine, Microsoft.Win32.RegistryView.Registry32))
                        using (var k = baseKey.OpenSubKey(item.Path))
                            return k != null;
                    case "reg_run":
                        if (string.IsNullOrEmpty(item.Path) || string.IsNullOrEmpty(item.ValueName)) return false;
                        if (item.Path.StartsWith("HKCU\\", StringComparison.OrdinalIgnoreCase))
                        {
                            using (var k = Microsoft.Win32.Registry.CurrentUser.OpenSubKey(item.Path.Substring(5)))
                                return k != null && k.GetValue(item.ValueName) != null;
                        }
                        if (item.Path.StartsWith("HKLM\\", StringComparison.OrdinalIgnoreCase))
                        {
                            using (var baseKey = Microsoft.Win32.RegistryKey.OpenBaseKey(Microsoft.Win32.RegistryHive.LocalMachine, Microsoft.Win32.RegistryView.Registry64))
                            using (var k = baseKey.OpenSubKey(item.Path.Substring(5)))
                                return k != null && k.GetValue(item.ValueName) != null;
                        }
                        if (item.Path.StartsWith("HKLM32\\", StringComparison.OrdinalIgnoreCase))
                        {
                            using (var baseKey = Microsoft.Win32.RegistryKey.OpenBaseKey(Microsoft.Win32.RegistryHive.LocalMachine, Microsoft.Win32.RegistryView.Registry32))
                            using (var k = baseKey.OpenSubKey(item.Path.Substring(7)))
                                return k != null && k.GetValue(item.ValueName) != null;
                        }
                        return true;
                    default:
                        return true;
                }
            }
            catch
            {
                return true;
            }
        }

        private void TryRelaunchAsAdmin()
        {
            try
            {
                string exePath = System.Diagnostics.Process.GetCurrentProcess().MainModule.FileName;
                if (_onExitApp != null) _onExitApp();
                System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo(exePath)
                {
                    UseShellExecute = true,
                    Verb = "runas"
                });
            }
            catch (Exception diagEx) { DiagLog.Swallow("MainWindow.Maintenance.TryRelaunchAsAdmin", diagEx); }
        }

        private UIElement BuildStartupManagerSubView()
        {
            var stack = new StackPanel { HorizontalAlignment = HorizontalAlignment.Stretch };

            // DeskPilot 1-click Auto-Start Hero Card
            bool dpAuto = UninstallerEngine.IsDeskPilotAutoStartEnabled();
            var dpCard = new Border
            {
                CornerRadius = new CornerRadius(18),
                Background = UiTheme.CardBg(GlassMode),
                BorderBrush = dpAuto ? (Brush)UiTheme.JadeCardRim(GlassMode) : UiTheme.BrushHex("#FFFFFF", 48),
                BorderThickness = new Thickness(1.2),
                Effect = UiTheme.CardShadowFor(GlassMode),
                Padding = new Thickness(16, 12, 16, 12),
                Margin = new Thickness(0, 0, 0, 14)
            };
            var dpDock = new DockPanel();
            var dpToggle = MakeActionBtn(dpAuto ? "✓ 已开启开机静默自启（点击关闭）" : "🚀 开启 DeskPilot 开机静默自启", dpAuto ? "#0F766E" : "#0284C7", "#FFFFFF", async delegate
            {
                try
                {
                    bool ok = UninstallerEngine.SetDeskPilotAutoStart(!dpAuto);
                    if (ok)
                    {
                        _startupEntries = await UninstallerEngine.ScanStartupEntriesAsync();
                        SetStatus(!dpAuto ? "已设置 DeskPilot 开机自动静默启动到系统托盘" : "已取消 DeskPilot 开机自启");
                        if (_activeTab == 5 && _maintSubTab == 1) RenderActiveTab();
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("MainWindow.Maintenance.BuildStartupManagerSubView", diagEx); }
            });
            DockPanel.SetDock(dpToggle, Dock.Right);
            dpDock.Children.Add(dpToggle);

            var dpLeft = new StackPanel();
            dpLeft.Children.Add(new TextBlock { Text = "✨ DeskPilot 开机自动守护（重启自动接管透明任务栏 + 倒影 Dock + 分区框）", FontSize = 13.5, FontWeight = FontWeights.Bold, Foreground = Brushes.White });
            dpLeft.Children.Add(new TextBlock { Text = "开启后会以 --tray 静默模式随系统启动，不弹主窗口，0% 空闲占用。", FontSize = 11, Foreground = UiTheme.BrushHex("#CBD5E1"), Margin = new Thickness(0, 3, 0, 0) });
            dpDock.Children.Add(dpLeft);
            dpCard.Child = dpDock;
            stack.Children.Add(dpCard);

            // Startup items header
            var sh = new DockPanel { Margin = new Thickness(0, 0, 0, 8) };
            var refBtn = MakeActionBtn("↻ 刷新启动项", "#1E293B", "#BAE6FD", async delegate
            {
                try
                {
                    _startupEntries = await UninstallerEngine.ScanStartupEntriesAsync();
                    if (_activeTab == 5 && _maintSubTab == 1) RenderActiveTab();
                }
                catch (Exception diagEx) { DiagLog.Swallow("MainWindow.Maintenance.BuildStartupManagerSubView", diagEx); }
            });
            DockPanel.SetDock(refBtn, Dock.Right);
            sh.Children.Add(refBtn);
            sh.Children.Add(new TextBlock
            {
                Text = string.Format("Windows 开机自启项列表（共 {0} 项 · 红色表示目标文件已丢失）", _startupEntries.Count),
                FontSize = 13, FontWeight = FontWeights.SemiBold, Foreground = Brushes.White, VerticalAlignment = VerticalAlignment.Center
            });
            stack.Children.Add(sh);

            foreach (var st in _startupEntries)
            {
                var entry = st;
                var card = new Border
                {
                    CornerRadius = new CornerRadius(14),
                    Background = UiTheme.CardBg(GlassMode),
                    BorderBrush = entry.TargetMissing ? (Brush)UiTheme.BrushHex("#FB7185", 160) : UiTheme.JadeCardRim(GlassMode),
                    BorderThickness = new Thickness(1),
                    Padding = new Thickness(12, 8, 12, 8),
                    Margin = new Thickness(0, 0, 0, 7)
                };
                var dp = new DockPanel();
                var btns = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
                if (!entry.TargetMissing && !string.IsNullOrEmpty(entry.ResolvedExe))
                {
                    btns.Children.Add(MakeActionBtn("定位", "#1E293B", "#FDE68A", delegate { Win32Desktop.RevealInExplorer(entry.ResolvedExe); }));
                }
                btns.Children.Add(MakeActionBtn("禁用移除", "#991B1B", "#FECACA", async delegate
                {
                    try
                    {
                        if (MessageBox.Show(this, "确定要禁用/移除开机启动项「" + entry.Name + "」吗？", "确认移除自启项", MessageBoxButton.YesNo, MessageBoxImage.Question) != MessageBoxResult.Yes) return;
                        if (UninstallerEngine.RemoveStartupEntry(entry))
                        {
                            _startupEntries = await UninstallerEngine.ScanStartupEntriesAsync();
                            SetStatus("已禁用并移除开机自启项：" + entry.Name);
                            if (_activeTab == 5 && _maintSubTab == 1) RenderActiveTab();
                        }
                        else
                        {
                            MessageBox.Show(this, "移除失败，可能需要以管理员身份运行 DeskPilot。", "权限提示", MessageBoxButton.OK, MessageBoxImage.Warning);
                        }
                    }
                    catch (Exception diagEx) { DiagLog.Swallow("MainWindow.Maintenance.BuildStartupManagerSubView", diagEx); }
                }));
                DockPanel.SetDock(btns, Dock.Right);
                dp.Children.Add(btns);

                var info = new StackPanel { Margin = new Thickness(0, 0, 12, 0) };
                var line1 = new StackPanel { Orientation = Orientation.Horizontal };
                line1.Children.Add(new Border
                {
                    CornerRadius = new CornerRadius(5),
                    Background = UiTheme.BrushHex(entry.TargetMissing ? "#E11D48" : "#0284C7", 80),
                    Padding = new Thickness(6, 1, 6, 1),
                    Margin = new Thickness(0, 0, 8, 0),
                    Child = new TextBlock { Text = entry.TargetMissing ? "目标已丢失" : entry.SourceLabel, FontSize = 10, Foreground = Brushes.White }
                });
                line1.Children.Add(new TextBlock { Text = entry.Name, FontSize = 12.5, FontWeight = FontWeights.SemiBold, Foreground = Brushes.White });
                info.Children.Add(line1);
                info.Children.Add(new TextBlock { Text = entry.Command, FontSize = 10.5, Foreground = UiTheme.BrushHex("#CBD5E1", 185), TextTrimming = TextTrimming.CharacterEllipsis, MaxWidth = 580, Margin = new Thickness(0, 3, 0, 0) });
                dp.Children.Add(info);

                card.Child = dp;
                stack.Children.Add(card);
            }

            return new ScrollViewer { VerticalScrollBarVisibility = ScrollBarVisibility.Auto, Content = stack };
        }
    }
}
