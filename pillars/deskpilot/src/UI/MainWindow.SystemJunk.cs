using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Text;
using System.Threading;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Media;

namespace DeskPilot
{
    public partial class MainWindow
    {
        private static readonly Tuple<string, string, string>[] JunkGroupOrder = new[]
        {
            Tuple.Create("system", "🖥 系统大头缓存（更新包 / 临时目录 / 转储日志）", ""),
            Tuple.Create("gpu", "🎮 显卡与渲染大头缓存（着色器 / 驱动安装包）", ""),
            Tuple.Create("browser", "🌐 浏览器全配置缓存", ""),
            Tuple.Create("app", "💬 常用软件与开发工具缓存", ""),
            Tuple.Create("recycle", "🗑 回收站与谨慎确认项", ""),
            Tuple.Create("orphan_apps", "🗂️ 无注册表残留应用", "在程序目录中发现、但卸载注册表/服务/快捷方式均无记录的孤儿目录；请核对非免安装绿色软件后手动勾选清理")
        };

        private static bool IsOrphanAppCategory(JunkCategoryInfo c)
        {
            return c != null && (c.IsOrphanApp || string.Equals(c.Group, "orphan_apps", StringComparison.OrdinalIgnoreCase));
        }

        private static void OpenDirectoryInExplorer(string dir)
        {
            if (string.IsNullOrEmpty(dir) || !Directory.Exists(dir)) return;
            try
            {
                Process.Start(new ProcessStartInfo("explorer.exe", "\"" + dir + "\"") { UseShellExecute = true });
            }
            catch
            {
                Win32Desktop.OpenPath(dir);
            }
        }

        private UIElement BuildSystemJunkSubView()
        {
            var stack = new StackPanel { HorizontalAlignment = HorizontalAlignment.Stretch };

            // Top summary hero card
            long totalReclaimable = _junkCategories.Sum(c => c.SizeBytes);
            long selBytes = _junkCategories.Where(c => c.Selected).Sum(c => c.SizeBytes);
            int selCats = _junkCategories.Count(c => c.Selected);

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

            var heroDock = new DockPanel();
            var rightBtns = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            rightBtns.Children.Add(MakeActionBtn("推荐勾选", "#1E293B", "#BAE6FD", delegate
            {
                if (_junkCleaning) return;
                foreach (var c in _junkCategories)
                    c.Selected = !IsOrphanAppCategory(c)
                        && (c.RiskBadge == "安全推荐" || (c.RequiresAdmin && c.Group == "system" && c.Id != "windows_inet_logs"));
                RenderActiveTab();
            }));
            rightBtns.Children.Add(MakeActionBtn("全选", "#1E293B", "#E2E8F0", delegate
            {
                if (_junkCleaning) return;
                bool hasOrphans = false;
                foreach (var c in _junkCategories)
                {
                    if (IsOrphanAppCategory(c))
                    {
                        hasOrphans = true;
                        continue;
                    }
                    c.Selected = true;
                }
                if (hasOrphans)
                    SetStatus("已全选常规垃圾项；「无注册表残留应用」为整目录删除，请核对非绿色软件后单独勾选");
                RenderActiveTab();
            }));
            rightBtns.Children.Add(MakeActionBtn("清空", "#1E293B", "#CBD5E1", delegate
            {
                if (_junkCleaning) return;
                foreach (var c in _junkCategories) c.Selected = false;
                RenderActiveTab();
            }));
            rightBtns.Children.Add(MakeActionBtn("↻ 重新扫描", "#0284C7", "#FFFFFF", async delegate
            {
                if (_junkCleaning) return;
                await ReloadJunkScanAsync();
            }));
            DockPanel.SetDock(rightBtns, Dock.Right);
            heroDock.Children.Add(rightBtns);

            var heroLeft = new StackPanel { VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 0, 12, 0) };
            heroLeft.Children.Add(new TextBlock
            {
                Text = string.Format("🧹 大头深度垃圾清理 · 共检出 {0} 可释放空间", FormatUtil.FormatBytes(totalReclaimable)),
                FontSize = 14,
                FontWeight = FontWeights.Bold,
                Foreground = UiTheme.FgPrimary(GlassMode)
            });
            heroLeft.Children.Add(new TextBlock
            {
                Text = "覆盖 Windows 更新缓存、显卡着色器、多浏览器全配置、微信/QQ/钉钉/飞书纯缓存及游戏/开发工具缓存；严守只清缓存、绝不碰文档与聊天记录。",
                FontSize = 11,
                Foreground = UiTheme.FgSecondary(GlassMode),
                TextWrapping = TextWrapping.Wrap,
                Margin = new Thickness(0, 3, 0, 0)
            });
            heroDock.Children.Add(heroLeft);
            hero.Child = heroDock;
            stack.Children.Add(hero);

