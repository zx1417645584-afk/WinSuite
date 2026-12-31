using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Threading;

namespace DeskPilot
{
    public partial class MainWindow
    {
        private string _weSearchQuery = "";
        private string _weSortMode = "default"; // "default" | "newest" | "size" | "name"
        private bool _weManageMode;
        private readonly HashSet<string> _weSelectedDeletePaths = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

        private Grid _weViewRoot;
        private UIElement _weCurrentGridElement;
        private TextBox _weSearchBox;
        private TextBlock _weSearchPlaceholder;
        private Button _weClearSearchBtn;
        private TextBlock _weMatchInfoText;
        private Border _weBatchBarHost;
        private DispatcherTimer _weSearchDebounceTimer;

        private void ReleaseWallpaperManagementReferences()
        {
            if (_weSearchDebounceTimer != null) _weSearchDebounceTimer.Stop();
            _weViewRoot = null;
            _weCurrentGridElement = null;
            _weSearchBox = null;
            _weSearchPlaceholder = null;
            _weClearSearchBtn = null;
            _weMatchInfoText = null;
            _weBatchBarHost = null;
        }

        private List<WeWallpaperItem> GetFilteredWeWallpapers()
        {
            return WallpaperLibraryManager.FilterAndSort(_weItems, _weTypeFilter, _weSearchQuery, _searchQuery, _weSortMode);
        }

        private UIElement BuildWeWallpaperSearchAndManageBar()
        {
            var container = new StackPanel { Margin = new Thickness(0, 0, 0, 6) };

            // Row A: Search box + Sort + Batch Manage toggle
            var searchDock = new DockPanel { Margin = new Thickness(2, 0, 2, 6) };

            var rightTools = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            DockPanel.SetDock(rightTools, Dock.Right);

            var sorts = new[]
            {
                Tuple.Create("default", "默认"),
                Tuple.Create("newest", "最新"),
                Tuple.Create("size", "体积"),
                Tuple.Create("name", "名称")
            };
            foreach (var s in sorts)
            {
                string sk = s.Item1;
                bool active = _weSortMode == sk;
                var sortBtn = MakeActionBtn(s.Item2, active ? "#0284C7" : "#1E293B", active ? "#FFFFFF" : "#CBD5E1", delegate
                {
                    _weSortMode = sk;
                    RenderActiveTab();
                });
                sortBtn.Padding = new Thickness(9, 4.5, 9, 4.5);
                sortBtn.Margin = new Thickness(0, 0, 4, 0);
                rightTools.Children.Add(sortBtn);
            }

            var manageBtn = MakeActionBtn(
                _weManageMode ? "✕ 退出管理" : "批量管理",
                _weManageMode ? "#D97706" : "#1E293B",
                _weManageMode ? "#FFFFFF" : "#CBD5E1",
                delegate
                {
                    _weManageMode = !_weManageMode;
                    if (!_weManageMode) _weSelectedDeletePaths.Clear();
                    RenderActiveTab();
                });
            manageBtn.Padding = new Thickness(10, 4.5, 10, 4.5);
            manageBtn.Margin = new Thickness(4, 0, 0, 0);
            manageBtn.ToolTip = "开启后可批量勾选多个已下载壁纸并一键移入回收站";
            rightTools.Children.Add(manageBtn);

            searchDock.Children.Add(rightTools);

            // Search Box with embedded icon, placeholder & clear button
            var searchOuter = new Border
            {
                CornerRadius = new CornerRadius(11),
                Background = UiTheme.InputBg(GlassMode),
                BorderBrush = UiTheme.IsDay(GlassMode) ? UiTheme.BrushHex("#6489A8", 130) : UiTheme.BrushHex("#FFFFFF", 52),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(9, 0, 6, 0),
                Height = 32,
                Margin = new Thickness(0, 0, 8, 0)
            };
            var innerDock = new DockPanel();
            innerDock.Children.Add(new TextBlock
            {
                Text = "🔍",
                FontSize = 12,
                VerticalAlignment = VerticalAlignment.Center,
                Margin = new Thickness(0, 0, 6, 0),
                Foreground = UiTheme.FgAccent(GlassMode)
            });

            _weClearSearchBtn = MakeActionBtn("✕", "#1E293B", "#CBD5E1", delegate
            {
                _weSearchQuery = "";
                if (_weSearchBox != null)
                {
                    _weSearchBox.Text = "";
                    _weSearchBox.Focus();
                }
                else
                {
                    RefreshWeWallpaperGrid();
                }
            });
            _weClearSearchBtn.Padding = new Thickness(6, 1, 6, 1);
            _weClearSearchBtn.Margin = new Thickness(4, 3, 0, 3);
            _weClearSearchBtn.FontSize = 10.5;
            _weClearSearchBtn.ToolTip = "清空壁纸搜索关键词";
            _weClearSearchBtn.Visibility = string.IsNullOrEmpty(_weSearchQuery) ? Visibility.Collapsed : Visibility.Visible;
            DockPanel.SetDock(_weClearSearchBtn, Dock.Right);
            innerDock.Children.Add(_weClearSearchBtn);

            var textLayer = new Grid();
            _weSearchPlaceholder = new TextBlock
            {
                Text = "搜索已下载壁纸名称、工坊 ID、类型或路径（支持空格多关键词）…",
                FontSize = 11.8,
                Foreground = UiTheme.FgMuted(GlassMode),
                VerticalAlignment = VerticalAlignment.Center,
                IsHitTestVisible = false,
                Visibility = string.IsNullOrEmpty(_weSearchQuery) ? Visibility.Visible : Visibility.Collapsed
            };
            _weSearchBox = new TextBox
            {
                Text = _weSearchQuery ?? "",
                Background = Brushes.Transparent,
                Foreground = UiTheme.FgPrimary(GlassMode),
                CaretBrush = UiTheme.FgAccent(GlassMode),
                BorderThickness = new Thickness(0),
                FontSize = 12,
                VerticalContentAlignment = VerticalAlignment.Center,
                Tag = "KeepOverWallpaper",
                ToolTip = "实时筛选本地及已下载的创意工坊壁纸，支持按名称、ID、类型（scene/video/web/pkg）搜索"
            };

            if (_weSearchDebounceTimer == null)
            {
                _weSearchDebounceTimer = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(140) };
                _weSearchDebounceTimer.Tick += delegate
                {
                    _weSearchDebounceTimer.Stop();
                    RefreshWeWallpaperGrid();
                };
            }

