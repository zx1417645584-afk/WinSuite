using System;
using System.Collections.Generic;
using System.Linq;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Data;
using System.Windows.Controls.Primitives;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Media.Imaging;
using System.Windows.Shapes;

namespace DeskPilot
{
    public partial class MainWindow
    {
        private UIElement BuildWeWallpaperControlView()
        {
            var root = new Grid();
            root.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
            root.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });

            if (_weLoading && !_weLoaded)
            {
                var ld = new TextBlock
                {
                    Text = "正在扫描 DeskPilot 壁纸库...",
                    Foreground = UiTheme.BrushHex("#BAE6FD"),
                    FontSize = 13,
                    HorizontalAlignment = HorizontalAlignment.Center,
                    VerticalAlignment = VerticalAlignment.Center
                };
                Grid.SetRow(ld, 1);
                root.Children.Add(ld);
                return root;
            }

            var st = _weStatus ?? new WeInstallStatus();

            // Graceful empty state on PCs without Wallpaper Engine installed
            if (!st.IsInstalled)
            {
                var emptyCard = new Border
                {
                    CornerRadius = new CornerRadius(18),
                    Background = UiTheme.CardBg(GlassMode),
                    BorderBrush = UiTheme.JadeCardRim(GlassMode),
                    BorderThickness = new Thickness(1.2),
                    Effect = UiTheme.CardShadowFor(GlassMode),
                    Padding = new Thickness(24, 20, 24, 20),
                    MaxWidth = 680,
                    HorizontalAlignment = HorizontalAlignment.Left,
                    VerticalAlignment = VerticalAlignment.Top
                };
                var esp = new StackPanel();
                esp.Children.Add(new TextBlock
                {
                    Text = "🖼 当前未内置动态壁纸渲染引擎",
                    FontSize = 16,
                    FontWeight = FontWeights.Bold,
                    Foreground = Brushes.White
                });
                esp.Children.Add(new TextBlock
                {
                    Text = "当前为轻量版，未包含动态壁纸渲染引擎。请安装完整版（DeskPilot-Setup-WP.exe），或先使用「🌊 原生 4K 壁纸」。安装完成后点击重新检测。",
                    FontSize = 12,
                    Foreground = UiTheme.BrushHex("#CBD5E1"),
                    TextWrapping = TextWrapping.Wrap,
                    Margin = new Thickness(0, 10, 0, 14)
                });
                var eb = new StackPanel { Orientation = Orientation.Horizontal };
                eb.Children.Add(MakeActionBtn("↻ 重新检测内置渲染引擎", "#0284C7", "#FFFFFF", async delegate
                {
                    SetStatus("正在重新扫描 DeskPilot 内置渲染引擎与壁纸库...");
                    await ReloadWallpaperLibraryAsync();
                    SetStatus(_weStatus != null && _weStatus.IsInstalled
                        ? string.Format("已检测到内置渲染引擎，发现 {0} 张壁纸！", _weItems.Count)
                        : "当前应用目录未检测到内置渲染引擎");
                }));
                esp.Children.Add(eb);
                emptyCard.Child = esp;
                Grid.SetRow(emptyCard, 1);
                root.Children.Add(emptyCard);
                return root;
            }

            // Compact Single-Line Playback & Engine Status Strip (replaces bloated multi-row hero!)
            var topStack = new StackPanel { Margin = new Thickness(0, 0, 0, 6) };
            var strip = new Border
            {
                CornerRadius = new CornerRadius(12),
                Background = UiTheme.CardBg(GlassMode),
                BorderBrush = UiTheme.JadeCardRim(GlassMode),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(12, 7, 10, 7),
                Margin = new Thickness(0, 0, 0, 8)
            };
            var stripDock = new DockPanel();

            var ctrlBar = _weCtrlBar = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            DockPanel.SetDock(ctrlBar, Dock.Right);
            PopulateWeControlStripButtons(ctrlBar, st);
            stripDock.Children.Add(ctrlBar);