            if (_junkLoading)
            {
                stack.Children.Add(new TextBlock
                {
                    Text = "正在扫描系统大头垃圾与无注册表残留应用目录...",
                    Foreground = UiTheme.FgAccent(GlassMode),
                    FontSize = 12.5,
                    Margin = new Thickness(4, 18, 0, 0)
                });
                return stack;
            }

            Button cleanBtn = null;
            Action refreshCleanButton = delegate
            {
                if (_junkCleaning || cleanBtn == null) return;
                long curBytes = _junkCategories.Where(c => c.Selected).Sum(c => c.SizeBytes);
                bool anySel = _junkCategories.Any(c => c.Selected);
                bool needAdmin = !UninstallerEngine.IsRunningAsAdministrator() &&
                    _junkCategories.Any(c => c.Selected && c.RequiresAdmin && c.SizeBytes > 0);
                cleanBtn.Content = string.Format("✨ 一键清理选中大头垃圾（预计释放 {0}{1}）",
                    FormatUtil.FormatBytes(curBytes),
                    needAdmin ? " · 系统项将请求 1 次授权" : "");
                cleanBtn.Background = UiTheme.BrushHex(anySel ? "#0F766E" : "#334155");
            };

            foreach (var grp in JunkGroupOrder)
            {
                var itemsInGroup = _junkCategories
                    .Where(c => string.Equals(c.Group ?? "system", grp.Item1, StringComparison.OrdinalIgnoreCase))
                    .ToList();
                if (itemsInGroup.Count == 0) continue;

                long grpBytes = itemsInGroup.Sum(c => c.SizeBytes);
                bool hasSubtitle = !string.IsNullOrEmpty(grp.Item3);
                var grpHeader = new DockPanel { Margin = new Thickness(2, 8, 2, hasSubtitle ? 2 : 6) };
                var grpSizeTxt = new TextBlock
                {
                    Text = FormatUtil.FormatBytes(grpBytes),
                    FontSize = 11.5,
                    FontWeight = FontWeights.SemiBold,
                    Foreground = grpBytes > 0 ? UiTheme.FgSuccess(GlassMode) : UiTheme.FgMuted(GlassMode),
                    VerticalAlignment = VerticalAlignment.Center
                };
                DockPanel.SetDock(grpSizeTxt, Dock.Right);
                grpHeader.Children.Add(grpSizeTxt);
                grpHeader.Children.Add(new TextBlock
                {
                    Text = grp.Item2,
                    FontSize = 12,
                    FontWeight = FontWeights.Bold,
                    Foreground = UiTheme.FgAccent(GlassMode),
                    VerticalAlignment = VerticalAlignment.Center
                });
                stack.Children.Add(grpHeader);

                if (hasSubtitle)
                {
                    stack.Children.Add(new TextBlock
                    {
                        Text = grp.Item3,
                        FontSize = 10.5,
                        Foreground = UiTheme.FgSecondary(GlassMode),
                        TextWrapping = TextWrapping.Wrap,
                        Margin = new Thickness(2, 0, 2, 6)
                    });
                }

                foreach (var catItem in itemsInGroup)
                {
                    var cat = catItem;
                    bool isOrphan = IsOrphanAppCategory(cat);
                    string primaryDir = cat.Directories != null ? cat.Directories.FirstOrDefault(d => !string.IsNullOrEmpty(d)) : null;
                    string existingDir = cat.Directories != null ? cat.Directories.FirstOrDefault(d => !string.IsNullOrEmpty(d) && Directory.Exists(d)) : null;

                    var card = new Border
                    {
                        CornerRadius = new CornerRadius(14),
                        Background = UiTheme.CardBg(GlassMode),
                        BorderBrush = cat.Selected ? (Brush)UiTheme.JadeCardRim(GlassMode) : UiTheme.DividerBrush(GlassMode),
                        BorderThickness = new Thickness(1),
                        Padding = new Thickness(12, 9, 12, 9),
                        Margin = new Thickness(0, 0, 0, 7)
                    };
                    if (isOrphan && !string.IsNullOrEmpty(primaryDir))
                        card.ToolTip = primaryDir;

                    var dp = new DockPanel();
                    var cb = new CheckBox
                    {
                        IsChecked = cat.Selected,
                        VerticalAlignment = VerticalAlignment.Center,
                        Margin = new Thickness(0, 0, 10, 0)
                    };
                    Action syncChecked = () =>
                    {
                        cat.Selected = cb.IsChecked == true;
                        card.BorderBrush = cat.Selected ? (Brush)UiTheme.JadeCardRim(GlassMode) : UiTheme.DividerBrush(GlassMode);
                        refreshCleanButton();
                    };
                    cb.Checked += delegate { syncChecked(); };
                    cb.Unchecked += delegate { syncChecked(); };
                    DockPanel.SetDock(cb, Dock.Left);
                    dp.Children.Add(cb);

                    var rightArea = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(8, 0, 0, 0) };
                    rightArea.Children.Add(new TextBlock
                    {
                        Text = string.Format("{0} ({1} 文件)", FormatUtil.FormatBytes(cat.SizeBytes), cat.FileCount),
                        FontSize = 11.5,
                        FontWeight = FontWeights.Bold,
                        Foreground = cat.SizeBytes > 0 ? UiTheme.FgSuccess(GlassMode) : UiTheme.FgMuted(GlassMode),
                        VerticalAlignment = VerticalAlignment.Center
                    });
                    if (!string.IsNullOrEmpty(existingDir))
                    {
                        if (isOrphan)
                        {
                            var openBtn = MakeActionBtn("📂 打开目录", "#1E293B", "#E2E8F0", delegate { OpenDirectoryInExplorer(existingDir); });
                            openBtn.Padding = new Thickness(8, 3, 8, 3);
                            openBtn.FontSize = 10.5;
                            openBtn.Margin = new Thickness(8, 0, 0, 0);
                            openBtn.ToolTip = "在资源管理器中打开核对目录：" + existingDir;
                            rightArea.Children.Add(openBtn);
                        }
                        else
                        {
                            var openBtn = MakeTinyBtn("📂", delegate { Win32Desktop.OpenPath(existingDir); });
                            openBtn.ToolTip = "打开缓存目录预览：" + existingDir;
                            openBtn.Margin = new Thickness(8, 0, 0, 0);
                            rightArea.Children.Add(openBtn);
                        }
                    }
                    DockPanel.SetDock(rightArea, Dock.Right);
                    dp.Children.Add(rightArea);

                    var mid = new StackPanel { VerticalAlignment = VerticalAlignment.Center };
                    var titleLine = new StackPanel { Orientation = Orientation.Horizontal };
                    titleLine.Children.Add(new TextBlock
                    {
                        Text = cat.Name,
                        FontSize = 12.5,
                        FontWeight = FontWeights.SemiBold,
                        Foreground = UiTheme.FgPrimary(GlassMode),
                        VerticalAlignment = VerticalAlignment.Center
                    });

                    string badgeHex = cat.RiskBadge == "谨慎确认" ? "#E11D48"
                        : (cat.RiskBadge == "大头可选" ? "#D97706"
                        : (cat.RiskBadge == "需管理员" ? "#7C3AED" : "#0F766E"));
                    titleLine.Children.Add(new Border
                    {
                        CornerRadius = new CornerRadius(5),
                        Background = UiTheme.BrushHex(badgeHex, 150),
                        Padding = new Thickness(6, 1, 6, 1),
                        Margin = new Thickness(8, 0, 0, 0),
                        VerticalAlignment = VerticalAlignment.Center,
                        Tag = "KeepOverWallpaper",
                        Child = new TextBlock
                        {
                            Text = string.IsNullOrEmpty(cat.RiskBadge) ? "安全推荐" : cat.RiskBadge,
                            FontSize = 9.5,
                            FontWeight = FontWeights.SemiBold,
                            Foreground = Brushes.White
                        }
                    });
                    mid.Children.Add(titleLine);

                    string descText = cat.Description ?? "";
                    if (isOrphan && !string.IsNullOrEmpty(primaryDir)
                        && descText.IndexOf(primaryDir, StringComparison.OrdinalIgnoreCase) < 0)
                    {
                        descText = string.IsNullOrEmpty(descText)
                            ? primaryDir
                            : (descText + "\n" + primaryDir);
                    }
                    var descBlock = new TextBlock
                    {
                        Text = descText,
                        FontSize = 10.5,
                        Foreground = UiTheme.FgSecondary(GlassMode),
                        TextWrapping = TextWrapping.Wrap,
                        Margin = new Thickness(0, 2, 0, 0)
                    };
                    if (isOrphan && !string.IsNullOrEmpty(primaryDir))
                        descBlock.ToolTip = primaryDir;
                    mid.Children.Add(descBlock);
                    dp.Children.Add(mid);

                    card.Child = dp;
                    stack.Children.Add(card);
                }
            }