            _weSearchBox.TextChanged += delegate
            {
                _weSearchQuery = (_weSearchBox.Text ?? "").Trim();
                if (_weSearchPlaceholder != null)
                    _weSearchPlaceholder.Visibility = string.IsNullOrEmpty(_weSearchBox.Text) ? Visibility.Visible : Visibility.Collapsed;
                if (_weClearSearchBtn != null)
                    _weClearSearchBtn.Visibility = string.IsNullOrEmpty(_weSearchBox.Text) ? Visibility.Collapsed : Visibility.Visible;
                _weSearchDebounceTimer.Stop();
                _weSearchDebounceTimer.Start();
            };
            _weSearchBox.KeyDown += delegate(object s, KeyEventArgs e)
            {
                if (e.Key == Key.Enter)
                {
                    _weSearchDebounceTimer.Stop();
                    RefreshWeWallpaperGrid();
                }
                else if (e.Key == Key.Escape && !string.IsNullOrEmpty(_weSearchBox.Text))
                {
                    _weSearchBox.Text = "";
                }
            };

            textLayer.Children.Add(_weSearchBox);
            textLayer.Children.Add(_weSearchPlaceholder);
            innerDock.Children.Add(textLayer);
            searchOuter.Child = innerDock;
            searchDock.Children.Add(searchOuter);
            container.Children.Add(searchDock);

            // Row B: Type & Source Filter Chips + Live Match/Size Summary
            var filterDock = new DockPanel { Margin = new Thickness(2, 0, 2, 2) };
            _weMatchInfoText = new TextBlock
            {
                FontSize = 11.2,
                Foreground = UiTheme.FgSecondary(GlassMode),
                VerticalAlignment = VerticalAlignment.Center,
                Margin = new Thickness(10, 0, 2, 0)
            };
            DockPanel.SetDock(_weMatchInfoText, Dock.Right);
            filterDock.Children.Add(_weMatchInfoText);