            var statusLeft = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            _weStatusDot = new Ellipse
            {
                Width = 7,
                Height = 7,
                Fill = st.IsRunning ? UiTheme.BrushHex("#22C55E") : UiTheme.FgMuted(GlassMode),
                VerticalAlignment = VerticalAlignment.Center,
                Margin = new Thickness(0, 0, 8, 0)
            };
            statusLeft.Children.Add(_weStatusDot);
            string engTag = !string.IsNullOrEmpty(st.EngineVersion) ? (" · v" + st.EngineVersion) : "";
            string activeLine = !string.IsNullOrEmpty(st.ActiveTitle)
                ? (st.ActiveTitle + engTag + (st.HasPlaylistRotation ? " · 定时轮播中" : ""))
                : ((st.IsRunning ? "壁纸渲染中" : "渲染未启动") + engTag);
            statusLeft.Children.Add(_currentWallpaper = new TextBlock
            {
                Text = activeLine,
                ToolTip = (st.IsRunning ? "状态：壁纸渲染中" : "状态：未启动") + "\n引擎目录：" + st.InstallDir,
                FontSize = 12,
                FontWeight = FontWeights.Medium,
                Foreground = st.HasPlaylistRotation ? UiTheme.BrushHex("#F59E0B") : UiTheme.FgPrimary(GlassMode),
                VerticalAlignment = VerticalAlignment.Center,
                TextTrimming = TextTrimming.CharacterEllipsis
            });
            stripDock.Children.Add(statusLeft);

            strip.Child = stripDock;
            topStack.Children.Add(strip);

            // Search, Sort, Filter & Batch Management Toolbar
            topStack.Children.Add(BuildWeWallpaperSearchAndManageBar());
            Grid.SetRow(topStack, 0);
            root.Children.Add(topStack);