            bool willNeedAdmin = !UninstallerEngine.IsRunningAsAdministrator() &&
                _junkCategories.Any(c => c.Selected && c.RequiresAdmin && c.SizeBytes > 0);
            cleanBtn = MakeActionBtn(
                _junkCleaning
                    ? "⏳ 正在后台清理大头缓存中..."
                    : string.Format("✨ 一键清理选中大头垃圾（预计释放 {0}{1}）",
                        FormatUtil.FormatBytes(selBytes),
                        willNeedAdmin ? " · 系统项将请求 1 次授权" : ""),
                (selCats > 0 && !_junkCleaning) ? "#0F766E" : "#334155",
                "#FFFFFF",
                async delegate
            {
                var selected = _junkCategories.Where(c => c.Selected).ToList();
                if (selected.Count == 0 || _junkCleaning) return;

                var orphanSelected = selected.Where(IsOrphanAppCategory).ToList();
                if (orphanSelected.Count > 0)
                {
                    var orphanPaths = orphanSelected
                        .SelectMany(c => c.Directories ?? Enumerable.Empty<string>())
                        .Where(d => !string.IsNullOrEmpty(d))
                        .Distinct(StringComparer.OrdinalIgnoreCase)
                        .ToList();

                    var confirmSb = new StringBuilder();
                    confirmSb.AppendLine("⚠️ 即将永久删除以下「无注册表残留应用」整目录（不可从回收站恢复）：");
                    confirmSb.AppendLine();
                    foreach (var p in orphanPaths.Take(10))
                        confirmSb.Append("  • ").AppendLine(p);
                    if (orphanPaths.Count > 10)
                        confirmSb.AppendFormat("  ...等 {0} 个目录", orphanPaths.Count).AppendLine();
                    confirmSb.AppendLine();
                    confirmSb.AppendLine("请确认上述目录不是免安装绿色软件或个人重要程序。");
                    if (orphanSelected.Any(c => c.RequiresAdmin) && !UninstallerEngine.IsRunningAsAdministrator())
                        confirmSb.AppendLine("位于 Program Files 等受保护位置的目录将自动请求 UAC 管理员提权删除。");
                    confirmSb.Append("是否确认继续清理？");

                    if (MessageBox.Show(this, confirmSb.ToString(), "确认永久删除无注册表残留应用目录",
                        MessageBoxButton.YesNo, MessageBoxImage.Warning) != MessageBoxResult.Yes)
                    {
                        return;
                    }
                }

                _junkCleaning = true;
                SetStatus("正在后台清理选中的系统垃圾与残留应用目录（自动跳过运行中文件）...");
                RenderActiveTab();
                try
                {
                    var summary = await UninstallerEngine.CleanSelectedJunkDetailedAsync(selected, delegate(int filesDone, long bytesDone)
                    {
                        Dispatcher.BeginInvoke(System.Windows.Threading.DispatcherPriority.Background, new Action(delegate
                        {
                            SetStatus(string.Format("正在清理中... 已删除 {0} 个文件/目录（已释放 {1}）", filesDone, FormatUtil.FormatBytes(bytesDone)));
                        }));
                    }, CancellationToken.None);

                    _junkCleaning = false;
                    await ReloadJunkScanAsync();

                    int blockedCount = summary.BlockedPaths.Count > 0 ? summary.BlockedPaths.Count : summary.FailedCount;
                    string statusMsg = string.Format(
                        "清理完成：释放 {0}，已删 {1} 项{2}{3}",
                        FormatUtil.FormatBytes(summary.FreedBytes),
                        summary.DeletedCount,
                        summary.PendingRebootCount > 0 ? string.Format("，重启后删除 {0} 项", summary.PendingRebootCount) : "",
                        blockedCount > 0 ? string.Format("，跳过/被拦截 {0} 项", blockedCount) : "");
                    SetStatus(statusMsg);

                    if (summary.PendingRebootCount > 0
                        || summary.BlockedPaths.Count > 0
                        || !string.IsNullOrEmpty(summary.SelfProtectionHint))
                    {
                        var detailSb = new StringBuilder();
                        detailSb.AppendFormat("清理完成：共删除 {0} 个文件/目录，实际释放磁盘空间 {1}。",
                            summary.DeletedCount, FormatUtil.FormatBytes(summary.FreedBytes));

                        if (summary.PendingRebootCount > 0)
                        {
                            detailSb.AppendLine();
                            detailSb.AppendLine();
                            detailSb.AppendFormat("⏳ 已加入「重启电脑后自动删除」队列（共 {0} 项）：", summary.PendingRebootCount);
                            foreach (var p in summary.PendingRebootPaths.Take(5))
                                detailSb.AppendLine().Append("  • ").Append(p);
                            if (summary.PendingRebootPaths.Count > 5)
                                detailSb.AppendLine().AppendFormat("  ...等共 {0} 项", summary.PendingRebootPaths.Count);
                        }

                        if (summary.BlockedPaths.Count > 0)
                        {
                            detailSb.AppendLine();
                            detailSb.AppendLine();
                            detailSb.AppendFormat("⚠️ 仍被占用/拦截的路径（共 {0} 项）：", summary.BlockedPaths.Count);
                            foreach (var p in summary.BlockedPaths.Take(8))
                                detailSb.AppendLine().Append("  • ").Append(p);
                            if (summary.BlockedPaths.Count > 8)
                                detailSb.AppendLine().AppendFormat("  ...等共 {0} 项", summary.BlockedPaths.Count);
                        }

                        if (!string.IsNullOrEmpty(summary.SelfProtectionHint))
                        {
                            detailSb.AppendLine();
                            detailSb.AppendLine();
                            detailSb.Append("🛡️ 自保护处理指引：").Append(summary.SelfProtectionHint);
                        }

                        var icon = (summary.BlockedPaths.Count > 0 || !string.IsNullOrEmpty(summary.SelfProtectionHint))
                            ? MessageBoxImage.Warning
                            : MessageBoxImage.Information;
                        MessageBox.Show(this, detailSb.ToString(), "垃圾与残留清理报告", MessageBoxButton.OK, icon);
                    }
                    else
                    {
                        MessageBox.Show(this,
                            string.Format("清理完成！共删除 {0} 个文件/目录，实际释放磁盘空间 {1}。",
                                summary.DeletedCount, FormatUtil.FormatBytes(summary.FreedBytes)),
                            "大头垃圾清理完成", MessageBoxButton.OK, MessageBoxImage.Information);
                    }
                }
                finally
                {
                    _junkCleaning = false;
                }
            });
            cleanBtn.Margin = new Thickness(0, 10, 0, 8);
            stack.Children.Add(cleanBtn);

            return new ScrollViewer { VerticalScrollBarVisibility = ScrollBarVisibility.Auto, Content = stack };
        }
    }
}
