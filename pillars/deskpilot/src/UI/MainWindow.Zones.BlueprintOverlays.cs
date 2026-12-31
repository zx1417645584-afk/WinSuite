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
        private sealed class ZoneBlueprintMetrics
        {
            public double ScreenDipW;
            public double ScreenDipH;
            public double WorkLeftDip;
            public double WorkTopDip;
            public double WorkDipW;
            public double WorkDipH;
            public double Scale;
            public double MapW;
            public double MapH;
        }

        private sealed class ZoneBlueprintState
        {
            public RotateTransform LiveTopBarRotate;
            public RotateTransform LiveDockBarRotate;
            public TextBlock LiveSizeValTb;
            public Slider LiveAngleSlider;
            public TextBlock LiveAngleValTb;
            public bool SyncingAngleUi;
            public Action<string> SelectActiveQuickBar;
            public Action RefreshBlueprintInPlace;
            public Action UpdateSelectedZoneContextBar;
            public DesktopLayoutSnapshotDto HostSnapshot;
            public double CurrentWorkDipW;
            public double CurrentWorkDipH;
            public List<Rect> ObstacleRects = new List<Rect>();
        }

        private static string NormalizeLayoutKind(string kind)
        {
            if (string.IsNullOrWhiteSpace(kind)) return "";
            return kind.Trim().Replace("_", "").Replace("-", "").ToLowerInvariant();
        }

        private static bool TryFindHostLayoutRect(
            DesktopLayoutSnapshotDto snapshot,
            string kindFilter,
            string[] candidateIds,
            double workDipW,
            double workDipH,
            out Rect rectDip)
        {
            rectDip = Rect.Empty;
            if (snapshot == null || snapshot.Items == null || snapshot.Items.Count == 0 || candidateIds == null || candidateIds.Length == 0)
                return false;

            string normFilter = NormalizeLayoutKind(kindFilter);
            for (int i = 0; i < snapshot.Items.Count; i++)
            {
                var item = snapshot.Items[i];
                if (item == null || item.W <= 1.0 || item.H <= 1.0 || string.IsNullOrWhiteSpace(item.Id))
                    continue;

                if (!string.IsNullOrEmpty(normFilter) && !string.IsNullOrWhiteSpace(item.Kind))
                {
                    if (!string.Equals(NormalizeLayoutKind(item.Kind), normFilter, StringComparison.OrdinalIgnoreCase))
                        continue;
                }

                string itemId = item.Id.Trim();
                bool matched = false;
                for (int c = 0; c < candidateIds.Length; c++)
                {
                    string cand = candidateIds[c];
                    if (!string.IsNullOrWhiteSpace(cand) && string.Equals(itemId, cand, StringComparison.OrdinalIgnoreCase))
                    {
                        matched = true;
                        break;
                    }
                }
                if (!matched) continue;

                double w = Math.Max(4.0, Math.Min(workDipW, item.W));
                double h = Math.Max(4.0, Math.Min(workDipH, item.H));
                double x = Math.Max(0.0, Math.Min(Math.Max(0.0, workDipW - w), item.X));
                double y = Math.Max(0.0, Math.Min(Math.Max(0.0, workDipH - h), item.Y));
                rectDip = new Rect(x, y, w, h);
                return true;
            }
            return false;
        }

        private void AddBlueprintTopBarOverlay(Canvas mapCanvas, ZoneBlueprintMetrics m, ZoneBlueprintState bp)
        {
            double workLeftDip = m.WorkLeftDip;
            double workTopDip = m.WorkTopDip;
            double workDipW = m.WorkDipW;
            double workDipH = m.WorkDipH;
            double scale = m.Scale;
            double mapW = m.MapW;
            double mapH = m.MapH;

                // --- Blueprint Overlay 1: Draggable Top System Floating Bar (exact 1:1 icon-center mapping!) ---
                var topCfg = _engine.Config.TopSystemBar;
                if (topCfg != null && topCfg.Enabled)
                {
                    bool isVert = string.Equals(topCfg.Orientation, "vertical", StringComparison.OrdinalIgnoreCase);
                    double tiltDeg = Math.Max(-45.0, Math.Min(45.0, topCfg.TiltAngleDeg));
                    int iconSz = Math.Max(16, Math.Min(64, topCfg.IconSize));
                    int iconGap = Math.Max(2, Math.Min(36, topCfg.IconSpacing));

                    bool isPill, showRef;
                    double realBarW, realBarH, maxOffsetX, clampedOffX, maxTopDip, clampedTopDip, realIconCenterX, realIconCenterY;
                    TopSystemBarWindow.ComputePlacement(
                        topCfg,
                        _engine.Config.DynamicIsland,
                        workLeftDip, workTopDip, workDipW, workDipH, 5,
                        out isPill, out showRef, out realBarW, out realBarH,
                        out maxOffsetX, out clampedOffX, out maxTopDip, out clampedTopDip,
                        out realIconCenterX, out realIconCenterY);

                    // Exact uniform scale matching wpImg & TopSystemBarWindow!
                    double uScale = scale;
                    double scaledIcon = Math.Max(6.0, iconSz * uScale);
                    double scaledGap = Math.Max(1.5, iconGap * uScale);
                    double padMajor = isPill ? Math.Max(4.0, 15.0 * uScale) : Math.Max(2.0, 4.0 * uScale);
                    double padMinor = isPill ? Math.Max(2.5, 7.0 * uScale) : Math.Max(1.5, 2.0 * uScale);
                    double contentW = isVert ? scaledIcon : (5.0 * scaledIcon + 4.0 * scaledGap);
                    double contentH = isVert ? (5.0 * scaledIcon + 4.0 * scaledGap) : scaledIcon;
                    // Size topBarEl tightly around the 5 icons so its (0.5, 0.5) pivot equals TopSystemBarWindow's exact (_rotCenterX, _rotCenterY)!
                    double previewW = Math.Min(mapW - 4.0, Math.Round(contentW + (isVert ? padMinor * 2.0 : padMajor * 2.0) + 3.0));
                    double previewH = Math.Min(mapH - 4.0, Math.Round(contentH + (isVert ? padMajor * 2.0 : padMinor * 2.0) + 3.0));

                    double workCenterDipX = workLeftDip + workDipW / 2.0;
                    double iconOffsetFromTopDip = isVert ? (realBarH / 2.0) : ((isPill ? 6.0 : 0.0) + iconSz / 2.0);

                    // Full-canvas free placement within WorkArea (no longer restricted to top 120px!)
                    double minMapX = 0.0;
                    double maxMapX = Math.Max(0.0, mapW - previewW);
                    double minMapY = 0.0;
                    double maxMapY = Math.Max(0.0, mapH - previewH);

                    double previewX;
                    double previewY;
                    Rect hostTopRect;
                    if (TryFindHostLayoutRect(bp.HostSnapshot, null, new[] { "system:top_capsule", "system:topbar_capsule" }, workDipW, workDipH, out hostTopRect))
                    {
                        previewW = Math.Max(24.0, Math.Min(mapW - 2.0, Math.Round(hostTopRect.Width * scale)));
                        previewH = Math.Max(14.0, Math.Min(mapH - 2.0, Math.Round(hostTopRect.Height * scale)));
                        maxMapX = Math.Max(0.0, mapW - previewW);
                        maxMapY = Math.Max(0.0, mapH - previewH);
                        previewX = Math.Max(minMapX, Math.Min(maxMapX, hostTopRect.X * scale));
                        previewY = Math.Max(minMapY, Math.Min(maxMapY, hostTopRect.Y * scale));
                        double availMajor = (isVert ? previewH : previewW) - 6.0;
                        double availMinor = (isVert ? previewW : previewH) - 4.0;
                        double needMajor = 5.0 * scaledIcon + 4.0 * scaledGap;
                        if (needMajor > availMajor && availMajor > 12.0)
                        {
                            double shrink = availMajor / needMajor;
                            scaledIcon = Math.Max(4.0, scaledIcon * shrink);
                            scaledGap = Math.Max(1.0, scaledGap * shrink);
                        }
                        if (scaledIcon > availMinor && availMinor > 4.0)
                        {
                            scaledIcon = availMinor;
                        }
                        bp.ObstacleRects.Add(hostTopRect);
                    }
                    else
                    {
                        if (topCfg.FreeX.HasValue && topCfg.FreeY.HasValue)
                        {
                            previewX = Math.Max(minMapX, Math.Min(maxMapX, topCfg.FreeX.Value * scale));
                            previewY = Math.Max(minMapY, Math.Min(maxMapY, topCfg.FreeY.Value * scale));
                        }
                        else
                        {
                            previewX = Math.Max(minMapX, Math.Min(maxMapX, (realIconCenterX - workLeftDip) * scale - previewW / 2.0));
                            previewY = Math.Max(minMapY, Math.Min(maxMapY, (realIconCenterY - workTopDip) * scale - previewH / 2.0));
                        }
                        bp.ObstacleRects.Add(new Rect(previewX / scale, previewY / scale, previewW / scale, previewH / scale));
                    }

                    double workCenterMapX = (workDipW / 2.0) * scale;
                    var centerGuide = new Line
                    {
                        X1 = Math.Round(workCenterMapX) + 0.5,
                        Y1 = 0,
                        X2 = Math.Round(workCenterMapX) + 0.5,
                        Y2 = mapH,
                        Stroke = UiTheme.BrushHex("#38BDF8", 165),
                        StrokeThickness = 1.0,
                        StrokeDashArray = new DoubleCollection(new[] { 4.0, 3.0 }),
                        Visibility = Visibility.Collapsed,
                        IsHitTestVisible = false
                    };
                    Panel.SetZIndex(centerGuide, 590);
                    mapCanvas.Children.Add(centerGuide);

                    var topBarRotate = new RotateTransform(tiltDeg);
                    bp.LiveTopBarRotate = topBarRotate;
                    var topBarEl = new Border
                    {
                        Width = previewW,
                        Height = previewH,
                        CornerRadius = new CornerRadius(Math.Min(Math.Min(previewW, previewH) / 2.0, Math.Max(4.0, topCfg.BackdropRadius * uScale))),
                        Background = isPill ? UiTheme.BrushHex("#0F172A", 205) : UiTheme.BrushHex("#0F172A", 95),
                        BorderBrush = UiTheme.BrushHex("#38BDF8", 230),
                        BorderThickness = new Thickness(1.4),
                        Cursor = Cursors.SizeAll,
                        RenderTransformOrigin = new Point(0.5, 0.5),
                        RenderTransform = topBarRotate,
                        ClipToBounds = false,
                        UseLayoutRounding = true,
                        SnapsToDevicePixels = true
                    };
                    Canvas.SetLeft(topBarEl, Math.Round(previewX));
                    Canvas.SetTop(topBarEl, Math.Round(previewY));
                    Panel.SetZIndex(topBarEl, 600);

                    var topBarGrid = new Grid { ClipToBounds = false };
                    var iconsRow = new StackPanel
                    {
                        Orientation = isVert ? Orientation.Vertical : Orientation.Horizontal,
                        HorizontalAlignment = HorizontalAlignment.Center,
                        VerticalAlignment = VerticalAlignment.Center,
                        IsHitTestVisible = false
                    };
                    var iconImgs = new Image[5];
                    for (int gi = 0; gi < 5; gi++)
                    {
                        var icImg = new Image
                        {
                            Width = scaledIcon,
                            Height = scaledIcon,
                            Stretch = Stretch.Uniform,
                            Margin = isVert
                                ? new Thickness(0, gi == 0 ? 0 : scaledGap, 0, 0)
                                : new Thickness(gi == 0 ? 0 : scaledGap, 0, 0, 0),
                            HorizontalAlignment = HorizontalAlignment.Center,
                            VerticalAlignment = VerticalAlignment.Center
                        };
                        RenderOptions.SetBitmapScalingMode(icImg, BitmapScalingMode.Fant);
                        iconImgs[gi] = icImg;
                        iconsRow.Children.Add(icImg);
                    }
                    BindBlueprintSysIcons(iconImgs);
                    topBarGrid.Children.Add(iconsRow);

                    var topBarMenu = new ContextMenu();
                    var miToggleOrient = new MenuItem { Header = isVert ? "↔ 切换为横向排列" : "↕ 切换为竖向排列" };
                    miToggleOrient.Click += delegate
                    {
                        topCfg.Orientation = isVert ? "horizontal" : "vertical";
                        _engine.SaveConfig();
                        TopSystemBarWindow.RefreshActiveInstance();
                        SetStatus("已切换系统悬浮条为" + (topCfg.Orientation == "vertical" ? "竖向排列" : "横向排列"));
                        RenderActiveTab();
                    };
                    topBarMenu.Items.Add(miToggleOrient);

                    var miBigger = new MenuItem { Header = "＋ 放大图标 (+4 px)" };
                    miBigger.Click += delegate
                    {
                        topCfg.IconSize = Math.Min(64, topCfg.IconSize + 4);
                        _engine.SaveConfig();
                        TopSystemBarWindow.RefreshActiveInstance();
                        SetStatus("系统悬浮条图标大小：" + topCfg.IconSize + " px");
                        RenderActiveTab();
                    };
                    topBarMenu.Items.Add(miBigger);

                    var miSmaller = new MenuItem { Header = "－ 缩小图标 (-4 px)" };
                    miSmaller.Click += delegate
                    {
                        topCfg.IconSize = Math.Max(16, topCfg.IconSize - 4);
                        _engine.SaveConfig();
                        TopSystemBarWindow.RefreshActiveInstance();
                        SetStatus("系统悬浮条图标大小：" + topCfg.IconSize + " px");
                        RenderActiveTab();
                    };
                    topBarMenu.Items.Add(miSmaller);

                    var miResetAngle = new MenuItem { Header = "↺ 倾斜角度归零 (0°)" };
                    miResetAngle.Click += delegate
                    {
                        topCfg.TiltAngleDeg = 0.0;
                        _engine.SaveConfig();
                        TopSystemBarWindow.RefreshActiveInstance();
                        SetStatus("已将系统悬浮条倾斜角度归零 (0°)");
                        RenderActiveTab();
                    };
                    topBarMenu.Items.Add(miResetAngle);

                    var miCenterTop = new MenuItem { Header = "⌖ 恢复顶部正中默认位置" };
                    miCenterTop.Click += delegate
                    {
                        topCfg.FreeX = null;
                        topCfg.FreeY = null;
                        topCfg.HorizontalOffsetPx = 0;
                        topCfg.TopMarginPx = 14;
                        _engine.SaveConfig();
                        TopSystemBarWindow.RepositionActiveInstance();
                        SetStatus("已将顶部系统悬浮条恢复为顶部正中默认位置");
                        RenderActiveTab();
                    };
                    topBarMenu.Items.Add(miCenterTop);

                    var miOpenTopCfg = new MenuItem { Header = "⚙ 打开顶部悬浮条参数设置" };
                    miOpenTopCfg.Click += delegate { OpenToTab(4); };
                    topBarMenu.Items.Add(miOpenTopCfg);
                    topBarEl.ContextMenu = topBarMenu;

                    Action<double> applyTiltLive = delegate(double deg)
                    {
                        if (bp.SelectActiveQuickBar != null) bp.SelectActiveQuickBar("top");
                        double clampedDeg = Math.Max(-45.0, Math.Min(45.0, Math.Round(deg)));
                        topCfg.TiltAngleDeg = clampedDeg;
                        topBarRotate.Angle = clampedDeg;
                        TopSystemBarWindow.UpdateTiltActiveInstance(clampedDeg);
                        if (bp.LiveAngleValTb != null)
                            bp.LiveAngleValTb.Text = string.Format("{0:+0.#;-0.#;0}°", clampedDeg);
                        if (bp.LiveAngleSlider != null && Math.Abs(bp.LiveAngleSlider.Value - clampedDeg) > 0.1)
                        {
                            bp.SyncingAngleUi = true;
                            bp.LiveAngleSlider.Value = clampedDeg;
                            bp.SyncingAngleUi = false;
                        }
                    };

                    topBarEl.PreviewMouseWheel += delegate(object s, MouseWheelEventArgs we)
                    {
                        we.Handled = true;
                        if (bp.SelectActiveQuickBar != null) bp.SelectActiveQuickBar("top");
                        if ((Keyboard.Modifiers & ModifierKeys.Shift) != 0)
                        {
                            double stepDeg = we.Delta > 0 ? 2.0 : -2.0;
                            double nextDeg = Math.Max(-45.0, Math.Min(45.0, Math.Round(topCfg.TiltAngleDeg) + stepDeg));
                            applyTiltLive(nextDeg);
                            _engine.SaveConfig();
                            SetStatus(string.Format("系统悬浮条倾斜角度：{0:+0;-0;0}°（Shift+滚轮快捷旋转）", nextDeg));
                            return;
                        }
                        int step = we.Delta > 0 ? 2 : -2;
                        int next = Math.Max(16, Math.Min(64, topCfg.IconSize + step));
                        if (next == topCfg.IconSize) return;
                        topCfg.IconSize = next;
                        _engine.SaveConfig();
                        TopSystemBarWindow.RefreshActiveInstance();
                        if (bp.LiveSizeValTb != null) bp.LiveSizeValTb.Text = topCfg.IconSize + "px";
                        SetStatus("系统悬浮条图标大小：" + topCfg.IconSize + " px（滚轮快捷缩放）");
                        if (bp.RefreshBlueprintInPlace != null) bp.RefreshBlueprintInPlace();
                        else RenderActiveTab();
                    };

                    var topDragThumb = new Thumb
                    {
                        Opacity = 0,
                        Cursor = Cursors.SizeAll,
                        ContextMenu = topBarMenu,
                        ToolTip = string.Format("系统悬浮条（{0} · {1}px · {2:+0.#;-0.#;0}°）\n• 按住拖动调整位置（靠近中线居中吸附）\n• 滚轮上下按比例放大/缩小\n• 拖动旁边 ↻ 圆钮 或 Shift+滚轮 或 下方倾斜滑块自由旋转",
                            isVert ? "竖向" : "横向", iconSz, tiltDeg)
                    };
                    double tStartX = 0, tStartY = 0, tAccX = 0, tAccY = 0;
                    topDragThumb.DragStarted += delegate
                    {
                        _isBlueprintDragging = true;
                        if (bp.SelectActiveQuickBar != null) bp.SelectActiveQuickBar("top");
                        tStartX = Canvas.GetLeft(topBarEl);
                        tStartY = Canvas.GetTop(topBarEl);
                        tAccX = 0;
                        tAccY = 0;
                        topBarEl.BorderBrush = UiTheme.BrushHex("#7DD3FC", 255);
                        topBarEl.BorderThickness = new Thickness(1.8);
                    };
                    topDragThumb.DragDelta += delegate(object s, DragDeltaEventArgs e)
                    {
                        double dRad = topBarRotate.Angle * Math.PI / 180.0;
                        double dCos = Math.Cos(dRad);
                        double dSin = Math.Sin(dRad);
                        double dxCanvas = e.HorizontalChange * dCos - e.VerticalChange * dSin;
                        double dyCanvas = e.HorizontalChange * dSin + e.VerticalChange * dCos;

                        tAccX += dxCanvas;
                        tAccY += dyCanvas;
                        double nx = Math.Max(minMapX, Math.Min(maxMapX, tStartX + tAccX));
                        double ny = Math.Max(minMapY, Math.Min(maxMapY, tStartY + tAccY));

                        double rawCenterX = nx + previewW / 2.0;
                        bool snappedCenter = (Keyboard.Modifiers & ModifierKeys.Alt) == 0 && Math.Abs(rawCenterX - workCenterMapX) <= 5.0;
                        if (snappedCenter)
                        {
                            rawCenterX = workCenterMapX;
                            nx = Math.Max(minMapX, Math.Min(maxMapX, rawCenterX - previewW / 2.0));
                            centerGuide.Visibility = Visibility.Visible;
                        }
                        else
                        {
                            centerGuide.Visibility = Visibility.Collapsed;
                        }

                        Canvas.SetLeft(topBarEl, Math.Round(nx));
                        Canvas.SetTop(topBarEl, Math.Round(ny));

                        double liveFreeX = Math.Round(nx / scale, 1);
                        double liveFreeY = Math.Round(ny / scale, 1);
                        double liveRealCenterX = workLeftDip + rawCenterX / scale;
                        double liveRealCenterY = workTopDip + (ny + previewH / 2.0) / scale;
                        int liveOffX = snappedCenter
                            ? 0
                            : (int)Math.Round(Math.Max(-maxOffsetX, Math.Min(maxOffsetX, liveRealCenterX - workCenterDipX)));
                        int liveTopY = (int)Math.Round(Math.Max(0.0, Math.Min(Math.Max(maxTopDip, workDipH - realBarH), liveRealCenterY - workTopDip - iconOffsetFromTopDip)));

                        if (!topCfg.FreeX.HasValue || Math.Abs(topCfg.FreeX.Value - liveFreeX) >= 0.5
                            || !topCfg.FreeY.HasValue || Math.Abs(topCfg.FreeY.Value - liveFreeY) >= 0.5)
                        {
                            topCfg.FreeX = liveFreeX;
                            topCfg.FreeY = liveFreeY;
                            topCfg.HorizontalOffsetPx = liveOffX;
                            topCfg.TopMarginPx = liveTopY;
                            TopSystemBarWindow.RepositionActiveInstance();
                        }
                    };
                    topDragThumb.DragCompleted += delegate
                    {
                        _isBlueprintDragging = false;
                        centerGuide.Visibility = Visibility.Collapsed;
                        topBarEl.BorderBrush = UiTheme.BrushHex("#38BDF8", 230);
                        topBarEl.BorderThickness = new Thickness(1.4);
                        _engine.SaveConfig();
                        TopSystemBarWindow.RepositionActiveInstance();
                        SetStatus(string.Format("已更新系统悬浮条自由位置：({0:0.#}, {1:0.#}) DIP",
                            topCfg.FreeX ?? 0.0, topCfg.FreeY ?? 0.0));
                        if (bp.RefreshBlueprintInPlace != null) bp.RefreshBlueprintInPlace();
                    };
                    topBarGrid.Children.Add(topDragThumb);

                    // On-canvas rotation handle knob (↻) orbiting right next to the pill for direct mouse tilt!
                    var rotKnob = new Thumb
                    {
                        Width = 17,
                        Height = 17,
                        HorizontalAlignment = isVert ? HorizontalAlignment.Center : HorizontalAlignment.Right,
                        VerticalAlignment = isVert ? VerticalAlignment.Bottom : VerticalAlignment.Center,
                        Margin = isVert ? new Thickness(0, 0, 0, -22) : new Thickness(0, 0, -22, 0),
                        Cursor = Cursors.Hand,
                        ToolTip = "按住拖动直接旋转倾斜角度（-45° ~ +45°，靠近 0° 自动吸附归正）"
                    };
                    var rkTpl = new ControlTemplate(typeof(Thumb));
                    var rkBorder = new FrameworkElementFactory(typeof(Border));
                    rkBorder.SetValue(Border.CornerRadiusProperty, new CornerRadius(8.5));
                    rkBorder.SetValue(Border.BackgroundProperty, UiTheme.BrushHex("#0284C7", 230));
                    rkBorder.SetValue(Border.BorderBrushProperty, UiTheme.BrushHex("#E0F2FE", 220));
                    rkBorder.SetValue(Border.BorderThicknessProperty, new Thickness(1.0));
                    var rkTxt = new FrameworkElementFactory(typeof(TextBlock));
                    rkTxt.SetValue(TextBlock.TextProperty, "↻");
                    rkTxt.SetValue(TextBlock.FontSizeProperty, 10.5);
                    rkTxt.SetValue(TextBlock.FontWeightProperty, FontWeights.Bold);
                    rkTxt.SetValue(TextBlock.ForegroundProperty, Brushes.White);
                    rkTxt.SetValue(TextBlock.HorizontalAlignmentProperty, HorizontalAlignment.Center);
                    rkTxt.SetValue(TextBlock.VerticalAlignmentProperty, VerticalAlignment.Center);
                    rkBorder.AppendChild(rkTxt);
                    rkTpl.VisualTree = rkBorder;
                    rotKnob.Template = rkTpl;

                    rotKnob.DragDelta += delegate
                    {
                        Point mp = Mouse.GetPosition(mapCanvas);
                        double cx = Canvas.GetLeft(topBarEl) + previewW / 2.0;
                        double cy = Canvas.GetTop(topBarEl) + previewH / 2.0;
                        double rawDeg = Math.Atan2(mp.Y - cy, mp.X - cx) * 180.0 / Math.PI;
                        if (isVert) rawDeg -= 90.0;
                        if (rawDeg > 180.0) rawDeg -= 360.0;
                        if (rawDeg < -180.0) rawDeg += 360.0;
                        if (Math.Abs(rawDeg) <= 2.0) rawDeg = 0.0;
                        applyTiltLive(rawDeg);
                    };
                    rotKnob.DragCompleted += delegate
                    {
                        _engine.SaveConfig();
                        SetStatus(string.Format("系统悬浮条倾斜角度：{0:+0;-0;0}°", Math.Round(topCfg.TiltAngleDeg)));
                    };
                    topBarGrid.Children.Add(rotKnob);

                    topBarEl.Child = topBarGrid;
                    mapCanvas.Children.Add(topBarEl);
                }
        }

        private void AddBlueprintDockAndTaskbarOverlays(Canvas mapCanvas, ZoneBlueprintMetrics m, ZoneBlueprintState bp)
        {
            double screenDipW = m.ScreenDipW;
            double screenDipH = m.ScreenDipH;
            double workLeftDip = m.WorkLeftDip;
            double workTopDip = m.WorkTopDip;
            double workDipW = m.WorkDipW;
            double workDipH = m.WorkDipH;
            double scale = m.Scale;
            double mapW = m.MapW;
            double mapH = m.MapH;

                // --- Blueprint Overlay 2: Interactive Bottom Dock Floating Bar (1:1 real icons, drag, wheel zoom & rotate!) ---
                var dockCfg = _engine.Config.Dock;
                if (dockCfg != null && dockCfg.Enabled)
                {
                    var dockItems = (dockCfg.Items != null && dockCfg.Items.Count > 0)
                        ? dockCfg.Items
                        : _engine.CreateDefaultDockItems();
                    string dStyle = DockBarWindow.NormalizeDockSkin(string.IsNullOrEmpty(dockCfg.Style) ? "reflection" : dockCfg.Style);
                    bool dVert = string.Equals(dockCfg.Orientation, "vertical", StringComparison.OrdinalIgnoreCase);
                    double dTilt = Math.Max(-45.0, Math.Min(45.0, dockCfg.TiltAngleDeg));
                    int dIcon;
                    int dGap;
                    double dRestSpan;
                    DockBarWindow.ComputeEffectiveDockMetrics(dockCfg, dockItems, screenDipW, screenDipH, out dIcon, out dGap, out dRestSpan);
                    bool dPill = (dStyle != "reflection");
                    bool dRef = !dVert && dockCfg.ShowReflection && dStyle == "reflection";
                    double dRefRatio = Math.Max(0.15, Math.Min(1.0, dockCfg.ReflectionHeightRatio > 0.05 ? dockCfg.ReflectionHeightRatio : 0.60));
                    double dRefExtra = dRef ? (Math.Round(dIcon * dRefRatio) + Math.Max(0, dockCfg.ReflectionGapPx)) : 0.0;
                    double realDockW = dVert ? (dIcon + (dPill ? 16.0 : 4.0)) : (dRestSpan + (dPill ? 32.0 : 8.0));
                    double realDockH = dVert ? (dRestSpan + (dPill ? 32.0 : 8.0)) : (dIcon + (dPill ? 18.0 : 0.0) + dRefExtra);

                    // Exact uniform scale matching wpImg & DockBarWindow!
                    double uScale = scale;
                    double rawPadMajor = dPill ? Math.Max(4.0, 16.0 * uScale) : Math.Max(2.0, 4.0 * uScale);
                    double rawPadMinor = dPill ? Math.Max(2.5, 9.0 * uScale) : Math.Max(1.5, 2.0 * uScale);
                    double rawSpanPx = Math.Max(12.0, dRestSpan * uScale);
                    double maxAllowedSpan = (dVert ? mapH : mapW) - rawPadMajor * 2.0 - 8.0;
                    double fitRatio = (rawSpanPx > maxAllowedSpan && maxAllowedSpan > 20.0) ? (maxAllowedSpan / rawSpanPx) : 1.0;

                    double dScaledIcon = Math.Max(5.5, dIcon * uScale * fitRatio);
                    double dScaledGap = Math.Max(1.0, dGap * uScale * fitRatio);
                    double dScaledSepAdv = Math.Max(2.5, (1.0 + dGap * 1.4) * uScale * fitRatio);
                    double dContentSpan = 0.0;
                    for (int di = 0; di < dockItems.Count; di++)
                    {
                        bool prevSep = (di > 0 && dockItems[di - 1].Kind == "separator");
                        if (dockItems[di].Kind == "separator") dContentSpan += dScaledSepAdv;
                        else dContentSpan += dScaledIcon + ((di == 0 || prevSep) ? 0.0 : dScaledGap);
                    }

                    double dContentW = dVert ? dScaledIcon : dContentSpan;
                    double dContentH = dVert ? dContentSpan : dScaledIcon;
                    double dockPrevW = Math.Min(mapW - 4.0, Math.Round(dContentW + (dVert ? rawPadMinor * 2.0 : rawPadMajor * 2.0) + 3.0));
                    double dockPrevH = Math.Min(mapH - 4.0, Math.Round(dContentH + (dVert ? rawPadMajor * 2.0 : rawPadMinor * 2.0) + 3.0));

                    double dScreenCenterX = screenDipW / 2.0;
                    double dMaxOffX = Math.Max(0.0, (screenDipW - realDockW) / 2.0);
                    double dClampedOffX = Math.Max(-dMaxOffX, Math.Min(dMaxOffX, dockCfg.HorizontalOffsetPx));
                    double dMaxBottomDip = Math.Max(0.0, screenDipH - realDockH);
                    double dClampedBottomDip = Math.Max(0.0, Math.Min(dMaxBottomDip, dockCfg.BottomMarginPx));
                    double dIconOffsetFromBottomDip = dVert ? (realDockH / 2.0) : (dIcon / 2.0 + dRefExtra + (dPill ? 11.0 : 0.0));

                    double dRealCenterX = dScreenCenterX + dClampedOffX;
                    double dRealCenterY = screenDipH - dClampedBottomDip - dIconOffsetFromBottomDip;

                    double dMinMapX = Math.Max(0.0, (dScreenCenterX - dMaxOffX - workLeftDip) * scale - dockPrevW / 2.0);
                    double dMaxMapX = Math.Min(mapW - dockPrevW, (dScreenCenterX + dMaxOffX - workLeftDip) * scale - dockPrevW / 2.0);
                    if (dMaxMapX < dMinMapX) { dMinMapX = dMaxMapX = (mapW - dockPrevW) / 2.0; }
                    double dMinMapY = Math.Max(0.0, (screenDipH - dMaxBottomDip - dIconOffsetFromBottomDip - workTopDip) * scale - dockPrevH / 2.0);
                    double dMaxMapY = Math.Min(mapH - dockPrevH, (workDipH - dIconOffsetFromBottomDip) * scale - dockPrevH / 2.0);
                    if (dMaxMapY < dMinMapY) { dMinMapY = dMaxMapY = Math.Max(0.0, mapH - dockPrevH); }

                    double dPrevX;
                    double dPrevY;
                    Rect hostDockRect;
                    if (TryFindHostLayoutRect(bp.HostSnapshot, null, new[] { "system:floating_dock" }, workDipW, workDipH, out hostDockRect))
                    {
                        dockPrevW = Math.Max(28.0, Math.Min(mapW - 2.0, Math.Round(hostDockRect.Width * scale)));
                        dockPrevH = Math.Max(16.0, Math.Min(mapH - 2.0, Math.Round(hostDockRect.Height * scale)));
                        dMinMapX = 0.0;
                        dMaxMapX = Math.Max(0.0, mapW - dockPrevW);
                        dMinMapY = 0.0;
                        dMaxMapY = Math.Max(0.0, mapH - dockPrevH);
                        dPrevX = Math.Max(dMinMapX, Math.Min(dMaxMapX, hostDockRect.X * scale));
                        dPrevY = Math.Max(dMinMapY, Math.Min(dMaxMapY, hostDockRect.Y * scale));
                        double availMajor = (dVert ? dockPrevH : dockPrevW) - 6.0;
                        double availMinor = (dVert ? dockPrevW : dockPrevH) - 4.0;
                        if (dContentSpan > availMajor && availMajor > 14.0)
                        {
                            double shrink = availMajor / dContentSpan;
                            dScaledIcon = Math.Max(4.5, dScaledIcon * shrink);
                            dScaledGap = Math.Max(1.0, dScaledGap * shrink);
                            dScaledSepAdv = Math.Max(2.0, dScaledSepAdv * shrink);
                        }
                        if (dScaledIcon > availMinor && availMinor > 4.5)
                        {
                            dScaledIcon = availMinor;
                        }
                        bp.ObstacleRects.Add(hostDockRect);
                    }
                    else
                    {
                        dPrevX = Math.Max(dMinMapX, Math.Min(dMaxMapX, (dRealCenterX - workLeftDip) * scale - dockPrevW / 2.0));
                        dPrevY = Math.Max(dMinMapY, Math.Min(dMaxMapY, (dRealCenterY - workTopDip) * scale - dockPrevH / 2.0));
                        bp.ObstacleRects.Add(new Rect(dPrevX / scale, dPrevY / scale, dockPrevW / scale, dockPrevH / scale));
                    }

                    double dockCenterMapX = (dScreenCenterX - workLeftDip) * scale;
                    var dockCenterGuide = new Line
                    {
                        X1 = Math.Round(dockCenterMapX) + 0.5,
                        Y1 = 0,
                        X2 = Math.Round(dockCenterMapX) + 0.5,
                        Y2 = mapH,
                        Stroke = UiTheme.BrushHex("#A78BFA", 175),
                        StrokeThickness = 1.0,
                        StrokeDashArray = new DoubleCollection(new[] { 4.0, 3.0 }),
                        Visibility = Visibility.Collapsed,
                        IsHitTestVisible = false
                    };
                    Panel.SetZIndex(dockCenterGuide, 591);
                    mapCanvas.Children.Add(dockCenterGuide);

                    var dockRotate = new RotateTransform(dTilt);
                    bp.LiveDockBarRotate = dockRotate;
                    var dockEl = new Border
                    {
                        Width = dockPrevW,
                        Height = dockPrevH,
                        CornerRadius = new CornerRadius(Math.Min(Math.Min(dockPrevW, dockPrevH) / 2.0, Math.Max(4.0, dockCfg.BackdropRadius * uScale))),
                        Background = dPill ? UiTheme.BrushHex("#0F172A", 205) : UiTheme.BrushHex("#0F172A", 95),
                        BorderBrush = UiTheme.BrushHex("#A78BFA", 230),
                        BorderThickness = new Thickness(1.4),
                        Cursor = Cursors.SizeAll,
                        RenderTransformOrigin = new Point(0.5, 0.5),
                        RenderTransform = dockRotate,
                        ClipToBounds = false,
                        UseLayoutRounding = true,
                        SnapsToDevicePixels = true
                    };
                    Canvas.SetLeft(dockEl, Math.Round(dPrevX));
                    Canvas.SetTop(dockEl, Math.Round(dPrevY));
                    Panel.SetZIndex(dockEl, 605);

                    var dockGrid = new Grid { ClipToBounds = false };
                    var dockIconsRow = new StackPanel
                    {
                        Orientation = dVert ? Orientation.Vertical : Orientation.Horizontal,
                        HorizontalAlignment = HorizontalAlignment.Center,
                        VerticalAlignment = VerticalAlignment.Center,
                        IsHitTestVisible = false
                    };
                    for (int di = 0; di < dockItems.Count; di++)
                    {
                        var dItem = dockItems[di];
                        if (dItem.Kind == "separator")
                        {
                            double sepMargin = Math.Max(1.0, (dScaledSepAdv - 1.0) / 2.0);
                            dockIconsRow.Children.Add(new Border
                            {
                                Width = dVert ? Math.Max(4.0, dScaledIcon * 0.72) : 1.0,
                                Height = dVert ? 1.0 : Math.Max(4.0, dScaledIcon * 0.72),
                                Background = UiTheme.BrushHex("#E2E8F0", 120),
                                Margin = dVert
                                    ? new Thickness(0, sepMargin, 0, sepMargin)
                                    : new Thickness(sepMargin, 0, sepMargin, 0),
                                HorizontalAlignment = HorizontalAlignment.Center,
                                VerticalAlignment = VerticalAlignment.Center
                            });
                            continue;
                        }
                        bool prevSep = (di > 0 && dockItems[di - 1].Kind == "separator");
                        var miniVis = DockBarWindow.CreateBlueprintMiniVisual(dItem, dScaledIcon, Dispatcher);
                        miniVis.Margin = dVert
                            ? new Thickness(0, (di == 0 || prevSep) ? 0 : dScaledGap, 0, 0)
                            : new Thickness((di == 0 || prevSep) ? 0 : dScaledGap, 0, 0, 0);
                        miniVis.HorizontalAlignment = HorizontalAlignment.Center;
                        miniVis.VerticalAlignment = VerticalAlignment.Center;
                        dockIconsRow.Children.Add(miniVis);
                    }
                    dockGrid.Children.Add(dockIconsRow);

                    var dockMenu = new ContextMenu();
                    var miDockOrient = new MenuItem { Header = dVert ? "↔ 切换为横向排列" : "↕ 切换为竖向排列" };
                    miDockOrient.Click += delegate
                    {
                        _blueprintActiveBar = "dock";
                        dockCfg.Orientation = dVert ? "horizontal" : "vertical";
                        _engine.SaveConfig();
                        DockBarWindow.RefreshActiveInstance();
                        SetStatus("已切换底部 Dock 栏为" + (dockCfg.Orientation == "vertical" ? "竖向排列" : "横向排列"));
                        RenderActiveTab();
                    };
                    dockMenu.Items.Add(miDockOrient);

                    var miDockBig = new MenuItem { Header = "＋ 放大图标 (+4 px)" };
                    miDockBig.Click += delegate
                    {
                        _blueprintActiveBar = "dock";
                        dockCfg.IconSize = Math.Min(80, dockCfg.IconSize + 4);
                        _engine.SaveConfig();
                        DockBarWindow.RefreshActiveInstance();
                        SetStatus("底部 Dock 图标大小：" + dockCfg.IconSize + " px");
                        RenderActiveTab();
                    };
                    dockMenu.Items.Add(miDockBig);

                    var miDockSmall = new MenuItem { Header = "－ 缩小图标 (-4 px)" };
                    miDockSmall.Click += delegate
                    {
                        _blueprintActiveBar = "dock";
                        dockCfg.IconSize = Math.Max(28, dockCfg.IconSize - 4);
                        _engine.SaveConfig();
                        DockBarWindow.RefreshActiveInstance();
                        SetStatus("底部 Dock 图标大小：" + dockCfg.IconSize + " px");
                        RenderActiveTab();
                    };
                    dockMenu.Items.Add(miDockSmall);

                    var miDockZero = new MenuItem { Header = "↺ 倾斜角度归零 (0°)" };
                    miDockZero.Click += delegate
                    {
                        _blueprintActiveBar = "dock";
                        dockCfg.TiltAngleDeg = 0.0;
                        _engine.SaveConfig();
                        DockBarWindow.RefreshActiveInstance();
                        SetStatus("已将底部 Dock 倾斜角度归零 (0°)");
                        RenderActiveTab();
                    };
                    dockMenu.Items.Add(miDockZero);

                    var miDockCenter = new MenuItem { Header = "⌖ 恢复底部正中默认位置" };
                    miDockCenter.Click += delegate
                    {
                        _blueprintActiveBar = "dock";
                        dockCfg.HorizontalOffsetPx = 0;
                        dockCfg.BottomMarginPx = 12;
                        _engine.SaveConfig();
                        DockBarWindow.RepositionActiveInstance();
                        SetStatus("已将底部 Dock 恢复为底部正中默认位置");
                        RenderActiveTab();
                    };
                    dockMenu.Items.Add(miDockCenter);

                    var miOpenDockCfg = new MenuItem { Header = "⚙ 打开 Dock 参数设置" };
                    miOpenDockCfg.Click += delegate { OpenToTab(4); };
                    dockMenu.Items.Add(miOpenDockCfg);
                    dockEl.ContextMenu = dockMenu;

                    Action<double> applyDockTiltLive = delegate(double deg)
                    {
                        if (bp.SelectActiveQuickBar != null) bp.SelectActiveQuickBar("dock");
                        double clampedDeg = Math.Max(-45.0, Math.Min(45.0, Math.Round(deg)));
                        dockCfg.TiltAngleDeg = clampedDeg;
                        dockRotate.Angle = clampedDeg;
                        DockBarWindow.UpdateTiltActiveInstance(clampedDeg);
                        if (bp.LiveAngleValTb != null)
                            bp.LiveAngleValTb.Text = string.Format("{0:+0.#;-0.#;0}°", clampedDeg);
                        if (bp.LiveAngleSlider != null && Math.Abs(bp.LiveAngleSlider.Value - clampedDeg) > 0.1)
                        {
                            bp.SyncingAngleUi = true;
                            bp.LiveAngleSlider.Value = clampedDeg;
                            bp.SyncingAngleUi = false;
                        }
                    };

                    dockEl.PreviewMouseWheel += delegate(object s, MouseWheelEventArgs we)
                    {
                        we.Handled = true;
                        if (bp.SelectActiveQuickBar != null) bp.SelectActiveQuickBar("dock");
                        if ((Keyboard.Modifiers & ModifierKeys.Shift) != 0)
                        {
                            double stepDeg = we.Delta > 0 ? 2.0 : -2.0;
                            double nextDeg = Math.Max(-45.0, Math.Min(45.0, Math.Round(dockCfg.TiltAngleDeg) + stepDeg));
                            applyDockTiltLive(nextDeg);
                            _engine.SaveConfig();
                            SetStatus(string.Format("底部 Dock 倾斜角度：{0:+0;-0;0}°（Shift+滚轮快捷旋转）", nextDeg));
                            return;
                        }
                        int step = we.Delta > 0 ? 2 : -2;
                        int next = Math.Max(28, Math.Min(80, dockCfg.IconSize + step));
                        if (next == dockCfg.IconSize) return;
                        dockCfg.IconSize = next;
                        _engine.SaveConfig();
                        DockBarWindow.RefreshActiveInstance();
                        if (bp.LiveSizeValTb != null) bp.LiveSizeValTb.Text = dockCfg.IconSize + "px";
                        SetStatus("底部 Dock 图标大小：" + dockCfg.IconSize + " px（滚轮快捷缩放）");
                        if (bp.RefreshBlueprintInPlace != null) bp.RefreshBlueprintInPlace();
                        else RenderActiveTab();
                    };

                    var dockDragThumb = new Thumb
                    {
                        Opacity = 0,
                        Cursor = Cursors.SizeAll,
                        ContextMenu = dockMenu,
                        ToolTip = string.Format("底部 Dock 悬浮栏（{0} · {1}px · {2:+0.#;-0.#;0}°）\n• 按住拖动自由调整桌面位置（靠近中线居中吸附）\n• 滚轮上下按比例放大/缩小\n• 拖动旁边 ↻ 圆钮 或 Shift+滚轮 或 下方倾斜滑块自由旋转",
                            dVert ? "竖向" : "横向", dIcon, dTilt)
                    };
                    double dStartX = 0, dStartY = 0, dAccX = 0, dAccY = 0;
                    dockDragThumb.DragStarted += delegate
                    {
                        _isBlueprintDragging = true;
                        if (bp.SelectActiveQuickBar != null) bp.SelectActiveQuickBar("dock");
                        dStartX = Canvas.GetLeft(dockEl);
                        dStartY = Canvas.GetTop(dockEl);
                        dAccX = 0;
                        dAccY = 0;
                        dockEl.BorderBrush = UiTheme.BrushHex("#C4B5FD", 255);
                        dockEl.BorderThickness = new Thickness(1.8);
                    };
                    dockDragThumb.DragDelta += delegate(object s, DragDeltaEventArgs e)
                    {
                        double dRad = dockRotate.Angle * Math.PI / 180.0;
                        double dCos = Math.Cos(dRad);
                        double dSin = Math.Sin(dRad);
                        double dxCanvas = e.HorizontalChange * dCos - e.VerticalChange * dSin;
                        double dyCanvas = e.HorizontalChange * dSin + e.VerticalChange * dCos;

                        dAccX += dxCanvas;
                        dAccY += dyCanvas;
                        double nx = Math.Max(dMinMapX, Math.Min(dMaxMapX, dStartX + dAccX));
                        double ny = Math.Max(dMinMapY, Math.Min(dMaxMapY, dStartY + dAccY));

                        double screenCenterMapX = dockCenterMapX;
                        double rawCenterX = nx + dockPrevW / 2.0;
                        bool snappedCenter = Math.Abs(rawCenterX - screenCenterMapX) <= 5.0;
                        if (snappedCenter)
                        {
                            rawCenterX = screenCenterMapX;
                            nx = rawCenterX - dockPrevW / 2.0;
                            dockCenterGuide.Visibility = Visibility.Visible;
                        }
                        else
                        {
                            dockCenterGuide.Visibility = Visibility.Collapsed;
                        }

                        Canvas.SetLeft(dockEl, Math.Round(nx));
                        Canvas.SetTop(dockEl, Math.Round(ny));

                        double liveRealCenterX = workLeftDip + rawCenterX / scale;
                        double liveRealCenterY = workTopDip + (ny + dockPrevH / 2.0) / scale;
                        int liveOffX = snappedCenter
                            ? 0
                            : (int)Math.Round(Math.Max(-dMaxOffX, Math.Min(dMaxOffX, liveRealCenterX - dScreenCenterX)));
                        int liveBottomY = (int)Math.Round(Math.Max(0.0, Math.Min(dMaxBottomDip, screenDipH - liveRealCenterY - dIconOffsetFromBottomDip)));

                        if (liveOffX != dockCfg.HorizontalOffsetPx || liveBottomY != dockCfg.BottomMarginPx)
                        {
                            dockCfg.HorizontalOffsetPx = liveOffX;
                            dockCfg.BottomMarginPx = liveBottomY;
                            DockBarWindow.RepositionActiveInstance();
                        }
                    };
                    dockDragThumb.DragCompleted += delegate
                    {
                        _isBlueprintDragging = false;
                        dockCenterGuide.Visibility = Visibility.Collapsed;
                        dockEl.BorderBrush = UiTheme.BrushHex("#A78BFA", 230);
                        dockEl.BorderThickness = new Thickness(1.4);
                        _engine.SaveConfig();
                        DockBarWindow.RepositionActiveInstance();
                        string hText = dockCfg.HorizontalOffsetPx == 0
                            ? "水平居中"
                            : string.Format("水平偏移 {0:+0;-0} px", dockCfg.HorizontalOffsetPx);
                        SetStatus(string.Format("已更新底部 Dock 位置：{0}、距底边 {1} px", hText, dockCfg.BottomMarginPx));
                        if (bp.RefreshBlueprintInPlace != null) bp.RefreshBlueprintInPlace();
                    };
                    dockGrid.Children.Add(dockDragThumb);

                    // On-canvas rotation handle knob (↻) orbiting right next to the Dock pill
                    var dockRotKnob = new Thumb
                    {
                        Width = 17,
                        Height = 17,
                        HorizontalAlignment = dVert ? HorizontalAlignment.Center : HorizontalAlignment.Right,
                        VerticalAlignment = dVert ? VerticalAlignment.Bottom : VerticalAlignment.Center,
                        Margin = dVert ? new Thickness(0, 0, 0, -22) : new Thickness(0, 0, -22, 0),
                        Cursor = Cursors.Hand,
                        ToolTip = "按住拖动直接旋转底部 Dock 倾斜角度（-45° ~ +45°，靠近 0° 自动吸附归正）"
                    };
                    var drkTpl = new ControlTemplate(typeof(Thumb));
                    var drkBorder = new FrameworkElementFactory(typeof(Border));
                    drkBorder.SetValue(Border.CornerRadiusProperty, new CornerRadius(8.5));
                    drkBorder.SetValue(Border.BackgroundProperty, UiTheme.BrushHex("#7C3AED", 235));
                    drkBorder.SetValue(Border.BorderBrushProperty, UiTheme.BrushHex("#EDE9FE", 225));
                    drkBorder.SetValue(Border.BorderThicknessProperty, new Thickness(1.0));
                    var drkTxt = new FrameworkElementFactory(typeof(TextBlock));
                    drkTxt.SetValue(TextBlock.TextProperty, "↻");
                    drkTxt.SetValue(TextBlock.FontSizeProperty, 10.5);
                    drkTxt.SetValue(TextBlock.FontWeightProperty, FontWeights.Bold);
                    drkTxt.SetValue(TextBlock.ForegroundProperty, Brushes.White);
                    drkTxt.SetValue(TextBlock.HorizontalAlignmentProperty, HorizontalAlignment.Center);
                    drkTxt.SetValue(TextBlock.VerticalAlignmentProperty, VerticalAlignment.Center);
                    drkBorder.AppendChild(drkTxt);
                    drkTpl.VisualTree = drkBorder;
                    dockRotKnob.Template = drkTpl;

                    dockRotKnob.DragDelta += delegate
                    {
                        Point mp = Mouse.GetPosition(mapCanvas);
                        double cx = Canvas.GetLeft(dockEl) + dockPrevW / 2.0;
                        double cy = Canvas.GetTop(dockEl) + dockPrevH / 2.0;
                        double rawDeg = Math.Atan2(mp.Y - cy, mp.X - cx) * 180.0 / Math.PI;
                        if (dVert) rawDeg -= 90.0;
                        if (rawDeg > 180.0) rawDeg -= 360.0;
                        if (rawDeg < -180.0) rawDeg += 360.0;
                        if (Math.Abs(rawDeg) <= 2.0) rawDeg = 0.0;
                        applyDockTiltLive(rawDeg);
                    };
                    dockRotKnob.DragCompleted += delegate
                    {
                        _engine.SaveConfig();
                        SetStatus(string.Format("底部 Dock 倾斜角度：{0:+0;-0;0}°", Math.Round(dockCfg.TiltAngleDeg)));
                    };
                    dockGrid.Children.Add(dockRotKnob);

                    dockEl.Child = dockGrid;
                    mapCanvas.Children.Add(dockEl);
                }
                else
                {
                    // Subtle read-only native Windows taskbar preview strip at bottom edge
                    bool centeredTb = _engine.Config.TaskbarBeauty == null || !_engine.Config.TaskbarBeauty.Enabled || _engine.Config.TaskbarBeauty.CenterIcons;
                    var tbPreview = new Border
                    {
                        Width = mapW,
                        Height = 14,
                        Background = UiTheme.BrushHex("#09111E", 145),
                        BorderBrush = UiTheme.BrushHex("#FFFFFF", 45),
                        BorderThickness = new Thickness(0, 1, 0, 0),
                        IsHitTestVisible = false,
                        UseLayoutRounding = true,
                        SnapsToDevicePixels = true
                    };
                    var tbIcons = new StackPanel
                    {
                        Orientation = Orientation.Horizontal,
                        HorizontalAlignment = centeredTb ? HorizontalAlignment.Center : HorizontalAlignment.Left,
                        VerticalAlignment = VerticalAlignment.Center,
                        Margin = new Thickness(centeredTb ? 0 : 12, 0, 0, 0)
                    };
                    for (int ti = 0; ti < 6; ti++)
                    {
                        tbIcons.Children.Add(new Border
                        {
                            Width = 6,
                            Height = 6,
                            CornerRadius = new CornerRadius(1.5),
                            Background = UiTheme.BrushHex(ti == 0 ? "#38BDF8" : "#CBD5E1", 175),
                            Margin = new Thickness(ti == 0 ? 0 : 4, 0, 0, 0)
                        });
                    }
                    tbPreview.Child = tbIcons;
                    Canvas.SetLeft(tbPreview, 0);
                    Canvas.SetTop(tbPreview, Math.Round(mapH - 14));
                    Panel.SetZIndex(tbPreview, 500);
                    mapCanvas.Children.Add(tbPreview);
                }
        }

        private void AddBlueprintDynamicIslandOverlay(Canvas mapCanvas, ZoneBlueprintMetrics m, ZoneBlueprintState bp)
        {
            var island = _engine.Config != null ? _engine.Config.DynamicIsland : null;
            if (island == null || !island.Enabled) return;

            double scale = m.Scale;
            double islandDipW;
            double islandDipH;
            double topMargin;
            double leftDip;
            Rect hostIslandRect;
            if (TryFindHostLayoutRect(bp.HostSnapshot, null, new[] { "system:dynamic_island" }, m.WorkDipW, m.WorkDipH, out hostIslandRect))
            {
                leftDip = hostIslandRect.X;
                topMargin = hostIslandRect.Y;
                islandDipW = hostIslandRect.Width;
                islandDipH = hostIslandRect.Height;
                bp.ObstacleRects.Add(hostIslandRect);
            }
            else
            {
                islandDipW = island.Expanded ? 320.0 : 216.0;
                islandDipH = island.Expanded ? 62.0 : 34.0;
                topMargin = Math.Max(4.0, Math.Min(120.0, island.TopMarginPx));
                double centerDipX = m.WorkDipW / 2.0 + island.HorizontalOffsetPx;
                leftDip = Math.Max(8.0, Math.Min(m.WorkDipW - islandDipW - 8.0, centerDipX - islandDipW / 2.0));
                bp.ObstacleRects.Add(new Rect(leftDip, topMargin, islandDipW, islandDipH + 6.0));
            }

            double pillW = Math.Max(68.0, Math.Min(m.MapW - 4.0, Math.Round(islandDipW * scale)));
            double pillH = Math.Max(15.0, Math.Min(m.MapH - 4.0, Math.Round(islandDipH * scale)));
            double pillX = Math.Max(2.0, Math.Min(m.MapW - pillW - 2.0, Math.Round(leftDip * scale)));
            double pillY = Math.Max(2.0, Math.Min(m.MapH - pillH - 2.0, Math.Round(topMargin * scale)));

            var pill = new Border
            {
                Width = pillW,
                Height = pillH,
                CornerRadius = new CornerRadius(pillH / 2.0),
                Background = new LinearGradientBrush(
                    Color.FromArgb(205, 11, 23, 42),
                    Color.FromArgb(215, 22, 40, 68),
                    0.0),
                BorderBrush = UiTheme.BrushHex("#38BDF8", 215),
                BorderThickness = new Thickness(1.2),
                ToolTip = "灵动岛安全避让区（可在美化中心调整灵动岛样式与位置）",
                UseLayoutRounding = true,
                SnapsToDevicePixels = true
            };
            var row = new StackPanel
            {
                Orientation = Orientation.Horizontal,
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center
            };
            row.Children.Add(new Ellipse
            {
                Width = 6,
                Height = 6,
                Fill = UiTheme.BrushHex("#38BDF8"),
                Margin = new Thickness(0, 0, 5, 0),
                VerticalAlignment = VerticalAlignment.Center
            });
            row.Children.Add(new TextBlock
            {
                Text = "灵动岛避让区",
                FontSize = Math.Max(8.5, Math.Min(10.5, pillH * 0.52)),
                FontWeight = FontWeights.SemiBold,
                Foreground = UiTheme.BrushHex("#E0F2FE"),
                VerticalAlignment = VerticalAlignment.Center
            });
            pill.Child = row;
            Canvas.SetLeft(pill, pillX);
            Canvas.SetTop(pill, pillY);
            Panel.SetZIndex(pill, 585);
            mapCanvas.Children.Add(pill);
        }

        private sealed class BlueprintWidgetEntry
        {
            public string Key;
            public string Label;
            public string Accent;
            public double DefaultW;
            public double DefaultH;
            public Func<double> GetX;
            public Func<double> GetY;
            public Action<double, double> SetPos;
        }

        private void AddBlueprintWidgetsOverlay(Canvas mapCanvas, ZoneBlueprintMetrics m, ZoneBlueprintState bp)
        {
            var wCfg = _engine.Config != null ? _engine.Config.Widgets : null;
            if (wCfg == null) return;

            var entries = new List<BlueprintWidgetEntry>();
            if (wCfg.ClockEnabled)
                entries.Add(new BlueprintWidgetEntry { Key = "clock", Label = "桌面时钟", Accent = "#38BDF8", DefaultW = 240, DefaultH = 130, GetX = () => wCfg.ClockX, GetY = () => wCfg.ClockY, SetPos = (x, y) => { wCfg.ClockX = x; wCfg.ClockY = y; } });
            if (wCfg.PomodoroEnabled)
                entries.Add(new BlueprintWidgetEntry { Key = "pomodoro", Label = "番茄专注", Accent = "#FB7185", DefaultW = 220, DefaultH = 136, GetX = () => wCfg.PomodoroX, GetY = () => wCfg.PomodoroY, SetPos = (x, y) => { wCfg.PomodoroX = x; wCfg.PomodoroY = y; } });
            if (wCfg.CountdownEnabled)
                entries.Add(new BlueprintWidgetEntry { Key = "countdown", Label = "目标倒计时", Accent = "#F59E0B", DefaultW = 220, DefaultH = 118, GetX = () => wCfg.CountdownX, GetY = () => wCfg.CountdownY, SetPos = (x, y) => { wCfg.CountdownX = x; wCfg.CountdownY = y; } });
            if (wCfg.NoteEnabled)
                entries.Add(new BlueprintWidgetEntry { Key = "note", Label = "轻便签", Accent = "#FBBF24", DefaultW = wCfg.NoteWidth > 40 ? wCfg.NoteWidth : 264, DefaultH = wCfg.NoteHeight > 40 ? wCfg.NoteHeight : 210, GetX = () => wCfg.NoteX, GetY = () => wCfg.NoteY, SetPos = (x, y) => { wCfg.NoteX = x; wCfg.NoteY = y; } });
            if (wCfg.SpectrumEnabled)
                entries.Add(new BlueprintWidgetEntry { Key = "spectrum", Label = "音频频谱", Accent = "#A78BFA", DefaultW = wCfg.SpectrumWidth > 40 ? wCfg.SpectrumWidth : 340, DefaultH = wCfg.SpectrumHeight > 30 ? wCfg.SpectrumHeight : 84, GetX = () => wCfg.SpectrumX, GetY = () => wCfg.SpectrumY, SetPos = (x, y) => { wCfg.SpectrumX = x; wCfg.SpectrumY = y; } });
            if (wCfg.MediaEnabled)
                entries.Add(new BlueprintWidgetEntry { Key = "media", Label = "媒体播放", Accent = "#34D399", DefaultW = 280, DefaultH = 110, GetX = () => wCfg.MediaX, GetY = () => wCfg.MediaY, SetPos = (x, y) => { wCfg.MediaX = x; wCfg.MediaY = y; } });
            if (wCfg.CalendarEnabled)
                entries.Add(new BlueprintWidgetEntry { Key = "calendar", Label = "月历视图", Accent = "#60A5FA", DefaultW = 246, DefaultH = 236, GetX = () => wCfg.CalendarX, GetY = () => wCfg.CalendarY, SetPos = (x, y) => { wCfg.CalendarX = x; wCfg.CalendarY = y; } });
            if (wCfg.WeatherEnabled)
                entries.Add(new BlueprintWidgetEntry { Key = "weather", Label = "实时天气", Accent = "#38BDF8", DefaultW = 224, DefaultH = 128, GetX = () => wCfg.WeatherX, GetY = () => wCfg.WeatherY, SetPos = (x, y) => { wCfg.WeatherX = x; wCfg.WeatherY = y; } });
            if (wCfg.TodoEnabled)
                entries.Add(new BlueprintWidgetEntry { Key = "todo", Label = "待办清单", Accent = "#2DD4BF", DefaultW = 246, DefaultH = 210, GetX = () => wCfg.TodoX, GetY = () => wCfg.TodoY, SetPos = (x, y) => { wCfg.TodoX = x; wCfg.TodoY = y; } });
            if (wCfg.AlmanacEnabled)
                entries.Add(new BlueprintWidgetEntry { Key = "almanac", Label = "每日老黄历", Accent = "#F97316", DefaultW = 232, DefaultH = 168, GetX = () => wCfg.AlmanacX, GetY = () => wCfg.AlmanacY, SetPos = (x, y) => { wCfg.AlmanacX = x; wCfg.AlmanacY = y; } });
            if (wCfg.PerfEnabled)
                entries.Add(new BlueprintWidgetEntry { Key = "perf", Label = "性能监控", Accent = "#22D3EE", DefaultW = 256, DefaultH = 132, GetX = () => wCfg.PerfX, GetY = () => wCfg.PerfY, SetPos = (x, y) => { wCfg.PerfX = x; wCfg.PerfY = y; } });
            if (wCfg.PhotoEnabled)
                entries.Add(new BlueprintWidgetEntry { Key = "photo", Label = "时光相框", Accent = "#F472B6", DefaultW = 240, DefaultH = 180, GetX = () => wCfg.PhotoX, GetY = () => wCfg.PhotoY, SetPos = (x, y) => { wCfg.PhotoX = x; wCfg.PhotoY = y; } });

            if (entries.Count == 0) return;

            double scale = m.Scale;
            double autoStackY = 64.0;
            for (int idx = 0; idx < entries.Count; idx++)
            {
                var entry = entries[idx];
                double dipW = entry.DefaultW;
                double dipH = entry.DefaultH;
                if (wCfg.CustomSizes != null)
                {
                    foreach (var kv in wCfg.CustomSizes)
                    {
                        if (string.Equals(kv.Key, entry.Key, StringComparison.OrdinalIgnoreCase) && kv.Value != null)
                        {
                            if (kv.Value.Width > 40) dipW = kv.Value.Width;
                            if (kv.Value.Height > 30) dipH = kv.Value.Height;
                            break;
                        }
                    }
                }

                double rawX = entry.GetX();
                double rawY = entry.GetY();
                double relX;
                double relY;
                Rect hostWidgetRect;
                if (TryFindHostLayoutRect(
                    bp.HostSnapshot,
                    "builtin_widget",
                    new[] { "widget:" + entry.Key, "builtin_widget:" + entry.Key, "widget::" + entry.Key, entry.Key },
                    m.WorkDipW,
                    m.WorkDipH,
                    out hostWidgetRect))
                {
                    relX = hostWidgetRect.X;
                    relY = hostWidgetRect.Y;
                    dipW = hostWidgetRect.Width;
                    dipH = hostWidgetRect.Height;
                }
                else if (rawX >= 0 && rawY >= 0)
                {
                    relX = rawX - m.WorkLeftDip;
                    relY = rawY - m.WorkTopDip;
                }
                else
                {
                    relX = Math.Max(16.0, m.WorkDipW - dipW - 24.0);
                    relY = autoStackY;
                    autoStackY += Math.Min(dipH, 160.0) + 14.0;
                    if (autoStackY + 80.0 > m.WorkDipH) autoStackY = 64.0;
                }

                relX = Math.Max(0.0, Math.Min(Math.Max(0.0, m.WorkDipW - dipW), relX));
                relY = Math.Max(0.0, Math.Min(Math.Max(0.0, m.WorkDipH - dipH), relY));
                bp.ObstacleRects.Add(new Rect(relX, relY, dipW, dipH));

                double cardW = Math.Max(48.0, Math.Round(dipW * scale));
                double cardH = Math.Max(30.0, Math.Round(dipH * scale));
                double cardX = Math.Max(0.0, Math.Min(m.MapW - cardW, Math.Round(relX * scale)));
                double cardY = Math.Max(0.0, Math.Min(m.MapH - cardH, Math.Round(relY * scale)));

                var card = new Border
                {
                    Width = cardW,
                    Height = cardH,
                    CornerRadius = new CornerRadius(10),
                    Background = UiTheme.BrushHex("#0B1628", 168),
                    BorderBrush = UiTheme.BrushHex(entry.Accent, 210),
                    BorderThickness = new Thickness(1.25),
                    Cursor = Cursors.SizeAll,
                    UseLayoutRounding = true,
                    SnapsToDevicePixels = true
                };
                Canvas.SetLeft(card, cardX);
                Canvas.SetTop(card, cardY);
                Panel.SetZIndex(card, 540);

                var cGrid = new Grid();
                var stack = new StackPanel
                {
                    VerticalAlignment = VerticalAlignment.Center,
                    HorizontalAlignment = HorizontalAlignment.Center,
                    Margin = new Thickness(4),
                    IsHitTestVisible = false
                };
                var badge = new Border
                {
                    Background = UiTheme.BrushHex(entry.Accent, 55),
                    CornerRadius = new CornerRadius(4),
                    Padding = new Thickness(5, 1, 5, 1),
                    HorizontalAlignment = HorizontalAlignment.Center,
                    Margin = new Thickness(0, 0, 0, 2)
                };
                badge.Child = new TextBlock
                {
                    Text = "小组件",
                    FontSize = 8.5,
                    FontWeight = FontWeights.SemiBold,
                    Foreground = UiTheme.BrushHex(entry.Accent)
                };
                if (cardH >= 46) stack.Children.Add(badge);

                var titleTb = new TextBlock
                {
                    Text = entry.Label,
                    FontSize = Math.Max(9.0, Math.Min(11.0, cardW * 0.13)),
                    FontWeight = FontWeights.SemiBold,
                    Foreground = Brushes.White,
                    HorizontalAlignment = HorizontalAlignment.Center,
                    TextTrimming = TextTrimming.CharacterEllipsis
                };
                stack.Children.Add(titleTb);

                var posTb = new TextBlock
                {
                    Text = string.Format("{0:0},{1:0}", relX, relY),
                    FontSize = 8.5,
                    Foreground = UiTheme.BrushHex("#94A3B8"),
                    HorizontalAlignment = HorizontalAlignment.Center
                };
                if (cardH >= 56) stack.Children.Add(posTb);
                cGrid.Children.Add(stack);

                var wThumb = new Thumb
                {
                    Opacity = 0,
                    Cursor = Cursors.SizeAll,
                    ToolTip = string.Format("{0}（内置桌面小组件 · {1:0}×{2:0} DIP）\n按住拖动可直接在镜像画布中自由定位，松手实时同步真桌面", entry.Label, dipW, dipH)
                };
                double wStartX = 0, wStartY = 0, wAccX = 0, wAccY = 0;
                double wMaxX = Math.Max(0.0, m.MapW - cardW);
                double wMaxY = Math.Max(0.0, m.MapH - cardH);
                wThumb.DragStarted += delegate
                {
                    _isBlueprintDragging = true;
                    wStartX = Canvas.GetLeft(card);
                    wStartY = Canvas.GetTop(card);
                    wAccX = 0;
                    wAccY = 0;
                    card.BorderBrush = Brushes.White;
                    card.BorderThickness = new Thickness(1.8);
                    Panel.SetZIndex(card, 710);
                };
                wThumb.DragDelta += delegate(object s, DragDeltaEventArgs e)
                {
                    wAccX += e.HorizontalChange;
                    wAccY += e.VerticalChange;
                    double nx = Math.Max(0.0, Math.Min(wMaxX, wStartX + wAccX));
                    double ny = Math.Max(0.0, Math.Min(wMaxY, wStartY + wAccY));
                    Canvas.SetLeft(card, Math.Round(nx));
                    Canvas.SetTop(card, Math.Round(ny));
                    posTb.Text = string.Format("{0:0},{1:0}", nx / scale, ny / scale);
                };
                wThumb.DragCompleted += delegate
                {
                    _isBlueprintDragging = false;
                    card.BorderBrush = UiTheme.BrushHex(entry.Accent, 210);
                    card.BorderThickness = new Thickness(1.25);
                    Panel.SetZIndex(card, 540);
                    double finalRelX = Math.Round(Canvas.GetLeft(card) / scale, 1);
                    double finalRelY = Math.Round(Canvas.GetTop(card) / scale, 1);
                    entry.SetPos(Math.Round(m.WorkLeftDip + finalRelX, 1), Math.Round(m.WorkTopDip + finalRelY, 1));
                    _engine.SaveConfig();
                    if (_onSyncBeauty != null) _onSyncBeauty();
                    SetStatus(string.Format("已同步「{0}」小组件到 ({1:0.#}, {2:0.#}) DIP", entry.Label, finalRelX, finalRelY));
                    if (bp.RefreshBlueprintInPlace != null) bp.RefreshBlueprintInPlace();
                };
                cGrid.Children.Add(wThumb);

                card.Child = cGrid;
                mapCanvas.Children.Add(card);
            }
        }
    }
}