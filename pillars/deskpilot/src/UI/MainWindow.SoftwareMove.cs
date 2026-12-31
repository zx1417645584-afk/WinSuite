using System;
using System.Collections.Generic;
using System.Linq;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Media;
using System.Windows.Media.Imaging;

namespace DeskPilot
{
    public partial class MainWindow
    {
        private async Task ReloadSoftwareMoveAsync()
        {
            CancelMaintenanceScan();
            using (var scan = new System.Threading.CancellationTokenSource())
            {
                _maintenanceScan = scan;
                _moveLoading = true;
                RenderActiveTab();
                SetStatus("正在扫描 C 盘可安全搬家的大体积软件与磁盘容量...");
                try
                {
                    var res = await SoftwareMoveEngine.ScanMovableAppsAsync(_installedApps, scan.Token);
                    scan.Token.ThrowIfCancellationRequested();
                    _movableApps = res.Item1;
                    _movedRecords = res.Item2;
                    _moveDrives = res.Item3;
                    _moveLoaded = true;

                    // Pick default non-system drive with the most free space
                    var nonSys = _moveDrives
                        .Where(d => !d.IsSystemDrive)
                        .OrderByDescending(d => d.FreeBytes)
                        .ToList();
                    if (string.IsNullOrEmpty(_selectedMoveDrive) ||
                        !nonSys.Any(d => string.Equals(d.RootPath, _selectedMoveDrive, StringComparison.OrdinalIgnoreCase)))
                    {
                        _selectedMoveDrive = nonSys.Count > 0 ? nonSys[0].RootPath : "";
                    }

                    long totalMovable = _movableApps.Sum(a => a.SizeBytes);
                    SetStatus(string.Format("共发现 {0} 款可搬家软件（合计 {1}），已搬家记录 {2} 条",
                        _movableApps.Count, FormatUtil.FormatBytes(totalMovable), _movedRecords.Count));
                }
                catch (OperationCanceledException)
                {
                }
                catch (Exception ex)
                {
                    SetStatus("软件搬家扫描失败：" + ex.Message);
                }
                finally
                {
                    if (_maintenanceScan == scan)
                    {
                        _maintenanceScan = null;
                        _moveLoading = false;
                        if (_activeTab == 5 && _maintSubTab == 3) RenderActiveTab();
                    }
                }
            }
        }