            int downloadedCnt = _weItems.Count(x => x.SourceTag == "workshop");
            int sceneCnt = _weItems.Count(x => x.Type == "scene");
            int videoCnt = _weItems.Count(x => x.Type == "video");
            int webCnt = _weItems.Count(x => x.Type == "web");
            int pkgCnt = _weItems.Count(x => x.IsPkg);
            int otherCnt = _weItems.Count(x => x.Type != "scene" && x.Type != "video" && x.Type != "web");

            var filterRow = new WrapPanel { VerticalAlignment = VerticalAlignment.Center };
            var filters = new List<Tuple<string, string>>
            {
                Tuple.Create("all", string.Format("全部 {0}", _weItems.Count))
            };
            if (downloadedCnt > 0)
                filters.Add(Tuple.Create("downloaded", string.Format("工坊 {0}", downloadedCnt)));
            filters.Add(Tuple.Create("scene", string.Format("Scene {0}", sceneCnt)));
            filters.Add(Tuple.Create("video", string.Format("Video {0}", videoCnt)));
            filters.Add(Tuple.Create("web", string.Format("Web {0}", webCnt)));
            if (pkgCnt > 0) filters.Add(Tuple.Create("pkg", string.Format("PKG {0}", pkgCnt)));
            if (otherCnt > 0) filters.Add(Tuple.Create("other", string.Format("其他 {0}", otherCnt)));

            foreach (var f in filters)
            {
                string fk = f.Item1;
                bool active = _weTypeFilter == fk;
                var chip = MakeActionBtn(f.Item2, active ? "#0284C7" : "#1E293B", active ? "#FFFFFF" : "#CBD5E1", delegate
                {
                    _weTypeFilter = fk;
                    RenderActiveTab();
                });
                chip.Padding = new Thickness(9, 3.5, 9, 3.5);
                chip.FontSize = 11.2;
                filterRow.Children.Add(chip);
            }
            filterDock.Children.Add(filterRow);
            container.Children.Add(filterDock);

            // Row C: Batch Management Action Bar (only shown in manage mode)
            _weBatchBarHost = new Border
            {
                CornerRadius = new CornerRadius(12),
                Background = UiTheme.IsDay(GlassMode) ? UiTheme.BrushHex("#FFF7ED") : UiTheme.BrushHex("#2C1A0E", 200),
                BorderBrush = UiTheme.BrushHex("#F59E0B", 190),
                BorderThickness = new Thickness(1.1),
                Padding = new Thickness(12, 7, 12, 7),
                Margin = new Thickness(2, 6, 2, 0),
                Visibility = _weManageMode ? Visibility.Visible : Visibility.Collapsed
            };
            container.Children.Add(_weBatchBarHost);

            return container;
        }

        private void RefreshWeWallpaperGrid()
        {
            if (_weViewRoot == null) return;
            var renderList = GetFilteredWeWallpapers();

            // Update match count & disk size summary
            if (_weMatchInfoText != null)
            {
                long totalBytes = renderList.Sum(x => Math.Max(0, x.SizeBytes));
                string sizePart = totalBytes > 0 ? (" · 约 " + WallpaperLibraryManager.FormatSize(totalBytes)) : "";
                _weMatchInfoText.Text = (renderList.Count == _weItems.Count)
                    ? string.Format("共 {0} 张{1}", renderList.Count, sizePart)
                    : string.Format("匹配 {0} / {1} 张{2}", renderList.Count, _weItems.Count, sizePart);
            }

            UpdateWeBatchBar(renderList);

            if (_weCurrentGridElement != null)
            {
                _weViewRoot.Children.Remove(_weCurrentGridElement);
                _weCurrentGridElement = null;
            }

            UIElement sv;
            if (renderList.Count == 0)
            {
                var emptySp = new StackPanel
                {
                    HorizontalAlignment = HorizontalAlignment.Left,
                    VerticalAlignment = VerticalAlignment.Top,
                    Margin = new Thickness(6, 14, 0, 0)
                };
                emptySp.Children.Add(new TextBlock
                {
                    Text = !string.IsNullOrWhiteSpace(_weSearchQuery) || !string.IsNullOrWhiteSpace(_searchQuery)
                        ? "没有找到匹配该搜索关键词的已下载壁纸。"
                        : "当前筛选条件下没有匹配的壁纸。",
                    Foreground = UiTheme.FgSecondary(GlassMode),
                    FontSize = 13
                });
                if (!string.IsNullOrWhiteSpace(_weSearchQuery) || _weTypeFilter != "all")
                {
                    var resetBtn = MakeActionBtn("↺ 重置搜索与筛选", "#0284C7", "#FFFFFF", delegate
                    {
                        _weSearchQuery = "";
                        _weTypeFilter = "all";
                        RenderActiveTab();
                    });
                    resetBtn.Margin = new Thickness(0, 10, 0, 0);
                    resetBtn.HorizontalAlignment = HorizontalAlignment.Left;
                    emptySp.Children.Add(resetBtn);
                }
                if (UiTheme.IsDay(GlassMode)) HarmonizeDayModeTree(emptySp);
                sv = emptySp;
            }
            else
            {
                sv = new WallpaperGrid(renderList, BuildWallpaperCard);
            }

            Grid.SetRow(sv, 1);
            _weViewRoot.Children.Add(sv);
            _weCurrentGridElement = sv;
        }

