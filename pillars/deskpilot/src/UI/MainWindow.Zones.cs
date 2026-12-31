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
        private static BitmapSource[] _blueprintSysIcons;
        private static bool _blueprintSysIconsLoading;
        private string _blueprintActiveBar = "top";
        private bool _isBlueprintDragging;

        internal bool IsBlueprintDragging
        {
            get { return _isBlueprintDragging; }
        }

        private static void BindBlueprintSysIcons(Image[] targets)
        {
            if (targets == null || targets.Length == 0) return;
            var cached = _blueprintSysIcons;
            if (cached != null && cached.Length == targets.Length)
            {
                for (int i = 0; i < targets.Length; i++)
                {
                    if (cached[i] != null) targets[i].Source = cached[i];
                }
                return;
            }
            if (_blueprintSysIconsLoading) return;
            _blueprintSysIconsLoading = true;
            var disp = targets[0].Dispatcher;
            Task.Run(delegate
            {
                var loaded = new BitmapSource[5];
                loaded[0] = IconService.GetShellClsidIcon("shell:::{20D04FE0-3AEA-1069-A2D8-08002B30309D}", 94, 64);
                loaded[1] = IconService.GetShellClsidIcon("shell:::{59031a47-3f72-44a7-89c5-5595fe6b30ee}", 123, 64);
                loaded[2] = IconService.GetRecycleBinIcon();
                loaded[3] = IconService.GetShellClsidIcon("shell:::{5399E694-6CE5-4D6C-8FCE-1D8870FDCBA0}", 106, 64);
                loaded[4] = IconService.GetShellClsidIcon("shell:::{F02C1A0D-BE21-4350-88B0-7367FC96EF3C}", 17, 64);
                return loaded;
            }).ContinueWith(delegate(Task<BitmapSource[]> t)
            {
                _blueprintSysIconsLoading = false;
                if (t.Status == TaskStatus.RanToCompletion && t.Result != null)
                {
                    _blueprintSysIcons = t.Result;
                    disp.BeginInvoke(new Action(delegate
                    {
                        for (int i = 0; i < targets.Length && i < t.Result.Length; i++)
                        {
                            if (t.Result[i] != null) targets[i].Source = t.Result[i];
                        }
                    }));
                }
            });
        }

        private void RefreshWallpaperThumbnailAsync()
        {
            int version = ++thumbnailVersion;
            var nwCfg = _engine != null && _engine.Config != null ? _engine.Config.NativeWallpaper : null;
            bool useNative = nwCfg != null && nwCfg.Enabled;
            string activeId = nwCfg != null ? nwCfg.ActiveWallpaperId : "";

            Task.Run(delegate
            {
                if (useNative)
                {
                    try
                    {
                        var packs = NativeWallpaperEngine.DiscoverNativePacks();
                        NativeWallpaperPack pk = null;
                        foreach (var item in packs)
                        {
                            if (string.Equals(item.Id, activeId, StringComparison.OrdinalIgnoreCase)) { pk = item; break; }
                        }
                        if (pk == null && packs.Count > 0) pk = packs[0];
                        string imgPath = pk != null ? (!string.IsNullOrEmpty(pk.PreviewPath) ? pk.PreviewPath : pk.BgPath) : "";
                        if (!string.IsNullOrEmpty(imgPath) && System.IO.File.Exists(imgPath))
                        {
                            var bi = new BitmapImage();
                            bi.BeginInit();
                            bi.UriSource = new Uri(imgPath, UriKind.Absolute);
                            bi.DecodePixelWidth = 960;
                            bi.CacheOption = BitmapCacheOption.OnLoad;
                            bi.CreateOptions = BitmapCreateOptions.IgnoreImageCache;
                            bi.EndInit();
                            bi.Freeze();
                            return (BitmapSource)bi;
                        }
                    }
                    catch (Exception diagEx) { DiagLog.Swallow("MainWindow.Zones.RefreshWallpaperThumbnailAsync", diagEx); }
                }
                return Win32Desktop.CaptureDesktopWallpaperThumbnail(960);
            }).ContinueWith(delegate(Task<BitmapSource> t)
            {
                if (t.Status == TaskStatus.RanToCompletion && t.Result != null)
                {
                    Dispatcher.BeginInvoke(new Action(delegate
                    {
                        if (version != thumbnailVersion || !IsVisible) return;
                        _wallpaperThumb = t.Result;
                        if (_mapPreview != null) _mapPreview.Source = t.Result;
                        if (_mapHint != null) _mapHint.Visibility = Visibility.Collapsed;
                    }));
                }
            });
        }
        // =========================================================================
        // TAB 1: INTERACTIVE RESIZABLE & DRAGGABLE NATIVE DESKTOP GRID ZONE MAP
        // =========================================================================
        private UIElement BuildZoneMapView()
        {
            var grid = new Grid();
            grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(290) });

            // Left: Visual 18x10 Native Desktop Grid Canvas
            var leftStack = new Grid();
            leftStack.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
            leftStack.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
            leftStack.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });

            var dm = Win32Desktop.GetRealDesktopMetrics();
            Rect sysWa = SystemParameters.WorkArea;
            double waW = sysWa.Width > 100 ? sysWa.Width : Math.Max(1.0, dm.WorkW / dm.DpiScaleX);
            double waH = sysWa.Height > 100 ? sysWa.Height : Math.Max(1.0, dm.WorkH / dm.DpiScaleY);

            // Single-line compact Lume workbench toolbar
            var headBar = new DockPanel { Margin = new Thickness(0, 0, 14, 8) };

            var headRight = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            DockPanel.SetDock(headRight, Dock.Right);

            Action<Button> compactBtn = delegate(Button b)
            {
                b.Padding = new Thickness(9, 4.5, 9, 4.5);
                b.FontSize = 11.2;
                b.Margin = new Thickness(4, 0, 0, 0);
            };

            var bDualWing = MakeActionBtn("双翼一键整理", "#0284C7", "#FFFFFF", delegate
            {
                if (_engine.Config != null && _engine.Config.Zones != null)
                {
                    foreach (var z in _engine.Config.Zones)
                    {
                        z.FreeX = null;
                        z.FreeY = null;
                        z.FreeW = null;
                        z.FreeH = null;
                        z.CustomPosition = false;
                        z.BentoWing = "";
                        z.BentoCol = -1;
                        z.BentoRow = -1;
                        z.BentoCols = 0;
                        z.BentoRows = 0;
                    }
                    _engine.SaveConfig();
                    if (_onSyncZoneFrames != null) _onSyncZoneFrames();
                    SetStatus("已清空自由坐标并一键恢复双翼自动排布，实时同步真实桌面");
                    RenderActiveTab();
                }
            });
            compactBtn(bDualWing);
            bDualWing.ToolTip = "清空所有分区的自由坐标并复位为自动双翼排布，立即同步真实桌面";
            headRight.Children.Add(bDualWing);

            var bFrameToggle = MakeActionBtn(
                _engine.Config.ShowDesktopZoneFrames ? "边框：开" : "边框：关",
                _engine.Config.ShowDesktopZoneFrames ? "#0F766E" : "#1E293B",
                "#FFFFFF",
                delegate
                {
                    _engine.Config.ShowDesktopZoneFrames = !_engine.Config.ShowDesktopZoneFrames;
                    _engine.SaveConfig();
                    if (_onSyncZoneFrames != null) _onSyncZoneFrames();
                    if (_onRefreshTray != null) _onRefreshTray();
                    SetStatus(_engine.Config.ShowDesktopZoneFrames ? "已在桌面显示透明穿透分区边框（点击直通原生图标）" : "已隐藏桌面分区边框");
                    RenderActiveTab();
                });
            compactBtn(bFrameToggle);
            headRight.Children.Add(bFrameToggle);

            var bAutoFit = MakeActionBtn("自适应", "#1E293B", "#E2E8F0", async delegate
            {
                if (_arrangeBusy) return;
                _arrangeBusy = true;
                try
                {
                    SetStatus("正在自适应调整分区并排布图标...");
                    await Task.Run(delegate
                    {
                        _engine.AutoFitZoneSizes(true);
                        bool blocked;
                        _engine.ApplyZonesToNativeDesktop(out blocked);
                    });
                    if (_onSyncZoneFrames != null) _onSyncZoneFrames();
                    SetStatus("已按每个区域实际文件数自适应调整大小，并同步移动桌面图标");
                    RenderActiveTab();
                }
                finally { _arrangeBusy = false; }
            });
            compactBtn(bAutoFit);
            bAutoFit.ToolTip = "按每个分区实际文件数自适应调整尺寸";
            headRight.Children.Add(bAutoFit);

            var bAddZone = MakeActionBtn("+ 新增", "#1E293B", "#E2E8F0", delegate
            {
                var nz = CreateNewCustomZone(waW, waH);
                _engine.Config.Zones.Add(nz);
                _selectedZoneId = nz.Id;
                _engine.SaveConfig();
                if (_onSyncZoneFrames != null) _onSyncZoneFrames();
                SetStatus("已新增自定义分区，可在镜像画布中自由拖拽与 8 向缩放");
                RenderActiveTab();
            });
            compactBtn(bAddZone);
            bAddZone.ToolTip = "新增自定义桌面分区";
            headRight.Children.Add(bAddZone);

            var bSyncWp = MakeActionBtn("↻ 壁纸", "#1E293B", "#E2E8F0", delegate
            {
                RefreshWallpaperThumbnailAsync();
                SetStatus("已更新实时镜像画布内的桌面壁纸预览");
            });
            compactBtn(bSyncWp);
            bSyncWp.ToolTip = "刷新镜像画布内的桌面壁纸预览";
            headRight.Children.Add(bSyncWp);

            var bReset = MakeActionBtn("重置", "#1E293B", "#E2E8F0", async delegate
            {
                if (_arrangeBusy) return;
                _arrangeBusy = true;
                try
                {
                    SetStatus("正在恢复默认分区布局并排布图标...");
                    await Task.Run(delegate
                    {
                        _engine.ResetZonesToDefault();
                        bool blocked;
                        _engine.ApplyZonesToNativeDesktop(out blocked);
                    });
                    if (_engine.Config.Zones.Count > 0) _selectedZoneId = _engine.Config.Zones[0].Id;
                    if (_onSyncZoneFrames != null) _onSyncZoneFrames();
                    SetStatus("已按真实桌面比例恢复左右留白分区布局，并同步排布桌面图标");
                    RenderActiveTab();
                }
                finally { _arrangeBusy = false; }
            });
            compactBtn(bReset);
            bReset.ToolTip = "恢复默认左右留白分区布局";
            headRight.Children.Add(bReset);
            headBar.Children.Add(headRight);

            var headLeft = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            var styleCombo = new ComboBox
            {
                Width = 114,
                Height = 27,
                FontSize = 11.2,
                Margin = new Thickness(0, 0, 8, 0),
                VerticalAlignment = VerticalAlignment.Center,
                ToolTip = "切换桌面分区框视觉风格（含液态玻璃，均 100% 穿透点击原生图标）"
            };
            var styleOpts = new[]
            {
                Tuple.Create("liquid", "✦ 真·液态玻璃"),
                Tuple.Create("aurora", "✦ 极光冰晶"),
                Tuple.Create("obsidian", "▪ 深空黑曜细框"),
                Tuple.Create("crystal", "✦ 纯透水晶"),
                Tuple.Create("minimal", "— 纯标题隐框")
            };
            string curStyle = string.IsNullOrEmpty(_engine.Config.ZoneFrameStyle) ? "liquid" : _engine.Config.ZoneFrameStyle.Trim().ToLowerInvariant();
            if (curStyle != "aurora" && curStyle != "obsidian" && curStyle != "crystal" && curStyle != "minimal") curStyle = "liquid";
            foreach (var so in styleOpts)
            {
                styleCombo.Items.Add(new ComboBoxItem { Content = so.Item2, Tag = so.Item1, IsSelected = string.Equals(so.Item1, curStyle, StringComparison.OrdinalIgnoreCase) });
            }
            styleCombo.SelectionChanged += delegate
            {
                var sel = styleCombo.SelectedItem as ComboBoxItem;
                if (sel != null && sel.Tag is string)
                {
                    _engine.Config.ZoneFrameStyle = (string)sel.Tag;
                    _engine.Config.ShowDesktopZoneFrames = true;
                    _engine.SaveConfig();
                    if (_onSyncZoneFrames != null) _onSyncZoneFrames();
                    SetStatus("已切换桌面分区边框风格：" + sel.Content);
                }
            };
            headLeft.Children.Add(styleCombo);

            headLeft.Children.Add(new TextBlock
            {
                Text = string.Format("{0:0}×{1:0} DIP · 1:1 实时镜像", waW, waH),
                FontSize = 11.2,
                Foreground = UiTheme.FgMuted(GlassMode),
                VerticalAlignment = VerticalAlignment.Center,
                ToolTip = string.Format("真实工作区：{0:0}×{1:0} DIP (DPI {2:0}%)\n支持自由拖拽、8 向缩放、磁吸防重叠（按住 Alt 临时关闭磁吸）",
                    waW, waH, dm.DpiScaleX * 100)
            });
            headBar.Children.Add(headLeft);

            Grid.SetRow(headBar, 0);
            leftStack.Children.Add(headBar);

            // Real-time 1:1 WorkArea Logical DIP Mirror Workbench Canvas
            var canvasFrame = new Border
            {
                CornerRadius = new CornerRadius(18),
                Background = UiTheme.CanvasGlassBg(GlassMode),
                BorderBrush = UiTheme.JadeCardRim(GlassMode),
                BorderThickness = new Thickness(1.4),
                Margin = new Thickness(0, 0, 14, 10),
                Padding = new Thickness(8),
                UseLayoutRounding = true,
                SnapsToDevicePixels = true
            };

            var blueprintHost = new Grid
            {
                HorizontalAlignment = HorizontalAlignment.Stretch,
                VerticalAlignment = VerticalAlignment.Stretch,
                UseLayoutRounding = true,
                SnapsToDevicePixels = true
            };


            // Shared live references so wheel zoom, on-canvas rotate knob, and bottom quick strip stay 100% in sync with 0ms latency!
            var bp = new ZoneBlueprintState
            {
                CurrentWorkDipW = waW,
                CurrentWorkDipH = waH
            };
            Action<double, double> populateBlueprint = delegate(double availW, double availH)
            {
                if (availW < 120 || availH < 80) return;

                // Query real-time resident desktop layout snapshot (read-only, <=150ms, null if offline)
                var hostSnapshot = ConsoleHostIpc.QueryResidentDesktopLayout(150);
                bp.HostSnapshot = hostSnapshot;

                // True 1:1 WorkArea Logical DIP Mirror (aligned with Rust resident host SSOT!)
                Rect liveWa = SystemParameters.WorkArea;
                double effDpiX = dm.DpiScaleX > 0.1 ? dm.DpiScaleX : 1.0;
                double effDpiY = dm.DpiScaleY > 0.1 ? dm.DpiScaleY : 1.0;
                double workLeftDip;
                double workTopDip;
                double workDipW;
                double workDipH;
                if (hostSnapshot != null && hostSnapshot.WorkWidth > 100.0 && hostSnapshot.WorkHeight > 100.0)
                {
                    workLeftDip = hostSnapshot.WorkLeft;
                    workTopDip = hostSnapshot.WorkTop;
                    workDipW = hostSnapshot.WorkWidth;
                    workDipH = hostSnapshot.WorkHeight;
                    if (hostSnapshot.DpiX > 0.1) effDpiX = hostSnapshot.DpiX;
                    if (hostSnapshot.DpiY > 0.1) effDpiY = hostSnapshot.DpiY;
                }
                else
                {
                    workLeftDip = liveWa.Width > 100 ? liveWa.Left : (dm.WorkLeft / effDpiX);
                    workTopDip = liveWa.Height > 100 ? liveWa.Top : (dm.WorkTop / effDpiY);
                    workDipW = liveWa.Width > 100 ? liveWa.Width : Math.Max(1.0, dm.WorkW / effDpiX);
                    workDipH = liveWa.Height > 100 ? liveWa.Height : Math.Max(1.0, dm.WorkH / effDpiY);
                }
                double screenDipW = Math.Max(workDipW, dm.ScreenW / effDpiX);
                double screenDipH = Math.Max(workDipH, dm.ScreenH / effDpiY);
                bp.CurrentWorkDipW = workDipW;
                bp.CurrentWorkDipH = workDipH;

                double scale = Math.Min(availW / workDipW, availH / workDipH);
                double mapW = Math.Round(workDipW * scale);
                double mapH = Math.Round(workDipH * scale);

                var mapCanvas = new Canvas
                {
                    Width = mapW,
                    Height = mapH,
                    Background = UiTheme.BrushHex("#091322"),
                    ClipToBounds = true,
                    UseLayoutRounding = true,
                    SnapsToDevicePixels = true,
                    Tag = "KeepOverWallpaper"
                };
                TextOptions.SetTextFormattingMode(mapCanvas, TextFormattingMode.Display);
                TextOptions.SetTextRenderingMode(mapCanvas, TextRenderingMode.ClearType);
                RenderOptions.SetClearTypeHint(mapCanvas, ClearTypeHint.Enabled);

                var wpImg = _mapPreview = new Image
                {
                    Source = _wallpaperThumb,
                    Width = mapW,
                    Height = mapH,
                    Stretch = Stretch.UniformToFill,
                    Opacity = 1.0,
                    IsHitTestVisible = false
                };
                RenderOptions.SetBitmapScalingMode(wpImg, BitmapScalingMode.Fant);
                mapCanvas.Children.Add(wpImg);

                // Ultra-light contrast scrim so real wallpaper stays crystal-clear HD while frosted cards pop
                mapCanvas.Children.Add(new Rectangle
                {
                    Width = mapW,
                    Height = mapH,
                    Fill = UiTheme.BrushHex("#06101E", _wallpaperThumb != null ? (byte)18 : (byte)10),
                    IsHitTestVisible = false
                });

                if (_wallpaperThumb == null)
                {
                    var wpHint = _mapHint = new TextBlock
                    {
                        Text = "✦ 1:1 实时桌面镜像工作台 ✦\n（自由拖拽分区、小组件与悬浮条，实时同步真实桌面）",
                        FontSize = 12,
                        Foreground = UiTheme.BrushHex("#E0F2FE", 180),
                        TextAlignment = TextAlignment.Center,
                        IsHitTestVisible = false
                    };
                    Canvas.SetLeft(wpHint, Math.Round(mapW / 2.0 - 150));
                    Canvas.SetTop(wpHint, Math.Round(mapH / 2.0 - 20));
                    mapCanvas.Children.Add(wpHint);
                }

                // Dynamic snap alignment guide lines (shown only during active drag/resize)
                var snapLineV = new Line
                {
                    X1 = 0, Y1 = 0, X2 = 0, Y2 = mapH,
                    Stroke = UiTheme.BrushHex("#38BDF8", 210),
                    StrokeThickness = 1.0,
                    StrokeDashArray = new DoubleCollection(new[] { 4.0, 3.0 }),
                    Visibility = Visibility.Collapsed,
                    IsHitTestVisible = false
                };
                Panel.SetZIndex(snapLineV, 760);
                mapCanvas.Children.Add(snapLineV);

                var snapLineH = new Line
                {
                    X1 = 0, Y1 = 0, X2 = mapW, Y2 = 0,
                    Stroke = UiTheme.BrushHex("#38BDF8", 210),
                    StrokeThickness = 1.0,
                    StrokeDashArray = new DoubleCollection(new[] { 4.0, 3.0 }),
                    Visibility = Visibility.Collapsed,
                    IsHitTestVisible = false
                };
                Panel.SetZIndex(snapLineH, 760);
                mapCanvas.Children.Add(snapLineH);

                // Render desktop overlays first so their obstacle rects are registered for zone collision avoidance
                bp.ObstacleRects.Clear();
                var bpMetrics = new ZoneBlueprintMetrics
                {
                    ScreenDipW = screenDipW,
                    ScreenDipH = screenDipH,
                    WorkLeftDip = workLeftDip,
                    WorkTopDip = workTopDip,
                    WorkDipW = workDipW,
                    WorkDipH = workDipH,
                    Scale = scale,
                    MapW = mapW,
                    MapH = mapH
                };
                AddBlueprintDynamicIslandOverlay(mapCanvas, bpMetrics, bp);
                AddBlueprintTopBarOverlay(mapCanvas, bpMetrics, bp);
                AddBlueprintDockAndTaskbarOverlays(mapCanvas, bpMetrics, bp);
                AddBlueprintWidgetsOverlay(mapCanvas, bpMetrics, bp);

                bool topBarReplacesSystemZone = _engine.Config.TopSystemBar != null
                    && _engine.Config.TopSystemBar.Enabled
                    && _engine.Config.TopSystemBar.HideNativeSystemIcons;
                var snapItems = _engine.LatestSnapshot != null ? _engine.LatestSnapshot.Items : null;

                var visibleZones = new List<DesktopZoneConfig>();
                var zoneItemsMap = new Dictionary<string, List<DesktopItem>>(StringComparer.OrdinalIgnoreCase);
                foreach (var z in _engine.Config.Zones)
                {
                    var items = snapItems != null
                        ? snapItems.Where(i => string.Equals(i.ZoneId, z.Id, StringComparison.OrdinalIgnoreCase)).ToList()
                        : new List<DesktopItem>();
                    if (topBarReplacesSystemZone && string.Equals(z.Id, "system", StringComparison.OrdinalIgnoreCase) && items.Count == 0)
                        continue;
                    visibleZones.Add(z);
                    zoneItemsMap[z.Id] = items;
                }

                double cellDipW = Math.Max(64.0, dm.CellW / effDpiX);
                double cellDipH = Math.Max(72.0, dm.CellH / effDpiY);
                var zoneRectsDip = ComputeAllZoneWorkAreaRectsDip(visibleZones, workLeftDip, workTopDip, workDipW, workDipH, cellDipW, cellDipH, effDpiX, effDpiY, hostSnapshot);
                bool dayMode = UiTheme.IsDay(GlassMode);

                foreach (var z in visibleZones)
                {
                    var zone = z;
                    var zoneItems = zoneItemsMap[zone.Id];
                    bool isSel = string.Equals(zone.Id, _selectedZoneId, StringComparison.OrdinalIgnoreCase);
                    Rect zRectDip = zoneRectsDip[zone.Id];

                    double cardX = Math.Round(zRectDip.X * scale);
                    double cardY = Math.Round(zRectDip.Y * scale);
                    double cardW = Math.Max(46.0, Math.Round(zRectDip.Width * scale));
                    double cardH = Math.Max(34.0, Math.Round(zRectDip.Height * scale));

                    string accentHex = string.IsNullOrEmpty(zone.Accent) ? "#38BDF8" : zone.Accent;
                    var normalBorderBrush = UiTheme.BrushHex(accentHex, isSel ? (byte)250 : (byte)175);
                    var cardBgBrush = dayMode
                        ? UiTheme.BrushHex(accentHex, isSel ? (byte)56 : (byte)36)
                        : UiTheme.BrushHex("#0B1628", isSel ? (byte)162 : (byte)128);

                    var block = new Border
                    {
                        Width = cardW,
                        Height = cardH,
                        CornerRadius = new CornerRadius(11),
                        Background = cardBgBrush,
                        BorderBrush = normalBorderBrush,
                        BorderThickness = new Thickness(isSel ? 2.0 : 1.25),
                        Cursor = Cursors.Hand,
                        UseLayoutRounding = true,
                        SnapsToDevicePixels = true
                    };
                    Canvas.SetLeft(block, cardX);
                    Canvas.SetTop(block, cardY);
                    Panel.SetZIndex(block, isSel ? 520 : 480);

                    var bGrid = BuildZoneCardContent(zone, zoneItems, accentHex, cardW, cardH, isSel);

                    // Free smooth drag on 1:1 WorkArea DIP canvas (with 6px snap + strict non-overlap!)
                    var moveThumb = new Thumb
                    {
                        Opacity = 0,
                        Cursor = Cursors.SizeAll,
                        ToolTip = string.Format("「{0}」({1} 项 · {2:0}×{3:0} DIP)\n• 按住自由拖动定位（6px 磁吸防重叠，按住 Alt 临时关闭磁吸）\n• 选中后可拖动 8 向边缘/角手柄自由缩放",
                            zone.Name, zoneItems.Count, zRectDip.Width, zRectDip.Height)
                    };
                    double dragAccX = 0, dragAccY = 0;
                    Rect dragOrigDip = zRectDip;
                    Rect lastValidDip = zRectDip;
                    bool dragMoved = false;
                    List<Rect> peerRects = null;

                    moveThumb.DragStarted += delegate
                    {
                        _isBlueprintDragging = true;
                        _selectedZoneId = zone.Id;
                        if (bp.UpdateSelectedZoneContextBar != null) bp.UpdateSelectedZoneContextBar();
                        dragAccX = 0;
                        dragAccY = 0;
                        dragOrigDip = zoneRectsDip[zone.Id];
                        lastValidDip = dragOrigDip;
                        dragMoved = false;
                        peerRects = CollectCollisionPeers(zone.Id, zoneRectsDip, bp.ObstacleRects);
                        Panel.SetZIndex(block, 700);
                    };
                    moveThumb.DragDelta += delegate(object s, DragDeltaEventArgs e)
                    {
                        dragAccX += e.HorizontalChange;
                        dragAccY += e.VerticalChange;
                        if (!dragMoved && Math.Abs(dragAccX) < 2.5 && Math.Abs(dragAccY) < 2.5) return;
                        dragMoved = true;

                        double rawX = dragOrigDip.X + dragAccX / scale;
                        double rawY = dragOrigDip.Y + dragAccY / scale;
                        bool snapEnabled = (Keyboard.Modifiers & ModifierKeys.Alt) == 0;

                        double? guideX, guideY;
                        bool blocked;
                        Rect solved = SolveDraggedZoneRect(
                            new Rect(rawX, rawY, dragOrigDip.Width, dragOrigDip.Height),
                            lastValidDip,
                            workDipW, workDipH, scale,
                            peerRects, snapEnabled,
                            out guideX, out guideY, out blocked);

                        lastValidDip = solved;
                        Canvas.SetLeft(block, Math.Round(solved.X * scale));
                        Canvas.SetTop(block, Math.Round(solved.Y * scale));
                        block.BorderBrush = blocked ? UiTheme.BrushHex("#F59E0B", 255) : UiTheme.BrushHex(accentHex, 255);
                        UpdateSnapGuides(snapLineV, snapLineH, guideX, guideY, scale);
                    };
                    moveThumb.DragCompleted += delegate
                    {
                        _isBlueprintDragging = false;
                        snapLineV.Visibility = Visibility.Collapsed;
                        snapLineH.Visibility = Visibility.Collapsed;
                        block.BorderBrush = normalBorderBrush;
                        Panel.SetZIndex(block, isSel ? 520 : 480);

                        if (!dragMoved)
                        {
                            _selectedZoneId = zone.Id;
                            RenderActiveTab();
                            return;
                        }

                        zone.FreeX = Math.Round(lastValidDip.X, 1);
                        zone.FreeY = Math.Round(lastValidDip.Y, 1);
                        zone.FreeW = Math.Round(lastValidDip.Width, 1);
                        zone.FreeH = Math.Round(lastValidDip.Height, 1);
                        zone.CustomPosition = true;
                        zoneRectsDip[zone.Id] = lastValidDip;

                        _engine.SaveConfig();
                        if (_onSyncZoneFrames != null) _onSyncZoneFrames();
                        SetStatus(string.Format("已自由定位「{0}」至 ({1:0.#}, {2:0.#}) DIP，并实时同步真实桌面",
                            zone.Name, zone.FreeX.Value, zone.FreeY.Value));
                        RenderActiveTab();
                    };
                    Grid.SetRowSpan(moveThumb, 2);
                    bGrid.Children.Add(moveThumb);

                    // 8-way resize handles when selected
                    if (isSel)
                    {
                        AttachEightWayResizeHandles(
                            bGrid, block, zone, accentHex, normalBorderBrush,
                            zoneRectsDip, bp.ObstacleRects,
                            workDipW, workDipH, scale,
                            snapLineV, snapLineH);
                    }

                    block.MouseLeftButtonDown += delegate
                    {
                        if (!string.Equals(_selectedZoneId, zone.Id, StringComparison.OrdinalIgnoreCase))
                        {
                            _selectedZoneId = zone.Id;
                            RenderActiveTab();
                        }
                    };

                    block.Child = bGrid;
                    mapCanvas.Children.Add(block);
                }

                if (bp.UpdateSelectedZoneContextBar != null) bp.UpdateSelectedZoneContextBar();

                var roundedClip = new Border
                {
                    Width = mapW,
                    Height = mapH,
                    CornerRadius = new CornerRadius(11),
                    ClipToBounds = true,
                    HorizontalAlignment = HorizontalAlignment.Center,
                    VerticalAlignment = VerticalAlignment.Center,
                    BorderBrush = UiTheme.BrushHex("#FFFFFF", 48),
                    BorderThickness = new Thickness(1),
                    Child = mapCanvas,
                    SnapsToDevicePixels = true
                };
                blueprintHost.Children.Clear();
                blueprintHost.Children.Add(roundedClip);
            };

            // Render immediately at estimated size + re-render at exact 1:1 native pixel size whenever layout settles or window resizes!
            double initW = Math.Max(520, (ActualWidth > 400 ? ActualWidth : Width) - 560);
            double initH = Math.Max(340, (ActualHeight > 300 ? ActualHeight : Height) - 245);
            populateBlueprint(initW, initH);

            double lastBuiltW = 0, lastBuiltH = 0;
            bp.RefreshBlueprintInPlace = delegate
            {
                double rw = lastBuiltW > 120 ? lastBuiltW : initW;
                double rh = lastBuiltH > 80 ? lastBuiltH : initH;
                populateBlueprint(rw, rh);
            };
            blueprintHost.SizeChanged += delegate(object s, SizeChangedEventArgs e)
            {
                double nw = Math.Floor(e.NewSize.Width);
                double nh = Math.Floor(e.NewSize.Height);
                if (nw < 120 || nh < 80) return;
                if (Math.Abs(nw - lastBuiltW) < 4 && Math.Abs(nh - lastBuiltH) < 4) return;
                lastBuiltW = nw;
                lastBuiltH = nh;
                populateBlueprint(nw, nh);
            };

            canvasFrame.Child = blueprintHost;
            Grid.SetRow(canvasFrame, 1);
            leftStack.Children.Add(canvasFrame);

            var bottomDock = new StackPanel();
            bottomDock.Children.Add(BuildSelectedZoneContextBar(bp, waW, waH));
            bottomDock.Children.Add(BuildBlueprintQuickBarStrip(bp));
            Grid.SetRow(bottomDock, 2);
            leftStack.Children.Add(bottomDock);

            Grid.SetColumn(leftStack, 0);
            grid.Children.Add(leftStack);

            var rightPanel = BuildSelectedZoneInspectorPanel();
            Grid.SetColumn(rightPanel, 1);
            grid.Children.Add(rightPanel);
            return grid;
        }

        private DesktopZoneConfig CreateNewCustomZone(double workW, double workH)
        {
            double defaultW = Math.Min(320.0, Math.Max(180.0, workW * 0.22));
            double defaultH = Math.Min(210.0, Math.Max(130.0, workH * 0.24));
            double cx = Math.Round(Math.Max(16.0, (workW - defaultW) / 2.0), 1);
            double cy = Math.Round(Math.Max(64.0, (workH - defaultH) / 2.0), 1);
            return new DesktopZoneConfig
            {
                Id = "zone_" + DateTime.Now.Ticks.ToString().Substring(10),
                Name = "自定义分区",
                Accent = "#5B7BEA",
                Symbol = "✦",
                Description = "自定义功能区域",
                StartCol = Math.Max(0, _engine.Config.GridTotalCols / 2 - 2),
                StartRow = 1,
                Cols = 4,
                Rows = 3,
                FreeX = cx,
                FreeY = cy,
                FreeW = Math.Round(defaultW, 1),
                FreeH = Math.Round(defaultH, 1),
                CustomPosition = true,
                AutoSize = false
            };
        }

        private Dictionary<string, Rect> ComputeAllZoneWorkAreaRectsDip(
            List<DesktopZoneConfig> zones,
            double workLeftDip,
            double workTopDip,
            double workDipW,
            double workDipH,
            double cellDipW,
            double cellDipH,
            double dpiScaleX,
            double dpiScaleY,
            DesktopLayoutSnapshotDto hostSnapshot)
        {
            var result = new Dictionary<string, Rect>(StringComparer.OrdinalIgnoreCase);
            double wingMargin = 18.0;
            double wingTop = 18.0;
            double wingGap = (_engine != null && _engine.Config != null)
                ? DeskPilotConfig.ClampBentoMagneticGapPx(_engine.Config.BentoMagneticGapPx)
                : 10.0;
            double wingW = Math.Max(220.0, Math.Min(420.0, workDipW * 0.30));
            double leftCursorY = wingTop;
            double rightCursorY = wingTop;
            int autoIndex = 0;

            foreach (var zone in zones)
            {
                Rect hostZoneRect;
                if (TryFindHostLayoutRect(
                    hostSnapshot,
                    "spatial_zone",
                    new[] { "spatial::" + zone.Id, "zone:" + zone.Id, "spatial:" + zone.Id, zone.Id },
                    workDipW,
                    workDipH,
                    out hostZoneRect))
                {
                    result[zone.Id] = hostZoneRect;
                    continue;
                }

                double fallbackW = Math.Max(140.0, Math.Min(wingW, Math.Max(1, zone.Cols) * cellDipW));
                double fallbackH = Math.Max(100.0, Math.Min(workDipH * 0.45, Math.Max(1, zone.Rows) * cellDipH));

                if (zone.FreeX.HasValue && zone.FreeY.HasValue)
                {
                    double w = (zone.FreeW.HasValue && zone.FreeW.Value > 20.0) ? zone.FreeW.Value : fallbackW;
                    double h = (zone.FreeH.HasValue && zone.FreeH.Value > 20.0) ? zone.FreeH.Value : fallbackH;
                    w = Math.Max(120.0, Math.Min(workDipW, w));
                    h = Math.Max(84.0, Math.Min(workDipH, h));
                    double x = Math.Max(0.0, Math.Min(workDipW - w, zone.FreeX.Value));
                    double y = Math.Max(0.0, Math.Min(workDipH - h, zone.FreeY.Value));
                    result[zone.Id] = new Rect(x, y, w, h);
                    continue;
                }

                string wing = (zone.BentoWing ?? "").Trim().ToLowerInvariant();
                if (wing == "left" || wing == "right" || zone.BentoCol >= 0 || zone.BentoRow >= 0)
                {
                    bool isRight = wing == "right" || (wing != "left" && (autoIndex % 2 == 1));
                    autoIndex++;
                    double wingOriginX = isRight ? Math.Max(wingMargin, workDipW - wingMargin - wingW) : wingMargin;
                    double colUnit = wingW / 4.0;
                    double rowUnit = 86.0;
                    int bCols = zone.BentoCols > 0 ? Math.Min(4, zone.BentoCols) : Math.Max(2, Math.Min(4, zone.Cols));
                    int bRows = zone.BentoRows > 0 ? Math.Min(6, zone.BentoRows) : Math.Max(2, Math.Min(4, zone.Rows));
                    double w = Math.Max(120.0, Math.Min(wingW, bCols * colUnit));
                    double h = Math.Max(92.0, Math.Min(workDipH - wingTop - 24.0, bRows * rowUnit));
                    double x = zone.BentoCol >= 0 ? (wingOriginX + Math.Min(3, zone.BentoCol) * colUnit) : wingOriginX;
                    double y;
                    if (zone.BentoRow >= 0)
                    {
                        y = wingTop + zone.BentoRow * rowUnit;
                    }
                    else if (isRight)
                    {
                        y = rightCursorY;
                        rightCursorY += h + wingGap;
                    }
                    else
                    {
                        y = leftCursorY;
                        leftCursorY += h + wingGap;
                    }
                    x = Math.Max(0.0, Math.Min(workDipW - w, x));
                    y = Math.Max(0.0, Math.Min(workDipH - h, y));
                    result[zone.Id] = new Rect(x, y, w, h);
                }
                else if (zone.CustomPosition && (zone.StartCol > 0 || zone.StartRow > 0))
                {
                    double gridOriginX = Math.Max(8.0, (_engine.Config.MarginLeftPx / Math.Max(1.0, dpiScaleX)) - workLeftDip);
                    double gridOriginY = Math.Max(8.0, (_engine.Config.MarginTopPx / Math.Max(1.0, dpiScaleY)) - workTopDip);
                    double w = Math.Max(120.0, Math.Min(workDipW, Math.Max(1, zone.Cols) * cellDipW));
                    double h = Math.Max(84.0, Math.Min(workDipH, Math.Max(1, zone.Rows) * cellDipH));
                    double x = Math.Max(0.0, Math.Min(workDipW - w, gridOriginX + zone.StartCol * cellDipW));
                    double y = Math.Max(0.0, Math.Min(workDipH - h, gridOriginY + zone.StartRow * cellDipH));
                    result[zone.Id] = new Rect(x, y, w, h);
                }
                else
                {
                    // Auto dual-wing preview for legacy/reset zones
                    bool isRight = (autoIndex % 2 == 1);
                    autoIndex++;
                    double w = Math.Max(160.0, Math.Min(wingW, fallbackW));
                    double h = Math.Max(110.0, Math.Min((workDipH - wingTop - 40.0) / 2.2, fallbackH));
                    double x = isRight ? Math.Max(wingMargin, workDipW - wingMargin - w) : wingMargin;
                    double y = isRight ? rightCursorY : leftCursorY;
                    if (isRight) rightCursorY += h + wingGap;
                    else leftCursorY += h + wingGap;
                    x = Math.Max(0.0, Math.Min(workDipW - w, x));
                    y = Math.Max(0.0, Math.Min(workDipH - h, y));
                    result[zone.Id] = new Rect(x, y, w, h);
                }
            }
            return result;
        }

        private Grid BuildZoneCardContent(
            DesktopZoneConfig zone,
            List<DesktopItem> zoneItems,
            string accentHex,
            double cardW,
            double cardH,
            bool isSel)
        {
            var bGrid = new Grid { ClipToBounds = true };
            bool hideHeader = string.Equals(zone.BentoHeaderMode, "hide", StringComparison.OrdinalIgnoreCase);
            double headerH = hideHeader
                ? Math.Round(Math.Max(12.0, Math.Min(15.0, cardH * 0.28)))
                : Math.Round(Math.Max(17.0, Math.Min(22.0, cardH * 0.30)));
            bGrid.RowDefinitions.Add(new RowDefinition { Height = new GridLength(headerH) });
            bGrid.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });

            var titleBar = new Border
            {
                Background = hideHeader
                    ? UiTheme.BrushHex("#09111E", isSel ? (byte)110 : (byte)48)
                    : UiTheme.BrushHex("#09111E", 195),
                CornerRadius = new CornerRadius(9.5, 9.5, 0, 0),
                Padding = new Thickness(6, 0, 6, 0),
                IsHitTestVisible = false
            };
            var tbDock = new DockPanel();

            var countBadge = new Border
            {
                Background = UiTheme.BrushHex(accentHex, 68),
                CornerRadius = new CornerRadius(5),
                Padding = new Thickness(4.5, 0, 4.5, 0),
                VerticalAlignment = VerticalAlignment.Center,
                Margin = new Thickness(3, 0, 0, 0)
            };
            countBadge.Child = new TextBlock
            {
                Text = zoneItems.Count.ToString(),
                FontSize = 9.0,
                FontWeight = FontWeights.Bold,
                Foreground = Brushes.White
            };
            DockPanel.SetDock(countBadge, Dock.Right);
            tbDock.Children.Add(countBadge);

            var titleLeft = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            titleLeft.Children.Add(new Ellipse
            {
                Width = 5.5,
                Height = 5.5,
                Fill = UiTheme.BrushHex(accentHex),
                Margin = new Thickness(0, 0, 4.5, 0),
                VerticalAlignment = VerticalAlignment.Center
            });
            titleLeft.Children.Add(new TextBlock
            {
                Text = hideHeader ? (zone.Name + "（隐标题）") : zone.Name,
                FontSize = hideHeader ? 9.0 : 10.0,
                FontWeight = FontWeights.SemiBold,
                Foreground = hideHeader ? UiTheme.BrushHex("#CBD5E1", 190) : Brushes.White,
                TextTrimming = TextTrimming.CharacterEllipsis,
                VerticalAlignment = VerticalAlignment.Center
            });
            tbDock.Children.Add(titleLeft);
            titleBar.Child = tbDock;
            Grid.SetRow(titleBar, 0);
            bGrid.Children.Add(titleBar);

            // Compact zero-clipping miniature icon grid (cached real icons first, refined glass micro-tiles fallback)
            double borderTwice = isSel ? 4.0 : 2.5;
            const double padX = 4.0;
            const double padY = 3.0;
            double bodyW = Math.Max(0.0, cardW - borderTwice - padX * 2.0);
            double bodyH = Math.Max(0.0, cardH - headerH - borderTwice - padY * 2.0);

            if (zoneItems.Count == 0)
            {
                if (bodyH >= 12.0)
                {
                    var emptyTb = new TextBlock
                    {
                        Text = "空分区",
                        FontSize = 9.5,
                        Foreground = UiTheme.BrushHex("#CBD5E1", 130),
                        HorizontalAlignment = HorizontalAlignment.Center,
                        VerticalAlignment = VerticalAlignment.Center,
                        IsHitTestVisible = false
                    };
                    Grid.SetRow(emptyTb, 1);
                    bGrid.Children.Add(emptyTb);
                }
            }
            else
            {
                double gap = bodyW >= 96.0 ? 3.0 : 2.0;
                int targetCols = bodyW >= 150.0 ? 6 : (bodyW >= 112.0 ? 5 : (bodyW >= 78.0 ? 4 : 3));
                double idealCell = Math.Floor((bodyW - gap * (targetCols - 1)) / targetCols);
                double cell = Math.Max(12.0, Math.Min(18.0, idealCell));
                int maxCols = (int)Math.Floor((bodyW + gap) / (cell + gap));
                int maxRows = (int)Math.Floor((bodyH + gap) / (cell + gap));

                if (maxCols < 1 || maxRows < 1)
                {
                    if (bodyH >= 11.0 && bodyW >= 24.0)
                    {
                        var compactPill = new Border
                        {
                            CornerRadius = new CornerRadius(5),
                            Background = UiTheme.BrushHex(accentHex, 52),
                            BorderBrush = UiTheme.BrushHex("#FFFFFF", 65),
                            BorderThickness = new Thickness(0.75),
                            Padding = new Thickness(5, 0.5, 5, 0.5),
                            HorizontalAlignment = HorizontalAlignment.Center,
                            VerticalAlignment = VerticalAlignment.Center,
                            IsHitTestVisible = false
                        };
                        compactPill.Child = new TextBlock
                        {
                            Text = zoneItems.Count + " 项",
                            FontSize = 8.5,
                            FontWeight = FontWeights.SemiBold,
                            Foreground = UiTheme.BrushHex("#F1F5F9", 230)
                        };
                        Grid.SetRow(compactPill, 1);
                        bGrid.Children.Add(compactPill);
                    }
                }
                else
                {
                    int capacity = maxCols * maxRows;
                    bool hasOverflow = zoneItems.Count > capacity;
                    int visibleItems = hasOverflow ? Math.Max(0, capacity - 1) : zoneItems.Count;
                    int totalSlots = hasOverflow ? capacity : visibleItems;
                    int usedRows = Math.Max(1, (int)Math.Ceiling(totalSlots / (double)maxCols));
                    double gridW = maxCols * cell + Math.Max(0, maxCols - 1) * gap;
                    double gridH = usedRows * cell + Math.Max(0, usedRows - 1) * gap;

                    var iconCanvas = new Canvas
                    {
                        Width = gridW,
                        Height = gridH,
                        Margin = new Thickness(padX, padY, padX, padY),
                        HorizontalAlignment = HorizontalAlignment.Left,
                        VerticalAlignment = VerticalAlignment.Top,
                        ClipToBounds = true,
                        IsHitTestVisible = false
                    };

                    for (int i = 0; i < visibleItems; i++)
                    {
                        var item = zoneItems[i];
                        int col = i % maxCols;
                        int row = i / maxCols;
                        double tx = Math.Round(col * (cell + gap));
                        double ty = Math.Round(row * (cell + gap));

                        BitmapSource cachedIcon = item != null ? IconService.TryGetCached(item) : null;
                        bool isDir = item != null && string.Equals(item.Kind, "directory", StringComparison.OrdinalIgnoreCase);
                        bool hasSeverity = item != null && !string.IsNullOrEmpty(item.CleanupSeverity);

                        Border tile;
                        if (cachedIcon != null)
                        {
                            var img = new Image
                            {
                                Source = cachedIcon,
                                Width = Math.Max(8.0, cell - 2.0),
                                Height = Math.Max(8.0, cell - 2.0),
                                Stretch = Stretch.Uniform,
                                HorizontalAlignment = HorizontalAlignment.Center,
                                VerticalAlignment = VerticalAlignment.Center
                            };
                            RenderOptions.SetBitmapScalingMode(img, BitmapScalingMode.Fant);
                            tile = new Border
                            {
                                Width = cell,
                                Height = cell,
                                CornerRadius = new CornerRadius(Math.Max(2.5, cell * 0.24)),
                                Background = UiTheme.BrushHex("#FFFFFF", 24),
                                BorderBrush = hasSeverity
                                    ? UiTheme.BrushHex(FormatUtil.SeverityColorHex(item.CleanupSeverity), 210)
                                    : UiTheme.BrushHex("#FFFFFF", 42),
                                BorderThickness = new Thickness(0.7),
                                Child = img,
                                SnapsToDevicePixels = true
                            };
                        }
                        else
                        {
                            string itemName = item != null && !string.IsNullOrEmpty(item.Name) ? item.Name.Trim() : "";
                            string initial = itemName.Length > 0 ? itemName.Substring(0, 1).ToUpperInvariant() : "•";
                            tile = new Border
                            {
                                Width = cell,
                                Height = cell,
                                CornerRadius = new CornerRadius(Math.Max(2.5, cell * 0.26)),
                                Background = isDir
                                    ? UiTheme.BrushHex("#F59E0B", 76)
                                    : UiTheme.BrushHex("#38BDF8", 60),
                                BorderBrush = hasSeverity
                                    ? UiTheme.BrushHex(FormatUtil.SeverityColorHex(item.CleanupSeverity), 215)
                                    : (isDir ? UiTheme.BrushHex("#FDE68A", 125) : UiTheme.BrushHex("#BAE6FD", 115)),
                                BorderThickness = new Thickness(0.75),
                                SnapsToDevicePixels = true,
                                Child = new TextBlock
                                {
                                    Text = initial,
                                    FontSize = Math.Max(6.5, Math.Min(9.0, cell * 0.46)),
                                    FontWeight = FontWeights.SemiBold,
                                    Foreground = isDir ? UiTheme.BrushHex("#FEF3C7", 245) : UiTheme.BrushHex("#F0F9FF", 240),
                                    HorizontalAlignment = HorizontalAlignment.Center,
                                    VerticalAlignment = VerticalAlignment.Center
                                }
                            };
                        }

                        Canvas.SetLeft(tile, tx);
                        Canvas.SetTop(tile, ty);
                        iconCanvas.Children.Add(tile);
                    }

                    if (hasOverflow)
                    {
                        int slot = capacity - 1;
                        int col = slot % maxCols;
                        int row = slot / maxCols;
                        int remaining = zoneItems.Count - visibleItems;
                        string moreText = remaining > 99 ? "99+" : ("+" + remaining);
                        var moreTile = new Border
                        {
                            Width = cell,
                            Height = cell,
                            CornerRadius = new CornerRadius(Math.Max(2.5, cell * 0.26)),
                            Background = UiTheme.BrushHex(accentHex, 86),
                            BorderBrush = UiTheme.BrushHex("#FFFFFF", 95),
                            BorderThickness = new Thickness(0.75),
                            SnapsToDevicePixels = true,
                            Child = new TextBlock
                            {
                                Text = moreText,
                                FontSize = Math.Max(6.2, Math.Min(8.0, cell * 0.40)),
                                FontWeight = FontWeights.Bold,
                                Foreground = Brushes.White,
                                HorizontalAlignment = HorizontalAlignment.Center,
                                VerticalAlignment = VerticalAlignment.Center
                            }
                        };
                        Canvas.SetLeft(moreTile, Math.Round(col * (cell + gap)));
                        Canvas.SetTop(moreTile, Math.Round(row * (cell + gap)));
                        iconCanvas.Children.Add(moreTile);
                    }

                    Grid.SetRow(iconCanvas, 1);
                    bGrid.Children.Add(iconCanvas);
                }
            }

            return bGrid;
        }

        private static List<Rect> CollectCollisionPeers(string selfZoneId, Dictionary<string, Rect> zoneRects, List<Rect> obstacles)
        {
            var peers = new List<Rect>();
            if (zoneRects != null)
            {
                foreach (var kv in zoneRects)
                {
                    if (!string.Equals(kv.Key, selfZoneId, StringComparison.OrdinalIgnoreCase))
                        peers.Add(kv.Value);
                }
            }
            if (obstacles != null)
            {
                foreach (var ob in obstacles)
                {
                    if (ob.Width > 1.0 && ob.Height > 1.0)
                        peers.Add(ob);
                }
            }
            return peers;
        }

        private static bool HasRectOverlap(Rect candidate, List<Rect> peers, double paddingDip)
        {
            if (peers == null || peers.Count == 0) return false;
            var expanded = new Rect(
                candidate.X - paddingDip,
                candidate.Y - paddingDip,
                candidate.Width + paddingDip * 2.0,
                candidate.Height + paddingDip * 2.0);
            for (int i = 0; i < peers.Count; i++)
            {
                if (expanded.IntersectsWith(peers[i])) return true;
            }
            return false;
        }

        private static Rect SolveDraggedZoneRect(
            Rect raw,
            Rect lastValid,
            double workW,
            double workH,
            double scale,
            List<Rect> peers,
            bool snapEnabled,
            out double? guideX,
            out double? guideY,
            out bool blocked)
        {
            guideX = null;
            guideY = null;
            blocked = false;

            double x = Math.Max(0.0, Math.Min(workW - raw.Width, raw.X));
            double y = Math.Max(0.0, Math.Min(workH - raw.Height, raw.Y));

            if (snapEnabled)
            {
                double tolDip = 6.0 / Math.Max(0.15, scale);
                double bestDx = tolDip + 1.0;
                double bestDy = tolDip + 1.0;

                // Snap to canvas center / margins
                double[] xTargets = new[] { 12.0, (workW - raw.Width) / 2.0, workW - raw.Width - 12.0 };
                foreach (double tx in xTargets)
                {
                    double d = Math.Abs(x - tx);
                    if (d < bestDx)
                    {
                        bestDx = d;
                        x = tx;
                        guideX = (Math.Abs(tx - (workW - raw.Width) / 2.0) < 0.5) ? (workW / 2.0) : tx;
                    }
                }
                double[] yTargets = new[] { 12.0, (workH - raw.Height) / 2.0, workH - raw.Height - 12.0 };
                foreach (double ty in yTargets)
                {
                    double d = Math.Abs(y - ty);
                    if (d < bestDy)
                    {
                        bestDy = d;
                        y = ty;
                        guideY = (Math.Abs(ty - (workH - raw.Height) / 2.0) < 0.5) ? (workH / 2.0) : ty;
                    }
                }

                // Snap to peer edges & gap-aligned edges
                const double gap = 8.0;
                if (peers != null)
                {
                    foreach (var p in peers)
                    {
                        double[] pXs = new[] { p.Left, p.Right + gap, p.Right - raw.Width, p.Left - raw.Width - gap };
                        double[] gXs = new[] { p.Left, p.Right, p.Right, p.Left };
                        for (int i = 0; i < pXs.Length; i++)
                        {
                            double d = Math.Abs(x - pXs[i]);
                            if (d < bestDx)
                            {
                                bestDx = d;
                                x = Math.Max(0.0, Math.Min(workW - raw.Width, pXs[i]));
                                guideX = gXs[i];
                            }
                        }

                        double[] pYs = new[] { p.Top, p.Bottom + gap, p.Bottom - raw.Height, p.Top - raw.Height - gap };
                        double[] gYs = new[] { p.Top, p.Bottom, p.Bottom, p.Top };
                        for (int i = 0; i < pYs.Length; i++)
                        {
                            double d = Math.Abs(y - pYs[i]);
                            if (d < bestDy)
                            {
                                bestDy = d;
                                y = Math.Max(0.0, Math.Min(workH - raw.Height, pYs[i]));
                                guideY = gYs[i];
                            }
                        }
                    }
                }
            }

            var cand = new Rect(x, y, raw.Width, raw.Height);
            if (!HasRectOverlap(cand, peers, 4.0)) return cand;

            // Try axis-separated slide so dragging smoothly glides along obstacles
            var slideX = new Rect(x, lastValid.Y, raw.Width, raw.Height);
            if (!HasRectOverlap(slideX, peers, 4.0))
            {
                blocked = true;
                return slideX;
            }
            var slideY = new Rect(lastValid.X, y, raw.Width, raw.Height);
            if (!HasRectOverlap(slideY, peers, 4.0))
            {
                blocked = true;
                return slideY;
            }

            blocked = true;
            return lastValid;
        }

        private static void UpdateSnapGuides(Line snapLineV, Line snapLineH, double? guideX, double? guideY, double scale)
        {
            if (guideX.HasValue)
            {
                double sx = Math.Round(guideX.Value * scale) + 0.5;
                snapLineV.X1 = sx;
                snapLineV.X2 = sx;
                snapLineV.Visibility = Visibility.Visible;
            }
            else
            {
                snapLineV.Visibility = Visibility.Collapsed;
            }

            if (guideY.HasValue)
            {
                double sy = Math.Round(guideY.Value * scale) + 0.5;
                snapLineH.Y1 = sy;
                snapLineH.Y2 = sy;
                snapLineH.Visibility = Visibility.Visible;
            }
            else
            {
                snapLineH.Visibility = Visibility.Collapsed;
            }
        }

        private void AttachEightWayResizeHandles(
            Grid bGrid,
            Border block,
            DesktopZoneConfig zone,
            string accentHex,
            Brush normalBorderBrush,
            Dictionary<string, Rect> zoneRectsDip,
            List<Rect> obstacles,
            double workDipW,
            double workDipH,
            double scale,
            Line snapLineV,
            Line snapLineH)
        {
            const double minW = 120.0;
            const double minH = 84.0;

            Action<int, int, Cursor, HorizontalAlignment, VerticalAlignment, double, double, bool> addHandle =
                delegate(int dirX, int dirY, Cursor cursor, HorizontalAlignment ha, VerticalAlignment va, double w, double h, bool visibleDot)
                {
                    var thumb = new Thumb
                    {
                        Width = w,
                        Height = h,
                        HorizontalAlignment = ha,
                        VerticalAlignment = va,
                        Cursor = cursor,
                        ToolTip = "拖动调整分区尺寸（防重叠保护，按住 Alt 临时关闭磁吸）"
                    };

                    if (visibleDot)
                    {
                        var tpl = new ControlTemplate(typeof(Thumb));
                        var dot = new FrameworkElementFactory(typeof(Border));
                        dot.SetValue(Border.WidthProperty, 8.0);
                        dot.SetValue(Border.HeightProperty, 8.0);
                        dot.SetValue(Border.CornerRadiusProperty, new CornerRadius(4.0));
                        dot.SetValue(Border.BackgroundProperty, UiTheme.BrushHex(accentHex, 255));
                        dot.SetValue(Border.BorderBrushProperty, Brushes.White);
                        dot.SetValue(Border.BorderThicknessProperty, new Thickness(1.2));
                        dot.SetValue(FrameworkElement.HorizontalAlignmentProperty, HorizontalAlignment.Center);
                        dot.SetValue(FrameworkElement.VerticalAlignmentProperty, VerticalAlignment.Center);
                        tpl.VisualTree = dot;
                        thumb.Template = tpl;
                        thumb.Margin = new Thickness(
                            dirX < 0 ? -4 : 0,
                            dirY < 0 ? -4 : 0,
                            dirX > 0 ? -4 : 0,
                            dirY > 0 ? -4 : 0);
                    }
                    else
                    {
                        thumb.Opacity = 0;
                    }

                    double accX = 0, accY = 0;
                    Rect origDip = Rect.Empty;
                    Rect validDip = Rect.Empty;
                    bool moved = false;
                    List<Rect> peers = null;

                    thumb.DragStarted += delegate
                    {
                        _isBlueprintDragging = true;
                        accX = 0;
                        accY = 0;
                        origDip = zoneRectsDip[zone.Id];
                        validDip = origDip;
                        moved = false;
                        peers = CollectCollisionPeers(zone.Id, zoneRectsDip, obstacles);
                        Panel.SetZIndex(block, 705);
                    };
                    thumb.DragDelta += delegate(object s, DragDeltaEventArgs e)
                    {
                        accX += e.HorizontalChange;
                        accY += e.VerticalChange;
                        if (!moved && Math.Abs(accX) < 2.0 && Math.Abs(accY) < 2.0) return;
                        moved = true;

                        double left = origDip.Left;
                        double right = origDip.Right;
                        double top = origDip.Top;
                        double bottom = origDip.Bottom;

                        if (dirX < 0) left = Math.Max(0.0, Math.Min(right - minW, origDip.Left + accX / scale));
                        if (dirX > 0) right = Math.Min(workDipW, Math.Max(left + minW, origDip.Right + accX / scale));
                        if (dirY < 0) top = Math.Max(0.0, Math.Min(bottom - minH, origDip.Top + accY / scale));
                        if (dirY > 0) bottom = Math.Min(workDipH, Math.Max(top + minH, origDip.Bottom + accY / scale));

                        double? guideX = null;
                        double? guideY = null;
                        if ((Keyboard.Modifiers & ModifierKeys.Alt) == 0 && peers != null)
                        {
                            double tolDip = 6.0 / Math.Max(0.15, scale);
                            foreach (var p in peers)
                            {
                                if (dirX < 0 && Math.Abs(left - p.Left) <= tolDip) { left = p.Left; guideX = p.Left; }
                                else if (dirX < 0 && Math.Abs(left - (p.Right + 8.0)) <= tolDip) { left = p.Right + 8.0; guideX = p.Right; }
                                if (dirX > 0 && Math.Abs(right - p.Right) <= tolDip) { right = p.Right; guideX = p.Right; }
                                else if (dirX > 0 && Math.Abs(right - (p.Left - 8.0)) <= tolDip) { right = p.Left - 8.0; guideX = p.Left; }

                                if (dirY < 0 && Math.Abs(top - p.Top) <= tolDip) { top = p.Top; guideY = p.Top; }
                                else if (dirY < 0 && Math.Abs(top - (p.Bottom + 8.0)) <= tolDip) { top = p.Bottom + 8.0; guideY = p.Bottom; }
                                if (dirY > 0 && Math.Abs(bottom - p.Bottom) <= tolDip) { bottom = p.Bottom; guideY = p.Bottom; }
                                else if (dirY > 0 && Math.Abs(bottom - (p.Top - 8.0)) <= tolDip) { bottom = p.Top - 8.0; guideY = p.Top; }
                            }
                        }

                        if (right - left < minW || bottom - top < minH) return;
                        var cand = new Rect(left, top, right - left, bottom - top);
                        if (HasRectOverlap(cand, peers, 4.0))
                        {
                            block.BorderBrush = UiTheme.BrushHex("#F59E0B", 255);
                            return;
                        }

                        validDip = cand;
                        block.BorderBrush = UiTheme.BrushHex(accentHex, 255);
                        Canvas.SetLeft(block, Math.Round(cand.X * scale));
                        Canvas.SetTop(block, Math.Round(cand.Y * scale));
                        block.Width = Math.Max(46.0, Math.Round(cand.Width * scale));
                        block.Height = Math.Max(34.0, Math.Round(cand.Height * scale));
                        UpdateSnapGuides(snapLineV, snapLineH, guideX, guideY, scale);
                    };
                    thumb.DragCompleted += delegate
                    {
                        _isBlueprintDragging = false;
                        snapLineV.Visibility = Visibility.Collapsed;
                        snapLineH.Visibility = Visibility.Collapsed;
                        block.BorderBrush = normalBorderBrush;
                        Panel.SetZIndex(block, 520);
                        if (!moved) return;

                        zone.FreeX = Math.Round(validDip.X, 1);
                        zone.FreeY = Math.Round(validDip.Y, 1);
                        zone.FreeW = Math.Round(validDip.Width, 1);
                        zone.FreeH = Math.Round(validDip.Height, 1);
                        zone.CustomPosition = true;
                        zone.AutoSize = false;
                        zoneRectsDip[zone.Id] = validDip;

                        _engine.SaveConfig();
                        if (_onSyncZoneFrames != null) _onSyncZoneFrames();
                        SetStatus(string.Format("已缩放「{0}」为 {1:0.#}×{2:0.#} DIP，并实时同步真实桌面",
                            zone.Name, zone.FreeW.Value, zone.FreeH.Value));
                        RenderActiveTab();
                    };

                    Grid.SetRowSpan(thumb, 2);
                    bGrid.Children.Add(thumb);
                };

            // 4 edges
            addHandle(0, -1, Cursors.SizeNS, HorizontalAlignment.Stretch, VerticalAlignment.Top, double.NaN, 6.0, false);
            addHandle(0, 1, Cursors.SizeNS, HorizontalAlignment.Stretch, VerticalAlignment.Bottom, double.NaN, 6.0, false);
            addHandle(-1, 0, Cursors.SizeWE, HorizontalAlignment.Left, VerticalAlignment.Stretch, 6.0, double.NaN, false);
            addHandle(1, 0, Cursors.SizeWE, HorizontalAlignment.Right, VerticalAlignment.Stretch, 6.0, double.NaN, false);

            // 4 corners (visible glowing handles)
            addHandle(-1, -1, Cursors.SizeNWSE, HorizontalAlignment.Left, VerticalAlignment.Top, 12.0, 12.0, true);
            addHandle(1, -1, Cursors.SizeNESW, HorizontalAlignment.Right, VerticalAlignment.Top, 12.0, 12.0, true);
            addHandle(-1, 1, Cursors.SizeNESW, HorizontalAlignment.Left, VerticalAlignment.Bottom, 12.0, 12.0, true);
            addHandle(1, 1, Cursors.SizeNWSE, HorizontalAlignment.Right, VerticalAlignment.Bottom, 12.0, 12.0, true);
        }

        private Border BuildSelectedZoneContextBar(ZoneBlueprintState bp, double defaultWorkW, double defaultWorkH)
        {
            var bar = new Border
            {
                CornerRadius = new CornerRadius(11),
                Background = UiTheme.InnerCardBg(GlassMode),
                BorderBrush = UiTheme.JadeCardRim(GlassMode),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(10, 5.5, 10, 5.5),
                Margin = new Thickness(0, 0, 14, 6),
                UseLayoutRounding = true,
                SnapsToDevicePixels = true
            };

            var dock = new DockPanel { LastChildFill = true };
            var actions = new StackPanel
            {
                Orientation = Orientation.Horizontal,
                VerticalAlignment = VerticalAlignment.Center
            };
            DockPanel.SetDock(actions, Dock.Right);

            Func<DesktopZoneConfig> resolveSelectedZone = delegate
            {
                if (_engine == null || _engine.Config == null || _engine.Config.Zones == null || _engine.Config.Zones.Count == 0)
                    return null;
                if (!string.IsNullOrEmpty(_selectedZoneId))
                {
                    var found = _engine.Config.Zones.FirstOrDefault(z => string.Equals(z.Id, _selectedZoneId, StringComparison.OrdinalIgnoreCase));
                    if (found != null) return found;
                }
                return _engine.Config.Zones[0];
            };

            Func<string, string, Action, Button> makeCtxBtn = delegate(string text, string tip, Action onClick)
            {
                var btn = MakeActionBtn(text, "#1E293B", "#E2E8F0", onClick);
                btn.FontSize = 10.6;
                btn.Padding = new Thickness(8, 2.5, 8, 2.5);
                btn.Margin = new Thickness(4, 0, 0, 0);
                btn.ToolTip = tip;
                return btn;
            };

            Button btnToggleHeader = null;
            btnToggleHeader = makeCtxBtn(
                "隐藏标题",
                "切换当前选中分区标题栏显隐",
                delegate
                {
                    var zone = resolveSelectedZone();
                    if (zone == null) return;
                    bool headerHidden = string.Equals(zone.BentoHeaderMode, "hide", StringComparison.OrdinalIgnoreCase);
                    zone.BentoHeaderMode = headerHidden ? "show" : "hide";
                    _engine.SaveConfig();
                    if (_onSyncZoneFrames != null) _onSyncZoneFrames();
                    SetStatus(string.Format("已{0}「{1}」的分区标题栏", headerHidden ? "显示" : "隐藏", zone.Name));
                    RenderActiveTab();
                });
            actions.Children.Add(btnToggleHeader);

            var btnAutoPos = makeCtxBtn(
                "恢复自动",
                "清除当前选中分区的自由坐标，恢复自动双翼排布",
                delegate
                {
                    var zone = resolveSelectedZone();
                    if (zone == null) return;
                    zone.FreeX = null;
                    zone.FreeY = null;
                    zone.FreeW = null;
                    zone.FreeH = null;
                    zone.CustomPosition = false;
                    _engine.SaveConfig();
                    if (_onSyncZoneFrames != null) _onSyncZoneFrames();
                    SetStatus(string.Format("已清除「{0}」自由坐标，恢复自动排布", zone.Name));
                    RenderActiveTab();
                });
            actions.Children.Add(btnAutoPos);

            var btnNewZone = makeCtxBtn(
                "+ 新建",
                "新建一个自定义桌面分区",
                delegate
                {
                    double w = bp != null && bp.CurrentWorkDipW > 100 ? bp.CurrentWorkDipW : defaultWorkW;
                    double h = bp != null && bp.CurrentWorkDipH > 100 ? bp.CurrentWorkDipH : defaultWorkH;
                    var nz = CreateNewCustomZone(w, h);
                    _engine.Config.Zones.Add(nz);
                    _selectedZoneId = nz.Id;
                    _engine.SaveConfig();
                    if (_onSyncZoneFrames != null) _onSyncZoneFrames();
                    SetStatus("已新增自定义分区");
                    RenderActiveTab();
                });
            actions.Children.Add(btnNewZone);

            var btnDesktopEdit = makeCtxBtn(
                "桌面 Alt+E",
                "唤起真实桌面 Alt+E 自由布局微调模式",
                delegate
                {
                    Program.NotifyLiveSpatial("toggle_edit", "1");
                    SetStatus("已发送桌面 Alt+E 自由微调指令（也可在桌面随时按 Alt+E 开关）");
                });
            actions.Children.Add(btnDesktopEdit);

            dock.Children.Add(actions);

            var leftInfo = new StackPanel
            {
                Orientation = Orientation.Horizontal,
                VerticalAlignment = VerticalAlignment.Center
            };
            var accentDot = new Ellipse
            {
                Width = 7,
                Height = 7,
                Fill = UiTheme.BrushHex("#38BDF8"),
                Margin = new Thickness(0, 0, 6, 0),
                VerticalAlignment = VerticalAlignment.Center
            };
            var nameTb = new TextBlock
            {
                FontSize = 11.2,
                FontWeight = FontWeights.SemiBold,
                Foreground = UiTheme.FgPrimary(GlassMode),
                TextTrimming = TextTrimming.CharacterEllipsis,
                VerticalAlignment = VerticalAlignment.Center
            };
            var metaTb = new TextBlock
            {
                FontSize = 10.2,
                Foreground = UiTheme.FgMuted(GlassMode),
                Margin = new Thickness(7, 0, 0, 0),
                VerticalAlignment = VerticalAlignment.Center
            };
            leftInfo.Children.Add(accentDot);
            leftInfo.Children.Add(nameTb);
            leftInfo.Children.Add(metaTb);
            dock.Children.Add(leftInfo);

            Action syncBar = delegate
            {
                var zone = resolveSelectedZone();
                if (zone == null)
                {
                    accentDot.Fill = UiTheme.BrushHex("#64748B");
                    nameTb.Text = "未选中分区";
                    metaTb.Text = "点击画布卡片即可快捷操作";
                    btnToggleHeader.IsEnabled = false;
                    btnAutoPos.IsEnabled = false;
                    return;
                }
                string hex = string.IsNullOrEmpty(zone.Accent) ? "#38BDF8" : zone.Accent;
                bool headerHidden = string.Equals(zone.BentoHeaderMode, "hide", StringComparison.OrdinalIgnoreCase);
                accentDot.Fill = UiTheme.BrushHex(hex);
                nameTb.Text = "当前分区：" + zone.Name;
                metaTb.Text = (zone.FreeX.HasValue && zone.FreeY.HasValue)
                    ? "自由定位"
                    : "自动双翼";
                btnToggleHeader.Content = headerHidden ? "显示标题" : "隐藏标题";
                btnToggleHeader.IsEnabled = true;
                btnAutoPos.IsEnabled = true;
            };

            syncBar();
            if (bp != null) bp.UpdateSelectedZoneContextBar = syncBar;

            bar.Child = dock;
            return bar;
        }
    }
}