        private UIElement BuildSoftwareMoveSubView()
        {
            var stack = new StackPanel { HorizontalAlignment = HorizontalAlignment.Stretch };

            var sysDrive = _moveDrives.FirstOrDefault(d => d.IsSystemDrive);
            var targetDrives = _moveDrives.Where(d => !d.IsSystemDrive).OrderBy(d => d.RootPath).ToList();

            // 1. Hero summary card: System drive gauge + Target drive selector
            var hero = new Border
            {
                CornerRadius = new CornerRadius(18),
                Background = UiTheme.CardBg(GlassMode),
                BorderBrush = UiTheme.JadeCardRim(GlassMode),
                BorderThickness = new Thickness(1.2),
                Effect = UiTheme.CardShadowFor(GlassMode),
                Padding = new Thickness(16, 12, 16, 12),
                Margin = new Thickness(0, 0, 0, 12)
            };
            var heroStack = new StackPanel();
            var topRow = new DockPanel { Margin = new Thickness(0, 0, 0, 8) };
            var rescanBtn = MakeActionBtn(_moveLoading ? "⏳ 扫描中..." : "↻ 重新扫描", "#0284C7", "#FFFFFF", async delegate
            {
                if (_moveBusy || _moveLoading) return;
                await ReloadSoftwareMoveAsync();
            });
            DockPanel.SetDock(rescanBtn, Dock.Right);
            topRow.Children.Add(rescanBtn);

            string sysInfo = sysDrive != null
                ? string.Format("系统盘 ({0}) 剩余 {1} / 总计 {2}",
                    sysDrive.RootPath.TrimEnd('\\'), FormatUtil.FormatBytes(sysDrive.FreeBytes), FormatUtil.FormatBytes(sysDrive.TotalBytes))
                : "软件搬家 · 无损释放系统盘空间";
            var titleStack = new StackPanel();
            titleStack.Children.Add(new TextBlock
            {
                Text = "🚚 软件无损搬家（C 盘减负 · NTFS 目录联接 + 随时一键回退）",
                FontSize = 14,
                FontWeight = FontWeights.Bold,
                Foreground = UiTheme.FgPrimary(GlassMode)
            });
            titleStack.Children.Add(new TextBlock
            {
                Text = sysInfo + "  ·  自动屏蔽系统组件、驱动、杀毒与 DeskPilot 自身，全量校验通过后才切换，失败 100% 自动回滚。",
                FontSize = 11,
                Foreground = UiTheme.FgSecondary(GlassMode),
                TextWrapping = TextWrapping.Wrap,
                Margin = new Thickness(0, 3, 0, 0)
            });
            topRow.Children.Add(titleStack);
            heroStack.Children.Add(topRow);

            // Target drive selector pills
            if (targetDrives.Count == 0)
            {
                heroStack.Children.Add(new Border
                {
                    CornerRadius = new CornerRadius(10),
                    Background = UiTheme.BrushHex("#D97706", 45),
                    BorderBrush = UiTheme.BrushHex("#F59E0B", 140),
                    BorderThickness = new Thickness(1),
                    Padding = new Thickness(10, 7, 10, 7),
                    Child = new TextBlock
                    {
                        Text = "⚠ 当前仅检测到单个本地固定分区（无 D:/E: 等其他非系统盘），无法跨盘搬家；若插接固定分区后可点右上角重新扫描。",
                        FontSize = 11.5,
                        Foreground = UiTheme.FgPrimary(GlassMode),
                        TextWrapping = TextWrapping.Wrap
                    }
                });
            }
            else
            {
                var driveRow = new WrapPanel { Orientation = Orientation.Horizontal };
                driveRow.Children.Add(new TextBlock
                {
                    Text = "目标迁移磁盘：",
                    FontSize = 11.5,
                    FontWeight = FontWeights.SemiBold,
                    Foreground = UiTheme.FgSecondary(GlassMode),
                    VerticalAlignment = VerticalAlignment.Center,
                    Margin = new Thickness(0, 0, 8, 4)
                });
                foreach (var drv in targetDrives)
                {
                    var capDrv = drv;
                    bool sel = string.Equals(capDrv.RootPath, _selectedMoveDrive, StringComparison.OrdinalIgnoreCase);
                    string label = string.Format("💾 {0} {1}（可用 {2}）",
                        capDrv.RootPath.TrimEnd('\\'),
                        capDrv.VolumeLabel,
                        FormatUtil.FormatBytes(capDrv.FreeBytes));
                    var dBtn = MakeActionBtn(label, sel ? "#0F766E" : "#1E293B", sel ? "#FFFFFF" : "#CBD5E1", delegate
                    {
                        if (_moveBusy) return;
                        _selectedMoveDrive = capDrv.RootPath;
                        RenderActiveTab();
                    });
                    dBtn.Margin = new Thickness(0, 0, 6, 4);
                    driveRow.Children.Add(dBtn);
                }
                heroStack.Children.Add(driveRow);
            }

            hero.Child = heroStack;
            stack.Children.Add(hero);

            if (_moveLoading)
            {
                stack.Children.Add(new TextBlock
                {
                    Text = "正在并行计算系统盘已安装软件体积与可迁移性...",
                    Foreground = UiTheme.FgAccent(GlassMode),
                    FontSize = 12.5,
                    Margin = new Thickness(4, 18, 0, 0)
                });
                return stack;
            }

            // 2. Already Moved Software section (with 1-click Undo!)
            if (_movedRecords.Count > 0)
            {
                long freedTotal = _movedRecords.Sum(r => r.SizeBytes);
                stack.Children.Add(new TextBlock
                {
                    Text = string.Format("✅ 已搬家软件（共 {0} 款 · 已为原盘减负 {1} · 随时可一键还原回原盘）",
                        _movedRecords.Count, FormatUtil.FormatBytes(freedTotal)),
                    FontSize = 12.5,
                    FontWeight = FontWeights.Bold,
                    Foreground = UiTheme.FgSuccess(GlassMode),
                    Margin = new Thickness(2, 2, 0, 8)
                });

                foreach (var recItem in _movedRecords)
                {
                    var rec = recItem;
                    var card = new Border
                    {
                        CornerRadius = new CornerRadius(14),
                        Background = UiTheme.CardBg(GlassMode),
                        BorderBrush = rec.JunctionHealthy ? (Brush)UiTheme.JadeCardRim(GlassMode) : UiTheme.BrushHex("#F59E0B", 160),
                        BorderThickness = new Thickness(1),
                        Padding = new Thickness(12, 9, 12, 9),
                        Margin = new Thickness(0, 0, 0, 7)
                    };
                    var dp = new DockPanel();
                    var acts = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(8, 0, 0, 0) };
                    acts.Children.Add(MakeActionBtn("📂 现位置", "#1E293B", "#FDE68A", delegate { Win32Desktop.OpenPath(rec.TargetDir); }));
                    acts.Children.Add(MakeActionBtn(
                        _moveBusy ? "⏳ 处理中..." : "↩ 一键回退原盘",
                        (_moveBusy || !rec.JunctionHealthy) ? "#334155" : "#D97706",
                        "#FFFFFF",
                        async delegate
                    {
                        if (_moveBusy || !rec.JunctionHealthy) return;
                        await RunUndoSoftwareMoveFlowAsync(rec);
                    }));
                    DockPanel.SetDock(acts, Dock.Right);
                    dp.Children.Add(acts);

                    var info = new StackPanel { VerticalAlignment = VerticalAlignment.Center };
                    var tLine = new StackPanel { Orientation = Orientation.Horizontal };
                    tLine.Children.Add(new TextBlock
                    {
                        Text = rec.AppName,
                        FontSize = 12.5,
                        FontWeight = FontWeights.SemiBold,
                        Foreground = UiTheme.FgPrimary(GlassMode)
                    });
                    tLine.Children.Add(new TextBlock
                    {
                        Text = "  ·  " + FormatUtil.FormatBytes(rec.SizeBytes),
                        FontSize = 11.5,
                        FontWeight = FontWeights.Bold,
                        Foreground = UiTheme.FgSuccess(GlassMode),
                        VerticalAlignment = VerticalAlignment.Center
                    });
                    if (!rec.JunctionHealthy)
                    {
                        tLine.Children.Add(new Border
                        {
                            CornerRadius = new CornerRadius(4),
                            Background = UiTheme.BrushHex("#E11D48", 170),
                            Padding = new Thickness(5, 1, 5, 1),
                            Margin = new Thickness(6, 0, 0, 0),
                            Tag = "KeepOverWallpaper",
                            Child = new TextBlock { Text = "联接已变更", FontSize = 9.5, Foreground = Brushes.White }
                        });
                    }
                    info.Children.Add(tLine);
                    info.Children.Add(new TextBlock
                    {
                        Text = rec.SourceDir + "  ⇄  " + rec.TargetDir,
                        FontSize = 10.5,
                        Foreground = UiTheme.FgSecondary(GlassMode),
                        TextTrimming = TextTrimming.CharacterEllipsis,
                        Margin = new Thickness(0, 2, 0, 0)
                    });
                    dp.Children.Add(info);
                    card.Child = dp;
                    stack.Children.Add(card);
                }
            }