        private void UpdateWeBatchBar(List<WeWallpaperItem> visibleList)
        {
            if (_weBatchBarHost == null) return;
            _weBatchBarHost.Visibility = _weManageMode ? Visibility.Visible : Visibility.Collapsed;
            if (!_weManageMode) return;

            var validSet = new HashSet<string>(_weItems.Select(x => WallpaperLibraryManager.NormalizePath(x.FolderPath)), StringComparer.OrdinalIgnoreCase);
            _weSelectedDeletePaths.RemoveWhere(p => !validSet.Contains(p));

            var selectedItems = _weItems.Where(x => _weSelectedDeletePaths.Contains(WallpaperLibraryManager.NormalizePath(x.FolderPath))).ToList();
            long selectedBytes = selectedItems.Sum(x => Math.Max(0, x.SizeBytes));

            var dock = new DockPanel();
            var rightBtns = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            DockPanel.SetDock(rightBtns, Dock.Right);

            var selectAllBtn = MakeActionBtn("☑ 全选当前结果", "#1E293B", "#BAE6FD", delegate
            {
                foreach (var it in visibleList)
                {
                    string key = WallpaperLibraryManager.NormalizePath(it.FolderPath);
                    if (!string.IsNullOrEmpty(key)) _weSelectedDeletePaths.Add(key);
                }
                RefreshWeWallpaperGrid();
            });
            selectAllBtn.Padding = new Thickness(9, 4, 9, 4);
            selectAllBtn.IsEnabled = visibleList.Count > 0;
            rightBtns.Children.Add(selectAllBtn);

            var clearSelBtn = MakeActionBtn("☐ 取消全选", "#1E293B", "#CBD5E1", delegate
            {
                _weSelectedDeletePaths.Clear();
                RefreshWeWallpaperGrid();
            });
            clearSelBtn.Padding = new Thickness(9, 4, 9, 4);
            clearSelBtn.IsEnabled = selectedItems.Count > 0;
            rightBtns.Children.Add(clearSelBtn);

            string delLabel = selectedItems.Count > 0
                ? string.Format("🗑 删除已选 ({0})", selectedItems.Count)
                : "🗑 删除已选";
            var delBatchBtn = MakeActionBtn(delLabel, selectedItems.Count > 0 ? "#DC2626" : "#475569", "#FFFFFF", async delegate
            {
                if (selectedItems.Count == 0) return;
                await ConfirmAndDeleteWallpapersAsync(selectedItems);
            });
            delBatchBtn.Padding = new Thickness(11, 4, 11, 4);
            delBatchBtn.Margin = new Thickness(0);
            delBatchBtn.IsEnabled = selectedItems.Count > 0 && !_weBusy && !_wallpapers.Busy;
            rightBtns.Children.Add(delBatchBtn);

            dock.Children.Add(rightBtns);

            string sizeTxt = selectedBytes > 0 ? ("（预计释放 " + WallpaperLibraryManager.FormatSize(selectedBytes) + "）") : "";
            var infoTb = new TextBlock
            {
                Text = string.Format("批量管理模式：点击壁纸卡片勾选 · 已选 {0} / {1} 张{2}", selectedItems.Count, visibleList.Count, sizeTxt),
                FontSize = 11.8,
                FontWeight = FontWeights.SemiBold,
                Foreground = UiTheme.IsDay(GlassMode) ? UiTheme.BrushHex("#9A3412") : UiTheme.BrushHex("#FDE68A"),
                VerticalAlignment = VerticalAlignment.Center,
                TextTrimming = TextTrimming.CharacterEllipsis
            };
            dock.Children.Add(infoTb);
            _weBatchBarHost.Child = dock;
        }