            _weViewRoot = root;
            _weCurrentGridElement = null;
            RefreshWeWallpaperGrid();
            return root;
        }

        private StackPanel _weCtrlBar;
        private Ellipse _weStatusDot;

        private void PopulateWeControlStripButtons(StackPanel ctrlBar, WeInstallStatus st)
        {
            if (ctrlBar == null || st == null) return;
            ctrlBar.Children.Clear();

            Action<Button> slimBtn = delegate(Button b)
            {
                b.Padding = new Thickness(9, 4, 9, 4);
                b.FontSize = 11.2;
                b.Margin = new Thickness(4, 0, 0, 0);
            };

            if (!st.IsRunning)
            {
                var startBtn = MakeActionBtn("▶ 启动渲染", "#059669", "#FFFFFF", async delegate
                {
                    if (_weBusy || _wallpapers.Busy) return;
                    _weBusy = true;
                    SetStatus("正在启动壁纸渲染…");
                    bool launched = false;
                    try
                    {
                        await StopNativeBeforeWeAsync();
                        launched = await WallpaperEngineController.SendControlAsync("launch");
                        if (launched && _engine.Config.NativeWallpaper != null && _engine.Config.NativeWallpaper.SuppressWeAutoRestore)
                        {
                            _engine.Config.NativeWallpaper.SuppressWeAutoRestore = false;
                            _engine.SaveConfigAsync();
                        }
                    }
                    finally { _weBusy = false; }
                    await ReloadWallpaperLibraryAsync();
                    SetStatus(launched && _weStatus.IsRunning ? "渲染已启动" : "启动失败，请检查引擎目录或首次运行设置");
                });
                slimBtn(startBtn);
                ctrlBar.Children.Add(startBtn);
            }
            else
            {
                var pauseBtn = MakeActionBtn("⏸ 暂停", "#1E293B", "#E2E8F0", async delegate
                {
                    bool ok = await WallpaperEngineController.SendControlAsync("pause");
                    SetStatus(ok ? "已暂停动态渲染" : "控制指令未成功，请刷新壁纸库");
                });
                slimBtn(pauseBtn);
                ctrlBar.Children.Add(pauseBtn);

                var playBtn = MakeActionBtn("▶ 播放", "#1E293B", "#E2E8F0", async delegate
                {
                    await StopNativeBeforeWeAsync();
                    bool ok = await WallpaperEngineController.SendControlAsync("play");
                    SetStatus(ok ? "已恢复动态播放" : "控制指令未成功，请刷新壁纸库");
                });
                slimBtn(playBtn);
                ctrlBar.Children.Add(playBtn);

                var muteBtn = MakeActionBtn("🔇 静音", "#1E293B", "#E2E8F0", async delegate
                {
                    bool ok = await WallpaperEngineController.SendControlAsync("mute");
                    SetStatus(ok ? "已静音壁纸声音" : "控制指令未成功，请刷新壁纸库");
                });
                slimBtn(muteBtn);
                ctrlBar.Children.Add(muteBtn);

                var unmuteBtn = MakeActionBtn("🔊 有声", "#1E293B", "#E2E8F0", async delegate
                {
                    bool ok = await WallpaperEngineController.SendControlAsync("unmute");
                    SetStatus(ok ? "已恢复壁纸声音" : "控制指令未成功，请刷新壁纸库");
                });
                slimBtn(unmuteBtn);
                ctrlBar.Children.Add(unmuteBtn);

                var stopBtn = MakeActionBtn("⏹ 停止", "#991B1B", "#FECACA", async delegate
                {
                    if (_weBusy || _wallpapers.Busy) return;
                    _weBusy = true;
                    SetStatus("正在停止渲染…");
                    bool closed = false;
                    try
                    {
                        closed = await WallpaperEngineController.SendControlAsync("quit");
                        if (closed && _engine.Config.NativeWallpaper != null)
                        {
                            _engine.Config.NativeWallpaper.SuppressWeAutoRestore = true;
                            await Task.Run(delegate { _engine.SaveConfig(); });
                        }
                        if (closed) Program.RequestHostRefreshGlass();
                    }
                    finally { _weBusy = false; }
                    await ReloadWallpaperLibraryAsync();
                    SetStatus(closed && !_weStatus.IsRunning ? "渲染已停止" : "未能停止渲染，请刷新后重试");
                });
                slimBtn(stopBtn);
                ctrlBar.Children.Add(stopBtn);
            }

            if (st.HasPlaylistRotation)
            {
                var noRotBtn = MakeActionBtn("关闭轮播", "#D97706", "#FFFFFF", async delegate
                {
                    if (_weBusy || _wallpapers.Busy) return;
                    _weBusy = true;
                    SetStatus("正在关闭 Wallpaper Engine 定时轮播并保留当前壁纸...");
                    bool ok = false;
                    try { ok = await WallpaperEngineController.DisablePlaylistRotationAsync(); }
                    finally { _weBusy = false; }
                    await ReloadWallpaperLibraryAsync();
                    SetStatus(ok ? "已彻底关闭壁纸轮播，当前壁纸将保持固定！" : "关闭轮播失败，请检查权限");
                });
                slimBtn(noRotBtn);
                ctrlBar.Children.Add(noRotBtn);
            }

            if (st.IsRenderer && WallpaperEngineController.IsVersionLowerThan(st.EngineVersion, 2, 9))
            {
                var upgOnlineBtn = MakeActionBtn("升级引擎", "#7C3AED", "#FFFFFF", async delegate
                {
                    await UpgradeManagedRendererOnlineAsync(null);
                });
                slimBtn(upgOnlineBtn);
                upgOnlineBtn.ToolTip = "通过独立 SteamCMD 直接将最新正版引擎更新到 DeskPilot 应用目录（保留设置与壁纸）";
                ctrlBar.Children.Add(upgOnlineBtn);
            }

            var refBtn = MakeActionBtn("↻ 刷新", "#1E293B", "#E2E8F0", async delegate
            {
                SetStatus("正在重新扫描本地和工坊壁纸...");
                await ReloadWallpaperLibraryAsync();
                SetStatus(string.Format("扫描完成：共发现 {0} 张动态壁纸", _weItems.Count));
            });
            slimBtn(refBtn);
            ctrlBar.Children.Add(refBtn);
        }


        private WeWallpaperItem _selectedWallpaper;
        private TextBlock _currentWallpaper;
        private readonly WallpaperManager _wallpapers = new WallpaperManager(WallpaperEngineController.ApplyWallpaperAsync)
        {
            OnSupersede = WallpaperEngineController.CancelPendingRustStart
        };

        private void UpdateWePartialAfterSelect(WeWallpaperItem wp, bool runningChanged)
        {
            if (wp == null) return;
            if (_weCurrentEffectsBtn != null)
            {
                _weCurrentEffectsBtn.Visibility = wp.EffectCount > 0 ? Visibility.Visible : Visibility.Collapsed;
            }
            if (_activeTab != 7 || _wpCenterMode != "we") return;

            if (_weStatusDot != null)
                _weStatusDot.Fill = UiTheme.BrushHex("#22C55E");

            if (_currentWallpaper != null)
            {
                string engTag = (_weStatus != null && !string.IsNullOrEmpty(_weStatus.EngineVersion))
                    ? (" · v" + _weStatus.EngineVersion)
                    : "";
                string rotTag = (_weStatus != null && _weStatus.HasPlaylistRotation) ? " · 定时轮播中" : "";
                _currentWallpaper.Text = wp.Title + engTag + rotTag;
                _currentWallpaper.ToolTip = "状态：壁纸渲染中\n引擎目录：" + (_weStatus != null ? _weStatus.InstallDir : "");
            }

            if (runningChanged && _weCtrlBar != null && _weStatus != null)
            {
                PopulateWeControlStripButtons(_weCtrlBar, _weStatus);
            }
        }

        private async Task SelectWallpaperAsync(WeWallpaperItem item)
        {
            if (_weBusy || _weLoading || _nativeSwitching || item == null) return;
            SetStatus("正在切换到「" + item.Title + "」…");
            if (!_wallpapers.Busy)
                await StopNativeBeforeWeAsync();
            await _wallpapers.SelectAsync(item, delegate(WeWallpaperItem wp, bool ok)
            {
                if (!ok)
                {
                    string err = WallpaperEngineController.LastApplyError;
                    SetStatus(!string.IsNullOrEmpty(err) ? err : "切换失败，请检查壁纸文件和渲染状态");
                    return;
                }
                if (_weStatus == null) _weStatus = new WeInstallStatus();
                if (_engine.Config.NativeWallpaper != null && _engine.Config.NativeWallpaper.SuppressWeAutoRestore)
                {
                    _engine.Config.NativeWallpaper.SuppressWeAutoRestore = false;
                    _engine.SaveConfigAsync();
                }
                bool runningChanged = !_weStatus.IsRunning;
                _weStatus.IsRunning = true;
                _weStatus.ActiveTitle = wp.Title;
                if (_selectedWallpaper != null) _selectedWallpaper.IsActive = false;
                _selectedWallpaper = wp;
                wp.IsActive = true;
                _wallpaperThumb = null;
                SharedWallpaperTextureHub.NotifyWallpaperChanged();
                Program.RequestHostRefreshGlass();
                UpdateWePartialAfterSelect(wp, runningChanged);
                if (_activeTab == 0) RefreshWallpaperThumbnailAsync();
                SetStatus("已选择动态壁纸「" + wp.Title + "」");
            });
        }

        private UIElement BuildWallpaperCard(WeWallpaperItem wp)
        {
            bool manageSelected = _weManageMode && IsWallpaperSelectedForDelete(wp);
            var card = new Border
            {
                CornerRadius = new CornerRadius(14),
                Background = UiTheme.CardBg(GlassMode),
                DataContext = wp,
                BorderThickness = new Thickness(manageSelected ? 2.0 : 1.0),
                Padding = new Thickness(8),
                Margin = new Thickness(0)
            };
            var rim = new Style(typeof(Border));
            rim.Setters.Add(new Setter(Border.BorderBrushProperty, UiTheme.JadeCardRim(GlassMode)));
            var active = new DataTrigger { Binding = new Binding("IsActive"), Value = true };
            active.Setters.Add(new Setter(Border.BorderBrushProperty, UiTheme.BrushHex("#10B981", 220)));
            rim.Triggers.Add(active);
            card.Style = rim;
            if (manageSelected) card.BorderBrush = UiTheme.BrushHex("#F59E0B", 235);
            var csp = new StackPanel();

            // 16:9 Cover Image
            var coverHost = new Grid { Height = 118, ClipToBounds = true, Margin = new Thickness(0, 0, 0, 7) };
            var coverClip = new Border
            {
                CornerRadius = new CornerRadius(10),
                Background = UiTheme.BrushHex("#0F172A", 140),
                ClipToBounds = true
            };
            var coverImg = new Image { Stretch = Stretch.UniformToFill };
            RenderOptions.SetBitmapScalingMode(coverImg, BitmapScalingMode.Fant);
            BitmapSource cachedCover = WallpaperEngineController.TryGetCachedCover(wp.PreviewPath);
            if (cachedCover != null)
            {
                coverImg.Source = cachedCover;
            }
            else if (!string.IsNullOrEmpty(wp.PreviewPath))
            {
                WallpaperEngineController.LoadCoverThumbnailAsync(wp.PreviewPath, 300).ContinueWith(delegate(Task<BitmapSource> t)
                {
                    if (t.Status == TaskStatus.RanToCompletion && t.Result != null)
                        Dispatcher.BeginInvoke(System.Windows.Threading.DispatcherPriority.Background, new Action(delegate { coverImg.Source = t.Result; }));
                });
            }
            coverClip.Child = coverImg;
            coverHost.Children.Add(coverClip);

            // Type pill (top-left) & Active pill (top-right)
            string rawType = wp.Type ?? "scene";
            bool pkgNeedNewer = WallpaperEngineController.IsPkgIncompatibleWithEngine(_weStatus, wp);
            string typeText = pkgNeedNewer
                ? string.Format("PKG v{0} · 需新版", wp.PkgVersion)
                : (rawType == "scene" ? (wp.IsPkg ? "SCENE · PKG" : "SCENE")
                    : (rawType == "video" ? "VIDEO" : (rawType == "web" ? "WEB" : rawType.ToUpperInvariant())));
            var typePill = new Border
            {
                CornerRadius = new CornerRadius(6),
                Background = pkgNeedNewer ? UiTheme.BrushHex("#D97706", 220) : UiTheme.BrushHex("#111319", 195),
                Padding = new Thickness(6, 1.5, 6, 1.5),
                HorizontalAlignment = HorizontalAlignment.Left,
                VerticalAlignment = VerticalAlignment.Top,
                Margin = new Thickness(6, 6, 0, 0),
                Tag = "KeepOverWallpaper",
                Child = new TextBlock { Text = typeText, FontSize = 9.5, FontWeight = FontWeights.SemiBold, Foreground = Brushes.White }
            };
            coverHost.Children.Add(typePill);

            {
                var actPill = new Border
                {
                    CornerRadius = new CornerRadius(5),
                    Background = UiTheme.BrushHex("#059669", 230),
                    Padding = new Thickness(6, 1, 6, 1),
                    HorizontalAlignment = HorizontalAlignment.Right,
                    VerticalAlignment = VerticalAlignment.Top,
                    Margin = new Thickness(0, 6, 6, 0),
                    Tag = "KeepOverWallpaper",
                    Child = new TextBlock { Text = "✓ 当前壁纸", FontSize = 9.5, FontWeight = FontWeights.Bold, Foreground = Brushes.White }
                };
                actPill.SetBinding(VisibilityProperty, new Binding("IsActive") { Converter = new BooleanToVisibilityConverter() });
                coverHost.Children.Add(actPill);
            }

            string sizeBadgeText = WallpaperLibraryManager.FormatSize(wp.SizeBytes);
            if (!string.IsNullOrEmpty(sizeBadgeText))
            {
                coverHost.Children.Add(new Border
                {
                    CornerRadius = new CornerRadius(5),
                    Background = UiTheme.BrushHex("#0F172A", 195),
                    Padding = new Thickness(5, 1, 5, 1),
                    HorizontalAlignment = HorizontalAlignment.Right,
                    VerticalAlignment = VerticalAlignment.Bottom,
                    Margin = new Thickness(0, 0, 6, 6),
                    Tag = "KeepOverWallpaper",
                    Child = new TextBlock { Text = sizeBadgeText, FontSize = 9.2, FontWeight = FontWeights.SemiBold, Foreground = Brushes.White }
                });
            }

            if (_weManageMode)
            {
                var selTb = new TextBlock
                {
                    Text = manageSelected ? "☑ 已选中" : "☐ 点击勾选",
                    FontSize = 9.5,
                    FontWeight = FontWeights.Bold,
                    Foreground = Brushes.White
                };
                var selPill = new Border
                {
                    CornerRadius = new CornerRadius(5),
                    Background = manageSelected ? UiTheme.BrushHex("#DC2626", 230) : UiTheme.BrushHex("#0F172A", 200),
                    Padding = new Thickness(6, 2, 6, 2),
                    HorizontalAlignment = HorizontalAlignment.Left,
                    VerticalAlignment = VerticalAlignment.Bottom,
                    Margin = new Thickness(6, 0, 0, 6),
                    Tag = "KeepOverWallpaper",
                    Child = selTb
                };
                coverHost.Children.Add(selPill);
                coverHost.Cursor = Cursors.Hand;
                coverHost.ToolTip = "点击勾选或取消勾选此壁纸";
                coverHost.MouseLeftButtonUp += delegate
                {
                    ToggleWallpaperDeleteSelection(wp);
                    bool nowSel = IsWallpaperSelectedForDelete(wp);
                    selTb.Text = nowSel ? "☑ 已选中" : "☐ 点击勾选";
                    selPill.Background = nowSel ? UiTheme.BrushHex("#DC2626", 230) : UiTheme.BrushHex("#0F172A", 200);
                    card.BorderThickness = new Thickness(nowSel ? 2.0 : 1.2);
                    if (nowSel) card.BorderBrush = UiTheme.BrushHex("#F59E0B", 235);
                    else card.ClearValue(Border.BorderBrushProperty);
                    UpdateWeBatchBar(GetFilteredWeWallpapers());
                };
            }

            csp.Children.Add(coverHost);

            // Title
            var titleTb = new TextBlock
            {
                Text = wp.Title,
                FontSize = 11.5,
                FontWeight = FontWeights.SemiBold,
                Foreground = Brushes.White,
                TextTrimming = TextTrimming.CharacterEllipsis,
                Height = 18,
                Margin = new Thickness(2, 0, 2, 6),
                ToolTip = string.IsNullOrEmpty(wp.FolderPath) ? wp.Title : (wp.Title + "\n" + wp.FolderPath)
            };
            csp.Children.Add(titleTb);

            // Action buttons
            var btnRow = new DockPanel();
            var delBtn = MakeActionBtn("🗑", "#991B1B", "#FECACA", async delegate
            {
                await ConfirmAndDeleteWallpapersAsync(new[] { wp });
            });
            delBtn.Padding = new Thickness(6, 4, 6, 4);
            delBtn.Margin = new Thickness(4, 0, 0, 0);
            delBtn.ToolTip = "删除此壁纸（安全移入回收站）";
            DockPanel.SetDock(delBtn, Dock.Right);
            btnRow.Children.Add(delBtn);

            var dirBtn = MakeActionBtn("📂", "#1E293B", "#FDE68A", delegate
            {
                try { Win32Desktop.OpenPath(wp.FolderPath); }
                catch { SetStatus("未找到该壁纸目录（可能已被移动或删除），请刷新壁纸库"); }
            });
            dirBtn.Padding = new Thickness(6, 4, 6, 4);
            dirBtn.Margin = new Thickness(4, 0, 0, 0);
            dirBtn.ToolTip = "打开壁纸本地目录";
            DockPanel.SetDock(dirBtn, Dock.Right);
            btnRow.Children.Add(dirBtn);

            if (wp.EffectCount > 0)
            {
                var effects = MakeActionBtn("动效", "#1E293B", "#BAE6FD", delegate { OpenWallpaperOptions(wp); });
                effects.Padding = new Thickness(7, 4, 7, 4);
                effects.Margin = new Thickness(4, 0, 0, 0);
                effects.ToolTip = "调整这张壁纸的专属参数 · " + wp.EffectCount + " 项";
                DockPanel.SetDock(effects, Dock.Right);
                btnRow.Children.Add(effects);
            }

            var applyWpBtn = MakeActionBtn(
                wp.ActionText, "#0284C7",
                "#FFFFFF",
                async delegate { await SelectWallpaperAsync(wp); });
            applyWpBtn.SetBinding(ContentControl.ContentProperty, new Binding("ActionText"));
            applyWpBtn.Padding = new Thickness(8, 4, 8, 4);
            applyWpBtn.Margin = new Thickness(0);
            btnRow.Children.Add(applyWpBtn);
            csp.Children.Add(btnRow);

            card.Child = csp;
            if (UiTheme.IsDay(GlassMode)) HarmonizeDayModeTree(card);
            return card;
        }
    }
}