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
        internal Func<string, Task> OnConsoleNativeWallpaperActionAsync;
        private Button _weCurrentEffectsBtn;

        private void SaveWallpaperConfigAndNotify(string nativeAction = null)
        {
            if (_nativeWallpaper != null || string.IsNullOrEmpty(nativeAction))
            {
                _engine.SaveConfigAsync();
                if (!string.IsNullOrEmpty(nativeAction))
                    NotifyNativeWallpaperAction(nativeAction);
            }
            else
            {
                NotifyNativeWallpaperAction(nativeAction);
            }
        }

        private async Task EnsureWallpaperDataLoadedAsync()
        {
            if (_weLoading || (_weLoaded && _libraryWatchers.Count > 0)) return;
            await ReloadWallpaperLibraryAsync();
        }

        private async Task ReloadWallpaperLibraryAsync()
        {
            if (_weLoading || _wallpapers.Busy) return;
            _weLoading = true;
            if (!_weLoaded && _activeTab == 7) RenderActiveTab();
            try
            {
                var res = await WallpaperEngineController.ScanLibraryAsync();
                _weStatus = res.Item1;
                if (!_weLoaded && _weStatus.IsInstalled && (_engine.Config.NativeWallpaper == null || !_engine.Config.NativeWallpaper.Enabled))
                    _wpCenterMode = "we";
                _weItems = res.Item2 ?? new List<WeWallpaperItem>();
                _selectedWallpaper = _weItems.FirstOrDefault(w => w.IsActive);
                if (_activeTab == 7 && IsVisible) WatchLibrary();
                _weLoaded = true;
            }
            catch
            {
                _weStatus = new WeInstallStatus();
                _weItems = new List<WeWallpaperItem>();
                _weLoaded = true;
            }
            finally
            {
                _weLoading = false;
            }
            RebuildNav();
            if (_activeTab == 7) RenderActiveTab();
        }

        private UIElement BuildWallpaperCenterView()
        {
            if (_engine.Config.NativeWallpaper == null)
                _engine.Config.NativeWallpaper = new NativeWallpaperConfig();

            var outerRoot = new Grid();
            outerRoot.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
            outerRoot.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });

            // Top Engine Switcher Bar (collapsed in Workshop tab since Workshop is a top-level tab!)
            bool isNativeMode = _wpCenterMode == "native" || (_wpCenterMode != "we" && _wpCenterMode != "workshop");
            bool isWeMode = _wpCenterMode == "we";
            bool isWorkshopMode = _wpCenterMode == "workshop";
            bool day = UiTheme.IsDay(GlassMode);

            var navigation = new DockPanel
            {
                Margin = new Thickness(0, 0, 0, isWorkshopMode ? 0 : 8),
                Visibility = isWorkshopMode ? Visibility.Collapsed : Visibility.Visible
            };
            if (!isWorkshopMode)
            {
                if (isWeMode && _weStatus != null && _weStatus.IsInstalled)
                {
                    var tools = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
                    DockPanel.SetDock(tools, Dock.Right);
                    var bLink = MakeActionBtn("关联目录", "#1E293B", "#E2E8F0", LinkWallpaperFolder);
                    bLink.Padding = new Thickness(10, 4.5, 10, 4.5);
                    tools.Children.Add(bLink);
                    var bImp = MakeActionBtn("+ 导入", "#1E293B", "#E2E8F0", ImportWallpaper);
                    bImp.Padding = new Thickness(10, 4.5, 10, 4.5);
                    tools.Children.Add(bImp);
                    _weCurrentEffectsBtn = MakeActionBtn("当前动效", "#1E293B", "#E2E8F0", delegate
                    {
                        if (_selectedWallpaper != null) OpenWallpaperOptions(_selectedWallpaper);
                    });
                    _weCurrentEffectsBtn.Padding = new Thickness(10, 4.5, 10, 4.5);
                    _weCurrentEffectsBtn.Visibility = (_selectedWallpaper != null && _selectedWallpaper.EffectCount > 0)
                        ? Visibility.Visible
                        : Visibility.Collapsed;
                    tools.Children.Add(_weCurrentEffectsBtn);
                    if (_weStatus.IsRenderer)
                    {
                        var bEng = MakeActionBtn("引擎设置", "#1E293B", "#E2E8F0", delegate { OpenWallpaperOptions(null); });
                        bEng.Padding = new Thickness(10, 4.5, 10, 4.5);
                        bEng.Margin = new Thickness(0);
                        tools.Children.Add(bEng);
                    }
                    navigation.Children.Add(tools);
                }

                // Compact Lume segmented switcher (Library | Native 4K)
                var segTrack = new Border
                {
                    CornerRadius = new CornerRadius(14),
                    Background = day ? UiTheme.BrushHex("#E6E7EC") : UiTheme.BrushHex("#171A21"),
                    BorderBrush = UiTheme.DividerBrush(GlassMode),
                    BorderThickness = new Thickness(1),
                    Padding = new Thickness(3),
                    HorizontalAlignment = HorizontalAlignment.Left,
                    VerticalAlignment = VerticalAlignment.Center
                };
                var segStack = new StackPanel { Orientation = Orientation.Horizontal };
                string weTabTitle = (_weStatus != null && _weStatus.IsInstalled)
                    ? string.Format("动态壁纸库 ({0})", _weItems.Count)
                    : "动态壁纸库";

                Func<string, bool, Action, Border> makeSeg = delegate(string label, bool active, Action onClick)
                {
                    var pill = new Border
                    {
                        CornerRadius = new CornerRadius(11),
                        Padding = new Thickness(13, 4, 13, 4),
                        Background = active ? (day ? Brushes.White : UiTheme.AccentSolid(GlassMode)) : Brushes.Transparent,
                        Cursor = Cursors.Hand
                    };
                    pill.Child = new TextBlock
                    {
                        Text = label,
                        FontSize = 11.8,
                        FontWeight = active ? FontWeights.SemiBold : FontWeights.Medium,
                        Foreground = active ? (day ? UiTheme.FgPrimary(GlassMode) : Brushes.White) : UiTheme.FgSecondary(GlassMode)
                    };
                    pill.MouseLeftButtonDown += delegate { if (onClick != null) onClick(); };
                    return pill;
                };

                segStack.Children.Add(makeSeg(weTabTitle, isWeMode, delegate { _wpCenterMode = "we"; RenderActiveTab(); }));
                segStack.Children.Add(makeSeg("原生 4K 壁纸", isNativeMode, delegate { _wpCenterMode = "native"; RenderActiveTab(); }));
                segTrack.Child = segStack;
                navigation.Children.Add(segTrack);
            }
            outerRoot.Children.Add(navigation);

            UIElement modeContent = isNativeMode
                ? BuildNativeWallpaperEngineView()
                : (isWorkshopMode ? BuildWorkshopBrowseView() : BuildWeWallpaperControlView());
            Grid.SetRow(modeContent, 1);
            outerRoot.Children.Add(modeContent);
            return outerRoot;
        }

        private UIElement BuildNativeWallpaperEngineView()
        {
            var cfg = _engine.Config.NativeWallpaper;
            var stats = GetNativeWallpaperStatsForUi();
            var packs = NativeWallpaperEngine.DiscoverNativePacks();

            var mainSp = new StackPanel { Margin = new Thickness(0, 0, 4, 16) };

            // 1. Hero Status & Control Card
            var hero = new Border
            {
                CornerRadius = new CornerRadius(18),
                Background = UiTheme.CardBg(GlassMode),
                BorderBrush = UiTheme.JadeCardRim(GlassMode),
                BorderThickness = new Thickness(1.2),
                Effect = UiTheme.CardShadowFor(GlassMode),
                Padding = new Thickness(16, 14, 16, 14),
                Margin = new Thickness(0, 0, 0, 12)
            };
            var hsp = new StackPanel();

            var headDock = new DockPanel { Margin = new Thickness(0, 0, 0, 10) };
            _nativeWpLiveBadge = new Border
            {
                CornerRadius = new CornerRadius(8),
                Background = stats.IsRunning
                    ? (stats.IsPaused ? UiTheme.BrushHex("#D97706", 210) : UiTheme.BrushHex("#059669", 210))
                    : UiTheme.BrushHex("#475569", 185),
                Padding = new Thickness(10, 4, 10, 4),
                VerticalAlignment = VerticalAlignment.Center
            };
            _nativeWpLiveBadgeText = new TextBlock
            {
                Text = stats.IsRunning
                    ? (stats.IsPaused ? ("⏸ " + (string.IsNullOrEmpty(stats.PauseReason) ? "已暂停 (0% GPU)" : stats.PauseReason)) : "● 独立 OpenGL 运行中")
                    : (!string.IsNullOrEmpty(stats.LastError) ? ("⚠ " + stats.LastError) : "○ 未启用（0 MB · 0% GPU）"),
                FontSize = 11,
                FontWeight = FontWeights.SemiBold,
                Foreground = Brushes.White
            };
            _nativeWpLiveBadge.Child = _nativeWpLiveBadgeText;
            DockPanel.SetDock(_nativeWpLiveBadge, Dock.Right);
            headDock.Children.Add(_nativeWpLiveBadge);

            var titleCol = new StackPanel();
            titleCol.Children.Add(new TextBlock
            {
                Text = "🌊 DeskPilot 原生 OpenGL 独立动态壁纸引擎（零浏览器进程 · 脱离 Steam / WE）",
                FontSize = 14,
                FontWeight = FontWeights.Bold,
                Foreground = Brushes.White
            });
            _nativeWpGpuInfoText = new TextBlock
            {
                Text = !string.IsNullOrEmpty(stats.RendererInfo)
                    ? ("硬件直渲：" + stats.RendererInfo + " · 零浏览器子进程 · 自动遮挡休眠")
                    : "OpenGL 硬件渲染，支持窗口遮挡时自动暂停。",
                FontSize = 11.2,
                Foreground = UiTheme.BrushHex("#7DD3FC"),
                Margin = new Thickness(0, 3, 0, 0)
            };
            titleCol.Children.Add(_nativeWpGpuInfoText);
            headDock.Children.Add(titleCol);
            hsp.Children.Add(headDock);

            // Primary action buttons
            var ctrlBar = new WrapPanel { Margin = new Thickness(0, 0, 0, 8) };
            if (!cfg.Enabled || !stats.IsRunning)
            {
                ctrlBar.Children.Add(MakeActionBtn("🚀 开启独立 4K 动态壁纸", "#059669", "#FFFFFF", async delegate
                {
                    await ApplyNativeWallpaperAsync(true, cfg.ActiveWallpaperId, "已启动 DeskPilot 独立 4K OpenGL 动态壁纸引擎！");
                }));
            }
            else
            {
                ctrlBar.Children.Add(MakeActionBtn("⏹ 停止并释放显存", "#DC2626", "#FFFFFF", async delegate
                {
                    await ApplyNativeWallpaperAsync(false, cfg.ActiveWallpaperId, "已停止独立动态壁纸，显存已释放并还原系统静态壁纸");
                }));

                if (!stats.IsPaused)
                {
                    ctrlBar.Children.Add(MakeActionBtn("⏸ 手动暂停", "#1E293B", "#E2E8F0", delegate
                    {
                        NotifyNativeWallpaperAction("pause");
                        SetStatus("已暂停独立动态壁纸渲染 (0% GPU)");
                        RenderActiveTab();
                    }));
                }
                else
                {
                    ctrlBar.Children.Add(MakeActionBtn("▶ 继续播放", "#0284C7", "#FFFFFF", delegate
                    {
                        NotifyNativeWallpaperAction("resume");
                        SetStatus("已恢复独立动态壁纸渲染");
                        RenderActiveTab();
                    }));
                }
            }

            // FPS Mode pills (60fps smooth vs 30fps ultra-eco)
            bool is60 = cfg.TargetFps > 35;
            ctrlBar.Children.Add(MakeActionBtn("⚡ 60fps 丝滑", is60 ? "#0284C7" : "#1E293B", is60 ? "#FFFFFF" : "#CBD5E1", delegate
            {
                cfg.TargetFps = 60;
                SaveWallpaperConfigAndNotify("apply");
                SetStatus("独立动态壁纸已切换为 60fps 垂直同步丝滑模式");
                RenderActiveTab();
            }));
            ctrlBar.Children.Add(MakeActionBtn("🌿 30fps 省电", !is60 ? "#0D9488" : "#1E293B", !is60 ? "#FFFFFF" : "#CBD5E1", delegate
            {
                cfg.TargetFps = 30;
                SaveWallpaperConfigAndNotify("apply");
                SetStatus("独立动态壁纸已切换为 30fps 极省电模式");
                RenderActiveTab();
            }));
            hsp.Children.Add(ctrlBar);

            // Smart sleep & WE cooperation checkboxes
            var optRow = new WrapPanel { Margin = new Thickness(2, 2, 0, 0) };
            var cbOcc = new CheckBox
            {
                Content = "全屏游戏或窗口遮挡主屏时自动暂停，回到桌面后恢复（两种引擎）",
                IsChecked = cfg.PauseOnOccluded,
                Foreground = UiTheme.BrushHex("#CBD5E1"),
                FontSize = 11.5,
                Margin = new Thickness(0, 0, 20, 4),
                Cursor = Cursors.Hand
            };
            cbOcc.Checked += delegate { cfg.PauseOnOccluded = true; SaveWallpaperConfigAndNotify("apply"); };
            cbOcc.Unchecked += delegate { cfg.PauseOnOccluded = false; SaveWallpaperConfigAndNotify("apply"); };
            optRow.Children.Add(cbOcc);

            var cbWe = new CheckBox
            {
                Content = "开启原生壁纸时自动暂停其他壁纸（避免双渲染抢显卡）",
                IsChecked = cfg.AutoPauseWe,
                Foreground = UiTheme.BrushHex("#CBD5E1"),
                FontSize = 11.5,
                Margin = new Thickness(0, 0, 20, 4),
                Cursor = Cursors.Hand
            };
            cbWe.Checked += delegate { cfg.AutoPauseWe = true; _engine.SaveConfigAsync(); };
            cbWe.Unchecked += delegate { cfg.AutoPauseWe = false; _engine.SaveConfigAsync(); };
            optRow.Children.Add(cbWe);

            var cbCompat = new CheckBox
            {
                Content = "🖥 兼容防黑屏模式（旧版显卡驱动 / Win11 24H2 / 远程桌面自动启用）",
                IsChecked = cfg.ForceCompatPresent,
                Foreground = UiTheme.BrushHex("#FDE68A"),
                FontSize = 11.5,
                Margin = new Thickness(0, 0, 0, 4),
                Cursor = Cursors.Hand
            };
            cbCompat.Checked += delegate
            {
                cfg.ForceCompatPresent = true;
                SaveWallpaperConfigAndNotify("apply");
                SetStatus("已切换为兼容防黑屏直出模式（GPU FBO + GDI 兼容桥接）");
                RenderActiveTab();
            };
            cbCompat.Unchecked += delegate
            {
                cfg.ForceCompatPresent = false;
                SaveWallpaperConfigAndNotify("apply");
                SetStatus("已恢复自动检测（新版显卡直出，旧驱动/Win11 24H2 自动兼容）");
                RenderActiveTab();
            };
            optRow.Children.Add(cbCompat);
            hsp.Children.Add(optRow);

            hero.Child = hsp;
            mainSp.Children.Add(hero);

            // 2. Built-in Wallpaper Pack Selector Card(s)
            if (packs.Count == 0)
            {
                var noPack = new Border
                {
                    CornerRadius = new CornerRadius(14),
                    Background = UiTheme.CardBg(GlassMode),
                    BorderBrush = UiTheme.JadeCardRim(GlassMode),
                    BorderThickness = new Thickness(1),
                    Padding = new Thickness(16, 12, 16, 12),
                    Margin = new Thickness(0, 0, 0, 12),
                    Child = new TextBlock
                    {
                        Text = "⚠ 未在程序目录的 wallpapers\\ 文件夹下找到内置壁纸包（需包含 shader.frag 与 bg_4k.jpg）。请使用新版安装包安装，或将壁纸包放入安装目录的 wallpapers\\ 文件夹。",
                        FontSize = 12,
                        Foreground = UiTheme.BrushHex("#FDE68A"),
                        TextWrapping = TextWrapping.Wrap
                    }
                };
                mainSp.Children.Add(noPack);
            }
            else
            {
                var packWrap = new UniformGrid { Columns = Math.Max(1, Math.Min(2, packs.Count)), Margin = new Thickness(-6, 0, -6, 12) };
                foreach (var pkItem in packs)
                {
                    var pk = pkItem;
                    bool isSelected = string.Equals(cfg.ActiveWallpaperId, pk.Id, StringComparison.OrdinalIgnoreCase);
                    bool isActiveNow = isSelected && cfg.Enabled && stats.IsRunning;

                    var pCard = new Border
                    {
                        CornerRadius = new CornerRadius(14),
                        Background = UiTheme.CardBg(GlassMode),
                        BorderBrush = isActiveNow ? (Brush)UiTheme.BrushHex("#10B981", 210) : (isSelected ? (Brush)UiTheme.AccentSolid(GlassMode) : UiTheme.JadeCardRim(GlassMode)),
                        BorderThickness = new Thickness(isSelected ? 1.4 : 1.0),
                        Padding = new Thickness(10),
                        Margin = new Thickness(6, 0, 6, 8)
                    };

                    var pg = new Grid();
                    pg.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(148) });
                    pg.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

                    var covClip = new Border
                    {
                        Height = 84,
                        CornerRadius = new CornerRadius(10),
                        Background = UiTheme.BrushHex("#0F172A", 160),
                        ClipToBounds = true,
                        Margin = new Thickness(0, 0, 12, 0)
                    };
                    var covImg = new Image { Stretch = Stretch.UniformToFill };
                    RenderOptions.SetBitmapScalingMode(covImg, BitmapScalingMode.Fant);
                    if (!string.IsNullOrEmpty(pk.PreviewPath))
                    {
                        BitmapSource cc = WallpaperEngineController.TryGetCachedCover(pk.PreviewPath);
                        if (cc != null) covImg.Source = cc;
                        else
                        {
                            WallpaperEngineController.LoadCoverThumbnailAsync(pk.PreviewPath, 320).ContinueWith(delegate(Task<BitmapSource> t)
                            {
                                if (t.Status == TaskStatus.RanToCompletion && t.Result != null)
                                    Dispatcher.BeginInvoke(System.Windows.Threading.DispatcherPriority.Background, new Action(delegate { covImg.Source = t.Result; }));
                            });
                        }
                    }
                    covClip.Child = covImg;
                    Grid.SetColumn(covClip, 0);
                    pg.Children.Add(covClip);

                    var infoSp = new StackPanel { VerticalAlignment = VerticalAlignment.Center };
                    infoSp.Children.Add(new TextBlock
                    {
                        Text = pk.Title,
                        FontSize = 12.5,
                        FontWeight = FontWeights.Bold,
                        Foreground = Brushes.White,
                        TextTrimming = TextTrimming.CharacterEllipsis
                    });
                    infoSp.Children.Add(new TextBlock
                    {
                        Text = string.IsNullOrEmpty(pk.Description) ? "原生 OpenGL 4K 着色器包 · 点击「动效设置」调节实时参数" : pk.Description,
                        FontSize = 10.5,
                        Foreground = UiTheme.BrushHex("#94A3B8"),
                        Margin = new Thickness(0, 3, 0, 8),
                        TextTrimming = TextTrimming.CharacterEllipsis
                    });
                    var pBtns = new WrapPanel();
                    pBtns.Children.Add(MakeActionBtn(
                        isActiveNow ? "✓ 正在运行" : "✨ 启用此壁纸",
                        isActiveNow ? "#047857" : "#0284C7",
                        "#FFFFFF",
                        async delegate
                        {
                            await ApplyNativeWallpaperAsync(true, pk.Id, "已启用独立 4K 动态壁纸「" + pk.Title + "」！");
                        }));
                    var optBtn = MakeActionBtn("⚙ 动效设置", "#1E293B", "#E2E8F0", delegate
                    {
                        OpenNativeWallpaperOptions(pk);
                    });
                    pBtns.Children.Add(optBtn);
                    var openDirBtn = MakeActionBtn("📂 目录", "#1E293B", "#FDE68A", delegate { Win32Desktop.OpenPath(pk.FolderPath); });
                    pBtns.Children.Add(openDirBtn);
                    infoSp.Children.Add(pBtns);

                    Grid.SetColumn(infoSp, 1);
                    pg.Children.Add(infoSp);
                    pCard.Child = pg;
                    packWrap.Children.Add(pCard);
                }
                mainSp.Children.Add(packWrap);
            }

            return new ScrollViewer { VerticalScrollBarVisibility = ScrollBarVisibility.Auto, Content = mainSp };
        }

        private void OpenNativeWallpaperOptions(NativeWallpaperPack pk)
        {
            if (pk == null) return;
            var cfg = _engine.Config.NativeWallpaper ?? (_engine.Config.NativeWallpaper = new NativeWallpaperConfig());
            string mode = GlassMode;
            bool day = UiTheme.IsDay(mode);

            var dlg = new Window
            {
                Title = "原生 4K 动效设置 · " + pk.Title,
                Owner = IsVisible ? this : null,
                WindowStartupLocation = WindowStartupLocation.CenterOwner,
                ShowInTaskbar = false,
                ResizeMode = ResizeMode.NoResize,
                WindowStyle = WindowStyle.None,
                AllowsTransparency = true,
                Width = Math.Min(740, SystemParameters.WorkArea.Width - 28),
                Height = Math.Min(560, SystemParameters.WorkArea.Height - 28),
                Background = Brushes.Transparent,
                FontFamily = FontFamily,
                UseLayoutRounding = true
            };
            UiTheme.ApplyGlassControlStyles(dlg, mode);
            dlg.PreviewKeyDown += delegate(object s, KeyEventArgs e)
            {
                if (e.Key == Key.Escape) dlg.Close();
            };

            var shell = new DockPanel();
            var outerBorder = new Border
            {
                CornerRadius = new CornerRadius(19),
                BorderThickness = new Thickness(1.1),
                BorderBrush = UiTheme.JadeCardRim(mode),
                Background = day ? UiTheme.BrushHex("#F2F7FC") : UiTheme.BrushHex("#101C2D"),
                Padding = new Thickness(22, 18, 22, 18),
                Child = shell
            };
            dlg.Content = outerBorder;

            var head = new DockPanel { Margin = new Thickness(0, 0, 0, 14) };
            head.MouseLeftButtonDown += delegate { if (Mouse.LeftButton == MouseButtonState.Pressed) dlg.DragMove(); };
            var closeBtn = MakeActionBtn("✕", "#1E293B", "#E2E8F0", delegate { dlg.Close(); });
            DockPanel.SetDock(closeBtn, Dock.Right);
            head.Children.Add(closeBtn);
            head.Children.Add(new TextBlock
            {
                Text = "⚙ 原生 4K 动效设置",
                FontSize = 18,
                FontWeight = FontWeights.Bold,
                Foreground = UiTheme.FgPrimary(mode),
                VerticalAlignment = VerticalAlignment.Center
            });
            DockPanel.SetDock(head, Dock.Top);
            shell.Children.Add(head);

            // Debounced live IPC push when adjusting shader sliders in `--console-host` mode
            System.Windows.Threading.DispatcherTimer hostApplyDebounce = null;
            if (_nativeWallpaper == null && (Program.IsConsoleHostMode || ConsoleHostIpc.IsConnected))
            {
                hostApplyDebounce = new System.Windows.Threading.DispatcherTimer
                {
                    Interval = TimeSpan.FromMilliseconds(150)
                };
                hostApplyDebounce.Tick += delegate
                {
                    hostApplyDebounce.Stop();
                    NotifyNativeWallpaperAction("apply");
                };
                dlg.Closed += delegate { hostApplyDebounce.Stop(); };
            }

            // Bottom footer
            var foot = new DockPanel { Margin = new Thickness(0, 14, 0, 0) };
            var doneBtn = MakeActionBtn("✓ 完成并保存", "#0284C7", "#FFFFFF", delegate
            {
                if (hostApplyDebounce != null) hostApplyDebounce.Stop();
                if (_nativeWallpaper == null && (Program.IsConsoleHostMode || ConsoleHostIpc.IsConnected))
                {
                    NotifyNativeWallpaperAction("apply");
                }
                else
                {
                    _engine.SaveConfigAsync();
                }
                dlg.Close();
            });
            DockPanel.SetDock(doneBtn, Dock.Right);
            foot.Children.Add(doneBtn);

            var bodyStack = new StackPanel();
            var resetBtn = MakeActionBtn("↺ 恢复默认参数", "#1E293B", "#FDE68A", delegate
            {
                if (hostApplyDebounce != null) hostApplyDebounce.Stop();
                cfg.ResetVisualDefaults();
                if (_nativeWallpaper != null)
                {
                    _nativeWallpaper.ApplyConfigLive(cfg);
                    _engine.SaveConfigAsync();
                }
                else
                {
                    NotifyNativeWallpaperAction("apply");
                }
                dlg.Close();
                OpenNativeWallpaperOptions(pk);
                SetStatus("已恢复「" + pk.Title + "」动效参数为默认值");
            });
            DockPanel.SetDock(resetBtn, Dock.Right);
            foot.Children.Add(resetBtn);
            foot.Children.Add(new TextBlock
            {
                Text = "所有滑块均通过 GPU 常量实时生效（0.001ms 延迟）",
                FontSize = 11,
                Foreground = UiTheme.FgMuted(mode),
                VerticalAlignment = VerticalAlignment.Center
            });
            DockPanel.SetDock(foot, Dock.Bottom);
            shell.Children.Add(foot);

            // Header summary card
            var infoCard = new Border
            {
                CornerRadius = new CornerRadius(14),
                Background = UiTheme.CardBg(mode),
                BorderBrush = UiTheme.DividerBrush(mode),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(12),
                Margin = new Thickness(0, 0, 0, 12)
            };
            var ig = new Grid();
            ig.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(136) });
            ig.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

            var covClip = new Border
            {
                Height = 76,
                CornerRadius = new CornerRadius(9),
                Background = UiTheme.BrushHex("#0F172A", 160),
                ClipToBounds = true,
                Margin = new Thickness(0, 0, 12, 0)
            };
            var covImg = new Image { Stretch = Stretch.UniformToFill };
            RenderOptions.SetBitmapScalingMode(covImg, BitmapScalingMode.Fant);
            if (!string.IsNullOrEmpty(pk.PreviewPath))
            {
                covImg.Source = WallpaperEngineController.TryGetCachedCover(pk.PreviewPath);
                if (covImg.Source == null)
                {
                    WallpaperEngineController.LoadCoverThumbnailAsync(pk.PreviewPath, 320).ContinueWith(delegate(Task<BitmapSource> t)
                    {
                        if (t.Status == TaskStatus.RanToCompletion && t.Result != null)
                            Dispatcher.BeginInvoke(new Action(delegate { covImg.Source = t.Result; }));
                    });
                }
            }
            covClip.Child = covImg;
            Grid.SetColumn(covClip, 0);
            ig.Children.Add(covClip);

            var metaSp = new StackPanel { VerticalAlignment = VerticalAlignment.Center };
            metaSp.Children.Add(new TextBlock
            {
                Text = pk.Title,
                FontSize = 13.5,
                FontWeight = FontWeights.Bold,
                Foreground = UiTheme.FgPrimary(mode),
                TextTrimming = TextTrimming.CharacterEllipsis
            });
            metaSp.Children.Add(new TextBlock
            {
                Text = string.IsNullOrEmpty(pk.Description) ? "DeskPilot 原生 OpenGL 4K 着色器壁纸" : pk.Description,
                FontSize = 11,
                Foreground = UiTheme.FgSecondary(mode),
                TextWrapping = TextWrapping.Wrap,
                MaxHeight = 36,
                Margin = new Thickness(0, 4, 0, 0)
            });
            Grid.SetColumn(metaSp, 1);
            ig.Children.Add(metaSp);
            infoCard.Child = ig;
            bodyStack.Children.Add(infoCard);

            // 2-Column Sliders with pack-aware captions
            string[] lbls = GetNativePackSliderLabels(pk.Id);
            var sliderGrid = new Grid();
            sliderGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            sliderGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(12) });
            sliderGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

            Action liveApply = delegate
            {
                if (_nativeWallpaper != null)
                {
                    _nativeWallpaper.ApplyConfigLive(cfg);
                }
                else if (hostApplyDebounce != null)
                {
                    hostApplyDebounce.Stop();
                    hostApplyDebounce.Start();
                }
            };
            Action commitSave = delegate
            {
                if (hostApplyDebounce != null) hostApplyDebounce.Stop();
                if (_nativeWallpaper == null && (Program.IsConsoleHostMode || ConsoleHostIpc.IsConnected))
                {
                    NotifyNativeWallpaperAction("apply");
                }
                else
                {
                    _engine.SaveConfigAsync();
                }
            };

            var leftCard = new Border
            {
                CornerRadius = new CornerRadius(14),
                Background = UiTheme.CardBg(mode),
                BorderBrush = UiTheme.DividerBrush(mode),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(14, 10, 14, 10)
            };
            var lsp = new StackPanel();
            lsp.Children.Add(new TextBlock { Text = lbls[0], FontSize = 12.5, FontWeight = FontWeights.Bold, Foreground = UiTheme.FgPrimary(mode), Margin = new Thickness(0, 0, 0, 6) });
            AddLiveSliderRow(lsp, lbls[1], 0.70, 1.35, 0.05, cfg.ShipScale, v => string.Format("{0:0.00}×", v), v => { cfg.ShipScale = v; liveApply(); }, commitSave);
            AddLiveSliderRow(lsp, lbls[2], 0.00, 2.50, 0.05, cfg.WaveSpeed, v => string.Format("{0:0.00}×", v), v => { cfg.WaveSpeed = v; liveApply(); }, commitSave);
            AddLiveSliderRow(lsp, lbls[3], 0.20, 2.20, 0.05, cfg.WaveHeight, v => string.Format("{0:0.00}×", v), v => { cfg.WaveHeight = v; liveApply(); }, commitSave);
            AddLiveSliderRow(lsp, lbls[4], 0.00, 2.20, 0.05, cfg.Turbulence, v => string.Format("{0:0.00}×", v), v => { cfg.Turbulence = v; liveApply(); }, commitSave);
            AddLiveSliderRow(lsp, lbls[5], 0.00, 2.00, 0.05, cfg.FoamStrength, v => string.Format("{0:0.00}×", v), v => { cfg.FoamStrength = v; liveApply(); }, commitSave);
            leftCard.Child = lsp;
            Grid.SetColumn(leftCard, 0);
            sliderGrid.Children.Add(leftCard);

            var rightCard = new Border
            {
                CornerRadius = new CornerRadius(14),
                Background = UiTheme.CardBg(mode),
                BorderBrush = UiTheme.DividerBrush(mode),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(14, 10, 14, 10)
            };
            var rsp = new StackPanel();
            rsp.Children.Add(new TextBlock { Text = lbls[6], FontSize = 12.5, FontWeight = FontWeights.Bold, Foreground = UiTheme.FgPrimary(mode), Margin = new Thickness(0, 0, 0, 6) });
            AddLiveSliderRow(rsp, lbls[7], 0.00, 2.50, 0.05, cfg.CloudSpeed, v => string.Format("{0:0.00}×", v), v => { cfg.CloudSpeed = v; liveApply(); }, commitSave);
            AddLiveSliderRow(rsp, lbls[8], 0.00, 2.50, 0.05, cfg.SparkleStrength, v => string.Format("{0:0.00}×", v), v => { cfg.SparkleStrength = v; liveApply(); }, commitSave);
            AddLiveSliderRow(rsp, lbls[9], 0.00, 2.50, 0.05, cfg.RockStrength, v => string.Format("{0:0.00}×", v), v => { cfg.RockStrength = v; liveApply(); }, commitSave);
            AddLiveSliderRow(rsp, lbls[10], 0.00, 2.50, 0.05, cfg.BobStrength, v => string.Format("{0:0.00}×", v), v => { cfg.BobStrength = v; liveApply(); }, commitSave);
            AddLiveSliderRow(rsp, lbls[11], 0.00, 2.50, 0.05, cfg.SailWind, v => string.Format("{0:0.00}×", v), v => { cfg.SailWind = v; liveApply(); }, commitSave);
            rightCard.Child = rsp;
            Grid.SetColumn(rightCard, 2);
            sliderGrid.Children.Add(rightCard);

            bodyStack.Children.Add(sliderGrid);
            shell.Children.Add(new ScrollViewer { VerticalScrollBarVisibility = ScrollBarVisibility.Auto, Content = bodyStack });

            if (day) HarmonizeDayModeTree(outerBorder);
            dlg.ShowDialog();
        }

        private static string[] GetNativePackSliderLabels(string packId)
        {
            string id = (packId ?? "").ToLowerInvariant();
            if (id.Contains("shinkai"))
            {
                return new[]
                {
                    "🌍 地球与构图参数", "人物构图比例", "地球自转流速", "城市灯光亮度", "云层湍流浓度", "大气气辉与余晖",
                    "🎻 星空与人物律动", "天穹云雾飘移", "星空与流星闪耀", "人物微倾律动", "轻盈呼吸起伏", "微风发丝裙摆"
                };
            }
            if (id.Contains("gargantua"))
            {
                return new[]
                {
                    "🕳 黑洞与吸积盘参数", "黑洞视野缩放", "吸积盘旋转流速", "吸积盘亮度强度", "等离子湍流纹理", "光子环辉光",
                    "✨ 宇宙背景与镜头", "星际尘埃流速", "深空星海闪烁", "镜头水平漂移", "镜头垂直漂移", "重力晕眩微风"
                };
            }
            if (id.Contains("aurora"))
            {
                return new[]
                {
                    "🌌 极光与冰湖参数", "画面视野比例", "湖面波纹流速", "波纹倒影起伏", "极光帘幕湍流", "极光色彩辉光",
                    "✨ 星空与极光律动", "极光飘动速率", "星空与水面星辉", "镜头微倾幅值", "镜头呼吸幅度", "极光丝缕风速"
                };
            }
            if (id.Contains("cosmic"))
            {
                return new[]
                {
                    "🌌 星云与视差参数", "星域景深缩放", "星海漂移速度", "地平线流光强度", "星云域扭曲度", "金色星尘辉光",
                    "✨ 星空与色彩律动", "星云流动速率", "双层星辰闪耀", "视差水平偏移", "视差垂直偏移", "星风扰动强度"
                };
            }
            return new[]
            {
                "🌊 构图与海浪流场参数", "船体远近比例", "全海面浪纹流速", "海浪涌动起伏", "浪纹随机变化", "细腻浪纹与白沫",
                "✨ 星云闪烁与船身动效", "夜空云层流速", "星空与倒影闪耀", "船身左右摇晃", "船身上下起伏", "海贼旗微风"
            };
        }

        private bool _nativeSwitching;

        private async Task StopNativeBeforeWeAsync()
        {
            var cfg = _engine.Config.NativeWallpaper;
            var curStats = _nativeWallpaper != null
                ? _nativeWallpaper.GetStats()
                : await Task.Run(GetNativeWallpaperStatsForUi);
            bool needStop = (cfg != null && cfg.Enabled) || curStats.IsRunning;
            if (!needStop) return;

            if (cfg != null && cfg.Enabled)
                cfg.Enabled = false;

            // Stop Native 4K cleanly WITHOUT SPI_SETDESKWALLPAPER BEFORE WE attaches to WorkerW!
            if (_nativeWallpaper != null)
            {
                _engine.SaveConfigAsync();
                await Task.Run(delegate { _nativeWallpaper.Stop(false); });
            }
            else if (OnConsoleNativeWallpaperActionAsync != null)
            {
                await OnConsoleNativeWallpaperActionAsync("stop_for_we");
            }
            else
            {
                _engine.SaveConfigAsync();
                await Task.Run(delegate { NotifyNativeWallpaperAction("stop_for_we"); });
            }
            if (_onRefreshTray != null) _onRefreshTray();
        }

        private async Task ApplyNativeWallpaperAsync(bool enable, string activeId, string doneStatus)
        {
            if (_nativeSwitching || _weBusy) return;
            var cfg = _engine.Config.NativeWallpaper;
            if (cfg == null)
            {
                cfg = new NativeWallpaperConfig();
                _engine.Config.NativeWallpaper = cfg;
            }
            _nativeSwitching = true;
            try
            {
                if (!string.IsNullOrEmpty(activeId)) cfg.ActiveWallpaperId = activeId;
                cfg.Enabled = enable;
                SetStatus(enable ? "正在平滑交接至原生 4K 动态壁纸引擎…" : "正在停止原生动态壁纸并释放显存…");

                if (_nativeWallpaper != null)
                {
                    _engine.SaveConfigAsync();
                    await Task.Run(delegate { _nativeWallpaper.SyncWithConfig(cfg); });
                }
                else
                {
                    if (OnConsoleNativeWallpaperActionAsync != null)
                        await OnConsoleNativeWallpaperActionAsync(enable ? "apply" : "stop");
                    else
                        NotifyNativeWallpaperAction(enable ? "apply" : "stop");
                    if (_onSyncBeauty != null) _onSyncBeauty();
                }

                if (enable && cfg.AutoPauseWe && _weStatus != null && _weStatus.IsRenderer)
                {
                    _weStatus.IsRunning = false;
                    if (_selectedWallpaper != null) _selectedWallpaper.IsActive = false;
                }
                if (_onRefreshTray != null) _onRefreshTray();
                RefreshWallpaperThumbnailAsync();
                RebuildNav();
                if (_activeTab == 7) RenderActiveTab();
                SetStatus(doneStatus);
            }
            finally
            {
                _nativeSwitching = false;
            }
        }
    }
}