        private bool IsWallpaperSelectedForDelete(WeWallpaperItem wp)
        {
            if (wp == null) return false;
            string key = WallpaperLibraryManager.NormalizePath(wp.FolderPath);
            return !string.IsNullOrEmpty(key) && _weSelectedDeletePaths.Contains(key);
        }

        private void ToggleWallpaperDeleteSelection(WeWallpaperItem wp)
        {
            if (wp == null) return;
            string key = WallpaperLibraryManager.NormalizePath(wp.FolderPath);
            if (string.IsNullOrEmpty(key)) return;
            if (!_weSelectedDeletePaths.Remove(key)) _weSelectedDeletePaths.Add(key);
        }

        private enum DeleteDialogChoice
        {
            Cancel = 0,
            MoveToRecycleBin = 1,
            UnlinkOnly = 2
        }

        private DeleteDialogChoice ShowDeleteWallpaperConfirmDialog(IList<WeWallpaperItem> targets, bool canUnlinkOnly)
        {
            string mode = GlassMode;
            DeleteDialogChoice choice = DeleteDialogChoice.Cancel;

            bool single = targets.Count == 1;
            long totalBytes = targets.Sum(x => Math.Max(0, x.SizeBytes));
            bool includesActive = targets.Any(x => x.IsActive);
            bool includesBuiltin = targets.Any(x => x.SourceTag == "builtin");

            var dlg = new Window
            {
                Title = single ? "删除已下载壁纸" : "批量删除已下载壁纸",
                Owner = IsVisible ? this : null,
                WindowStartupLocation = WindowStartupLocation.CenterOwner,
                ShowInTaskbar = false,
                ResizeMode = ResizeMode.NoResize,
                WindowStyle = WindowStyle.None,
                AllowsTransparency = true,
                Width = 520,
                SizeToContent = SizeToContent.Height,
                MaxHeight = 520,
                Background = Brushes.Transparent,
                FontFamily = FontFamily,
                UseLayoutRounding = true
            };
            UiTheme.ApplyGlassControlStyles(dlg, mode);
            dlg.PreviewKeyDown += delegate(object s, KeyEventArgs e) { if (e.Key == Key.Escape) dlg.Close(); };

            var rootSp = new StackPanel();
            var outer = new Border
            {
                CornerRadius = new CornerRadius(18),
                BorderThickness = new Thickness(1.2),
                BorderBrush = UiTheme.JadeCardRim(mode),
                Background = UiTheme.IsDay(mode) ? UiTheme.BrushHex("#F4F8FC") : UiTheme.BrushHex("#101C2D"),
                Padding = new Thickness(20, 16, 20, 16),
                Child = rootSp
            };
            dlg.Content = outer;

            var head = new DockPanel { Margin = new Thickness(0, 0, 0, 10) };
            head.MouseLeftButtonDown += delegate { if (Mouse.LeftButton == MouseButtonState.Pressed) dlg.DragMove(); };
            var closeBtn = MakeActionBtn("✕", "#1E293B", "#E2E8F0", delegate { dlg.Close(); });
            closeBtn.Margin = new Thickness(8, 0, 0, 0);
            DockPanel.SetDock(closeBtn, Dock.Right);
            head.Children.Add(closeBtn);
            head.Children.Add(new TextBlock
            {
                Text = single
                    ? ("🗑 确认删除壁纸「" + targets[0].Title + "」？")
                    : string.Format("🗑 确认批量删除 {0} 张壁纸？", targets.Count),
                FontSize = 15,
                FontWeight = FontWeights.Bold,
                Foreground = UiTheme.FgPrimary(mode),
                TextTrimming = TextTrimming.CharacterEllipsis,
                VerticalAlignment = VerticalAlignment.Center
            });
            rootSp.Children.Add(head);

            string sizeLine = totalBytes > 0
                ? string.Format("预计释放磁盘空间：{0}（安全移入 Windows 回收站，误删可随时还原）", WallpaperLibraryManager.FormatSize(totalBytes))
                : "将把壁纸文件夹安全移入 Windows 回收站（误删可随时还原）。";
            rootSp.Children.Add(new TextBlock
            {
                Text = sizeLine,
                FontSize = 12,
                Foreground = UiTheme.FgSecondary(mode),
                TextWrapping = TextWrapping.Wrap,
                Margin = new Thickness(0, 0, 0, 10)
            });

            if (includesActive)
            {
                var warn = new Border
                {
                    CornerRadius = new CornerRadius(10),
                    Background = UiTheme.IsDay(mode) ? UiTheme.BrushHex("#FEF3C7") : UiTheme.BrushHex("#451A03", 210),
                    BorderBrush = UiTheme.BrushHex("#F59E0B", 190),
                    BorderThickness = new Thickness(1),
                    Padding = new Thickness(10, 7, 10, 7),
                    Margin = new Thickness(0, 0, 0, 8),
                    Child = new TextBlock
                    {
                        Text = "⚠ 包含当前正在播放的壁纸：删除前将自动停止壁纸渲染器以释放文件占用。",
                        FontSize = 11.5,
                        Foreground = UiTheme.IsDay(mode) ? UiTheme.BrushHex("#92400E") : UiTheme.BrushHex("#FDE68A"),
                        TextWrapping = TextWrapping.Wrap
                    }
                };
                rootSp.Children.Add(warn);
            }

            if (includesBuiltin)
            {
                var warnBuilt = new Border
                {
                    CornerRadius = new CornerRadius(10),
                    Background = UiTheme.IsDay(mode) ? UiTheme.BrushHex("#FEE2E2") : UiTheme.BrushHex("#450A0A", 210),
                    BorderBrush = UiTheme.BrushHex("#EF4444", 190),
                    BorderThickness = new Thickness(1),
                    Padding = new Thickness(10, 7, 10, 7),
                    Margin = new Thickness(0, 0, 0, 8),
                    Child = new TextBlock
                    {
                        Text = "⚠ 注意：选中项包含渲染引擎自带的默认壁纸，删后仍可在回收站还原。",
                        FontSize = 11.5,
                        Foreground = UiTheme.IsDay(mode) ? UiTheme.BrushHex("#991B1B") : UiTheme.BrushHex("#FECACA"),
                        TextWrapping = TextWrapping.Wrap
                    }
                };
                rootSp.Children.Add(warnBuilt);
            }

            // Target list preview
            var listBox = new Border
            {
                CornerRadius = new CornerRadius(10),
                Background = UiTheme.IsDay(mode) ? UiTheme.BrushHex("#FFFFFF", 200) : UiTheme.BrushHex("#0B1324", 195),
                BorderBrush = UiTheme.DividerBrush(mode),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(10, 8, 10, 8),
                Margin = new Thickness(0, 0, 0, 12),
                MaxHeight = 170
            };
            var listSp = new StackPanel();
            int showCount = Math.Min(targets.Count, 12);
            for (int i = 0; i < showCount; i++)
            {
                var wp = targets[i];
                string sz = WallpaperLibraryManager.FormatSize(wp.SizeBytes);
                string srcLbl = WallpaperLibraryManager.GetSourceLabel(wp.SourceTag);
                var row = new StackPanel { Margin = new Thickness(0, 0, 0, i == showCount - 1 ? 0 : 5) };
                row.Children.Add(new TextBlock
                {
                    Text = string.Format("• {0}  [{1}{2}]",
                        wp.Title,
                        srcLbl,
                        string.IsNullOrEmpty(sz) ? "" : (" · " + sz)),
                    FontSize = 11.8,
                    FontWeight = FontWeights.SemiBold,
                    Foreground = UiTheme.FgPrimary(mode),
                    TextTrimming = TextTrimming.CharacterEllipsis
                });
                row.Children.Add(new TextBlock
                {
                    Text = wp.FolderPath,
                    FontSize = 10.3,
                    Foreground = UiTheme.FgMuted(mode),
                    TextTrimming = TextTrimming.CharacterEllipsis,
                    Margin = new Thickness(10, 1, 0, 0)
                });
                listSp.Children.Add(row);
            }
            if (targets.Count > showCount)
            {
                listSp.Children.Add(new TextBlock
                {
                    Text = string.Format("… 以及其余 {0} 张壁纸", targets.Count - showCount),
                    FontSize = 11,
                    Foreground = UiTheme.FgMuted(mode),
                    Margin = new Thickness(0, 4, 0, 0)
                });
            }
            listBox.Child = new ScrollViewer { VerticalScrollBarVisibility = ScrollBarVisibility.Auto, Content = listSp };
            rootSp.Children.Add(listBox);

            var foot = new StackPanel { Orientation = Orientation.Horizontal, HorizontalAlignment = HorizontalAlignment.Right };
            var cancelBtn = MakeActionBtn("取消", "#1E293B", "#CBD5E1", delegate { choice = DeleteDialogChoice.Cancel; dlg.Close(); });
            foot.Children.Add(cancelBtn);

            if (canUnlinkOnly)
            {
                var unlinkBtn = MakeActionBtn("🔗 仅移出列表（保留文件）", "#0369A1", "#FFFFFF", delegate
                {
                    choice = DeleteDialogChoice.UnlinkOnly;
                    dlg.Close();
                });
                foot.Children.Add(unlinkBtn);
            }

            var recycleBtn = MakeActionBtn("🗑 移入回收站", "#DC2626", "#FFFFFF", delegate
            {
                choice = DeleteDialogChoice.MoveToRecycleBin;
                dlg.Close();
            });
            recycleBtn.Margin = new Thickness(0);
            foot.Children.Add(recycleBtn);
            rootSp.Children.Add(foot);

            if (UiTheme.IsDay(mode)) HarmonizeDayModeTree(outer);
            dlg.ShowDialog();
            return choice;
        }