            // 3. Movable Software list on C drive (filtered by search box)
            IEnumerable<MovableAppInfo> visibleQuery = _movableApps;
            if (!string.IsNullOrEmpty(_searchQuery))
            {
                visibleQuery = visibleQuery.Where(a =>
                    (a.DisplayName != null && a.DisplayName.IndexOf(_searchQuery, StringComparison.OrdinalIgnoreCase) >= 0) ||
                    (a.Publisher != null && a.Publisher.IndexOf(_searchQuery, StringComparison.OrdinalIgnoreCase) >= 0) ||
                    (a.SourceDir != null && a.SourceDir.IndexOf(_searchQuery, StringComparison.OrdinalIgnoreCase) >= 0));
            }
            var visibleApps = visibleQuery.ToList();

            stack.Children.Add(new TextBlock
            {
                Text = string.Format("📦 系统盘可搬家大软件（共 {0} 款，按占用体积降序 · 可用顶部 🔍 搜索筛选）", visibleApps.Count),
                FontSize = 12.5,
                FontWeight = FontWeights.Bold,
                Foreground = UiTheme.FgAccent(GlassMode),
                Margin = new Thickness(2, 8, 0, 8)
            });

            if (visibleApps.Count == 0)
            {
                stack.Children.Add(new TextBlock
                {
                    Text = "未发现符合条件的可安全搬家大软件（系统组件、安全软件、UWP 与小体积工具已自动排除）。",
                    FontSize = 12,
                    Foreground = UiTheme.FgSecondary(GlassMode),
                    Margin = new Thickness(4, 6, 0, 0)
                });
            }
            else
            {
                string shortTarget = !string.IsNullOrEmpty(_selectedMoveDrive) ? _selectedMoveDrive.TrimEnd('\\') : "";
                foreach (var appItem in visibleApps)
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

                    var icoBox = new Border
                    {
                        Width = 34,
                        Height = 34,
                        CornerRadius = new CornerRadius(9),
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
                        icoBox.Child = new TextBlock { Text = "📦", FontSize = 16, HorizontalAlignment = HorizontalAlignment.Center, VerticalAlignment = VerticalAlignment.Center };
                    }
                    Grid.SetColumn(icoBox, 0);
                    row.Children.Add(icoBox);

                    var info = new StackPanel { VerticalAlignment = VerticalAlignment.Center };
                    var tLine = new StackPanel { Orientation = Orientation.Horizontal };
                    tLine.Children.Add(new TextBlock
                    {
                        Text = app.DisplayName,
                        FontSize = 12.5,
                        FontWeight = FontWeights.SemiBold,
                        Foreground = UiTheme.FgPrimary(GlassMode)
                    });
                    tLine.Children.Add(new TextBlock
                    {
                        Text = "  ·  " + FormatUtil.FormatBytes(app.SizeBytes),
                        FontSize = 11.5,
                        FontWeight = FontWeights.Bold,
                        Foreground = UiTheme.FgSuccess(GlassMode),
                        VerticalAlignment = VerticalAlignment.Center
                    });
                    if (app.RequiresAdmin && !UninstallerEngine.IsRunningAsAdministrator())
                    {
                        tLine.Children.Add(new Border
                        {
                            CornerRadius = new CornerRadius(4),
                            Background = UiTheme.BrushHex("#7C3AED", 150),
                            Padding = new Thickness(5, 1, 5, 1),
                            Margin = new Thickness(6, 0, 0, 0),
                            Tag = "KeepOverWallpaper",
                            Child = new TextBlock { Text = "需授权", FontSize = 9.5, Foreground = Brushes.White }
                        });
                    }
                    info.Children.Add(tLine);
                    info.Children.Add(new TextBlock
                    {
                        Text = app.SourceDir + (string.IsNullOrEmpty(app.Publisher) ? "" : ("  ·  " + app.Publisher)),
                        FontSize = 10.5,
                        Foreground = UiTheme.FgSecondary(GlassMode),
                        TextTrimming = TextTrimming.CharacterEllipsis,
                        Margin = new Thickness(0, 2, 0, 0)
                    });
                    Grid.SetColumn(info, 1);
                    row.Children.Add(info);

                    var acts = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(10, 0, 0, 0) };
                    acts.Children.Add(MakeActionBtn("📂", "#1E293B", "#FDE68A", delegate { Win32Desktop.OpenPath(app.SourceDir); }));
                    bool canMove = !_moveBusy && !string.IsNullOrEmpty(shortTarget);
                    acts.Children.Add(MakeActionBtn(
                        _moveBusy ? "⏳ 搬家中..." : (string.IsNullOrEmpty(shortTarget) ? "无可用目标盘" : ("🚚 搬家到 " + shortTarget)),
                        canMove ? "#0284C7" : "#334155",
                        "#FFFFFF",
                        async delegate
                    {
                        if (!canMove) return;
                        await RunSoftwareMoveFlowAsync(app, _selectedMoveDrive);
                    }));
                    Grid.SetColumn(acts, 2);
                    row.Children.Add(acts);