        private async Task<bool> ConfirmAndDeleteWallpapersAsync(IList<WeWallpaperItem> targets)
        {
            if (_weBusy || _wallpapers.Busy || _weLoading) return false;
            if (targets == null || targets.Count == 0) return false;

            bool canUnlinkOnly = targets.All(x => WallpaperImports.IsImportedFolder(x.FolderPath));
            DeleteDialogChoice choice = ShowDeleteWallpaperConfirmDialog(targets, canUnlinkOnly);
            if (choice == DeleteDialogChoice.Cancel) return false;

            bool unlinkOnly = choice == DeleteDialogChoice.UnlinkOnly;
            _weBusy = true;
            StopWatchingLibrary();
            SetStatus(unlinkOnly
                ? string.Format("正在从壁纸库移出 {0} 张导入记录…", targets.Count)
                : string.Format("正在将 {0} 张壁纸安全移入回收站…", targets.Count));

            WallpaperDeleteResult res;
            try
            {
                res = await WallpaperLibraryManager.DeleteWallpapersAsync(targets, _weStatus, unlinkOnly);
            }
            catch (Exception ex)
            {
                res = new WallpaperDeleteResult();
                res.FailedMessages.Add(ex.Message);
            }
            finally
            {
                _weBusy = false;
            }

            if (res.AnyDeleted)
            {
                var deletedSet = new HashSet<string>(res.DeletedFolders.Select(WallpaperLibraryManager.NormalizePath), StringComparer.OrdinalIgnoreCase);
                _weItems = _weItems.Where(w => !deletedSet.Contains(WallpaperLibraryManager.NormalizePath(w.FolderPath))).ToList();
                _weSelectedDeletePaths.RemoveWhere(p => deletedSet.Contains(p));

                if (_selectedWallpaper != null && deletedSet.Contains(WallpaperLibraryManager.NormalizePath(_selectedWallpaper.FolderPath)))
                {
                    _selectedWallpaper = null;
                    if (_weStatus != null)
                    {
                        _weStatus.ActiveTitle = "";
                        _weStatus.ActiveFileRaw = "";
                    }
                }
                if (res.StoppedRenderer && _weStatus != null)
                    _weStatus.IsRunning = false;

                ImageResources.Covers.Trim(2 * 1024 * 1024);
                RebuildNav();
                if (_activeTab == 7) RenderActiveTab();
            }

            if (_activeTab == 7 && IsVisible) WatchLibrary();

            if (res.AnyDeleted && res.FailedMessages.Count == 0)
            {
                string freed = WallpaperLibraryManager.FormatSize(res.FreedBytes);
                SetStatus(unlinkOnly
                    ? string.Format("已从壁纸库移出 {0} 张导入壁纸（原文件已保留）。", res.DeletedFolders.Count)
                    : string.Format("已将 {0} 张壁纸移入 Windows 回收站{1}。",
                        res.DeletedFolders.Count,
                        string.IsNullOrEmpty(freed) ? "" : ("，释放 " + freed)));
                return true;
            }
            if (res.AnyDeleted && res.FailedMessages.Count > 0)
            {
                SetStatus(string.Format("已删除 {0} 张，{1} 张失败：{2}",
                    res.DeletedFolders.Count, res.FailedMessages.Count, res.FailedMessages[0]));
                return true;
            }
            SetStatus(res.FailedMessages.Count > 0 ? ("删除未完成：" + res.FailedMessages[0]) : "未删除任何壁纸。");
            return false;
        }

        private async Task UpgradeManagedRendererFromLocalAsync(string sourceEngineDir, string extVerLabel)
        {
            if (_weBusy || _wallpapers.Busy || _weLoading) return;
            _weBusy = true;
            SetStatus("正在将应用内置引擎原位升级至 " + extVerLabel + "（定位至应用目录）…");
            WorkshopRunResult res;
            try
            {
                res = await WallpaperEngineUpgrader.UpgradeFromLocalEngineAsync(sourceEngineDir, null, delegate(string msg)
                {
                    Dispatcher.BeginInvoke(new Action(delegate { SetStatus(msg); }));
                });
            }
            catch (Exception ex)
            {
                res = new WorkshopRunResult { Success = false, Message = "升级内置引擎失败：" + ex.Message };
            }
            finally
            {
                _weBusy = false;
            }
            await ReloadWallpaperLibraryAsync();
            SetStatus(res.Message);
        }

        private async Task UpgradeManagedRendererOnlineAsync(string guardCode)
        {
            if (_weBusy || _wallpapers.Busy || _weLoading) return;
            var cfg = GetWorkshopConfig();
            bool hasSession = cfg.LoginVerified || WorkshopService.HasCachedSteamToken(cfg);
            if (string.IsNullOrWhiteSpace(cfg.SteamUsername) || (!hasSession && string.IsNullOrWhiteSpace(cfg.EncryptedPassword)))
            {
                SetStatus("在线升级内置引擎需使用你拥有正版 Wallpaper Engine 的 Steam 账号，请先完成登录。");
                if (!OpenWorkshopSettingsDialog(true)) return;
                cfg = GetWorkshopConfig();
                if (string.IsNullOrWhiteSpace(cfg.SteamUsername)) return;
            }

            _weBusy = true;
            SetStatus("正在通过独立 SteamCMD 在线升级引擎到 DeskPilot 应用目录…");
            WorkshopRunResult res;
            try
            {
                res = await WallpaperEngineUpgrader.UpgradeOnlineViaSteamCmdAsync(
                    null,
                    cfg,
                    guardCode,
                    delegate(WorkshopProgress p)
                    {
                        if (p == null || string.IsNullOrEmpty(p.Stage)) return;
                        Dispatcher.BeginInvoke(new Action(delegate { SetStatus("引擎升级：" + p.Stage); }));
                    },
                    System.Threading.CancellationToken.None);
            }
            catch (Exception ex)
            {
                res = new WorkshopRunResult { Success = false, Message = "在线升级引擎失败：" + ex.Message };
            }
            finally
            {
                _weBusy = false;
            }

            if (res.NeedsGuardCode)
            {
                string code = PromptSteamGuardCode("在线升级内置壁纸引擎");
                if (!string.IsNullOrWhiteSpace(code))
                    await UpgradeManagedRendererOnlineAsync(code.Trim());
                return;
            }
            if (res.NeedsLogin)
            {
                SetStatus(res.Message);
                if (OpenWorkshopSettingsDialog(true))
                    await UpgradeManagedRendererOnlineAsync(null);
                return;
            }

            await ReloadWallpaperLibraryAsync();
            SetStatus(res.Message);
        }
    }
}