                    card.Child = row;
                    stack.Children.Add(card);
                }
            }

            return new ScrollViewer { VerticalScrollBarVisibility = ScrollBarVisibility.Auto, Content = stack };
        }

        private async Task RunSoftwareMoveFlowAsync(MovableAppInfo app, string targetDriveRoot)
        {
            if (app == null || _moveBusy || string.IsNullOrEmpty(targetDriveRoot)) return;

            _moveBusy = true;
            SetStatus("正在检测「" + app.DisplayName + "」的占用进程...");
            List<Tuple<int, string, string>> running;
            try
            {
                running = await Task.Run(delegate { return SoftwareMoveEngine.FindProcessesUsingDirectory(app.SourceDir, app.SourceApp); });
            }
            finally
            {
                _moveBusy = false;
            }

            string previewDst = SoftwareMoveEngine.BuildTargetDirectoryPath(targetDriveRoot, app.DisplayName, app.SourceDir);
            var sb = new System.Text.StringBuilder();
            sb.AppendFormat("确定要将「{0}」无损搬家到 {1} 吗？\n\n", app.DisplayName, targetDriveRoot.TrimEnd('\\'));
            sb.AppendFormat("• 原位置：{0}\n", app.SourceDir);
            sb.AppendFormat("• 新位置：{0}\n", previewDst);
            sb.AppendFormat("• 预计释放原盘：{0}\n", FormatUtil.FormatBytes(app.SizeBytes));
            if (running.Count > 0)
            {
                string procList = string.Join(", ", running.Select(p => p.Item2 + " (PID " + p.Item1 + ")").Take(5));
                sb.AppendFormat("• 检测到 {0} 个运行中进程（将自动安全关闭）：{1}{2}\n", running.Count, procList, running.Count > 5 ? " 等" : "");
            }
            sb.AppendLine("\n安全保障：全量复制并校验通过后才建立 NTFS 目录联接，原快捷方式与配置 100% 正常使用，随时可一键回退原盘。");
            if (app.RequiresAdmin && !UninstallerEngine.IsRunningAsAdministrator())
                sb.AppendLine("（该目录受系统保护，点击确定后将弹出 1 次管理员授权提示，无需重启 DeskPilot）");

            if (MessageBox.Show(this, sb.ToString(), "🚚 确认软件搬家", MessageBoxButton.YesNo, MessageBoxImage.Question) != MessageBoxResult.Yes)
                return;

            _moveBusy = true;
            SetStatus("正在安全搬家「" + app.DisplayName + "」...");
            RenderActiveTab();
            try
            {
                var res = await SoftwareMoveEngine.MoveAppAsync(
                    app,
                    targetDriveRoot,
                    running.Select(p => p.Item1),
                    delegate(SoftwareMoveProgress prog)
                    {
                        Dispatcher.BeginInvoke(System.Windows.Threading.DispatcherPriority.Background, new Action(delegate
                        {
                            SetStatus(string.Format("「{0}」{1} ({2}/{3} 文件 · {4} / {5})",
                                app.DisplayName, prog.Stage, prog.FilesDone, prog.TotalFiles,
                                FormatUtil.FormatBytes(prog.BytesDone), FormatUtil.FormatBytes(prog.TotalBytes)));
                        }));
                    });

                _moveBusy = false;
                if (res.Ok)
                {
                    await ReloadSoftwareMoveAsync();
                    string okMsg = string.Format("「{0}」搬家成功！已释放原盘空间 {1}。", app.DisplayName, FormatUtil.FormatBytes(res.BytesMoved));
                    if (!string.IsNullOrEmpty(res.WarningMessage)) okMsg += "\n\n提示：" + res.WarningMessage;
                    SetStatus(okMsg.Replace("\n", " "));
                    MessageBox.Show(this, okMsg, "软件搬家完成", MessageBoxButton.OK, MessageBoxImage.Information);
                }
                else
                {
                    RenderActiveTab();
                    SetStatus("搬家未完成：" + res.ErrorMessage);
                    if (!res.UacCancelled)
                        MessageBox.Show(this, res.ErrorMessage, "软件搬家失败（已安全回滚）", MessageBoxButton.OK, MessageBoxImage.Warning);
                }
            }
            finally
            {
                _moveBusy = false;
            }
        }

        private async Task RunUndoSoftwareMoveFlowAsync(SoftwareMoveRecord rec)
        {
            if (rec == null || _moveBusy) return;

            _moveBusy = true;
            SetStatus("正在检测「" + rec.AppName + "」的运行进程...");
            List<Tuple<int, string, string>> running;
            try
            {
                running = await Task.Run(delegate
                {
                    var p1 = SoftwareMoveEngine.FindProcessesUsingDirectory(rec.SourceDir);
                    var p2 = SoftwareMoveEngine.FindProcessesUsingDirectory(rec.TargetDir);
                    var map = new Dictionary<int, Tuple<int, string, string>>();
                    foreach (var x in p1) map[x.Item1] = x;
                    foreach (var x in p2) map[x.Item1] = x;
                    return map.Values.ToList();
                });
            }
            finally
            {
                _moveBusy = false;
            }

            var sb = new System.Text.StringBuilder();
            sb.AppendFormat("确定要将「{0}」完整还原回原盘吗？\n\n", rec.AppName);
            sb.AppendFormat("• 从：{0}\n", rec.TargetDir);
            sb.AppendFormat("• 还原至：{0}\n", rec.SourceDir);
            sb.AppendFormat("• 体积：约 {0}\n", FormatUtil.FormatBytes(rec.SizeBytes));
            if (running.Count > 0)
            {
                string procList = string.Join(", ", running.Select(p => p.Item2 + " (PID " + p.Item1 + ")").Take(5));
                sb.AppendFormat("• 将先关闭 {0} 个占用进程：{1}{2}\n", running.Count, procList, running.Count > 5 ? " 等" : "");
            }

            if (MessageBox.Show(this, sb.ToString(), "↩ 确认回退原盘", MessageBoxButton.YesNo, MessageBoxImage.Question) != MessageBoxResult.Yes)
                return;

            _moveBusy = true;
            SetStatus("正在将「" + rec.AppName + "」还原回原盘...");
            RenderActiveTab();
            try
            {
                var res = await SoftwareMoveEngine.UndoMoveAsync(
                    rec,
                    running.Select(p => p.Item1),
                    delegate(SoftwareMoveProgress prog)
                    {
                        Dispatcher.BeginInvoke(System.Windows.Threading.DispatcherPriority.Background, new Action(delegate
                        {
                            SetStatus(string.Format("回退「{0}」：{1} ({2}/{3} 文件 · {4} / {5})",
                                rec.AppName, prog.Stage, prog.FilesDone, prog.TotalFiles,
                                FormatUtil.FormatBytes(prog.BytesDone), FormatUtil.FormatBytes(prog.TotalBytes)));
                        }));
                    });

                _moveBusy = false;
                if (res.Ok)
                {
                    await ReloadSoftwareMoveAsync();
                    string okMsg = string.Format("「{0}」已完整还原回原盘（{1}）！", rec.AppName, rec.SourceDir);
                    if (!string.IsNullOrEmpty(res.WarningMessage)) okMsg += "\n\n提示：" + res.WarningMessage;
                    SetStatus(okMsg.Replace("\n", " "));
                    MessageBox.Show(this, okMsg, "软件回退完成", MessageBoxButton.OK, MessageBoxImage.Information);
                }
                else
                {
                    RenderActiveTab();
                    SetStatus("回退未完成：" + res.ErrorMessage);
                    if (!res.UacCancelled)
                        MessageBox.Show(this, res.ErrorMessage, "软件回退失败", MessageBoxButton.OK, MessageBoxImage.Warning);
                }
            }
            finally
            {
                _moveBusy = false;
            }
        }
    }
}
