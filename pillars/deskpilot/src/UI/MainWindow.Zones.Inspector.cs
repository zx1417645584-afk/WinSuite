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
        private StackPanel BuildBlueprintQuickBarStrip(ZoneBlueprintState bp)
        {
            // Bottom Bar under 2D Canvas: Unified Quick Floating-Bar Controls (Top System Bar & Bottom Dock) + Legend
            var bottomCol = new StackPanel { Margin = new Thickness(0, 0, 14, 0) };
            var quickTopCfg = _engine.Config.TopSystemBar;
            var quickDockCfg = _engine.Config.Dock;
            bool hasQuickTop = quickTopCfg != null && quickTopCfg.Enabled;
            bool hasQuickDock = quickDockCfg != null && quickDockCfg.Enabled;
            if (hasQuickTop || hasQuickDock)
            {
                if (_blueprintActiveBar == "dock" && !hasQuickDock) _blueprintActiveBar = "top";
                if (_blueprintActiveBar != "dock" && !hasQuickTop) _blueprintActiveBar = "dock";

                var qStrip = new Border
                {
                    CornerRadius = new CornerRadius(11),
                    Background = UiTheme.InnerCardBg(GlassMode),
                    BorderBrush = UiTheme.JadeCardRim(GlassMode),
                    BorderThickness = new Thickness(1),
                    Padding = new Thickness(10, 6, 10, 6),
                    Margin = new Thickness(0, 0, 0, 6)
                };
                var qWrap = new WrapPanel { VerticalAlignment = VerticalAlignment.Center };

                Button btnTargetTop = null;
                Button btnTargetDock = null;
                if (hasQuickTop && hasQuickDock)
                {
                    btnTargetTop = MakeActionBtn("🖥 顶部条", _blueprintActiveBar == "top" ? "#0284C7" : "#1E293B", _blueprintActiveBar == "top" ? "#FFFFFF" : "#CBD5E1", delegate
                    {
                        if (bp.SelectActiveQuickBar != null) bp.SelectActiveQuickBar("top");
                    });
                    btnTargetTop.Padding = new Thickness(8, 2.5, 8, 2.5);
                    btnTargetTop.Margin = new Thickness(0, 0, 4, 0);
                    qWrap.Children.Add(btnTargetTop);

                    btnTargetDock = MakeActionBtn("🚀 底部栏", _blueprintActiveBar == "dock" ? "#7C3AED" : "#1E293B", _blueprintActiveBar == "dock" ? "#FFFFFF" : "#CBD5E1", delegate
                    {
                        if (bp.SelectActiveQuickBar != null) bp.SelectActiveQuickBar("dock");
                    });
                    btnTargetDock.Padding = new Thickness(8, 2.5, 8, 2.5);
                    btnTargetDock.Margin = new Thickness(0, 0, 8, 0);
                    qWrap.Children.Add(btnTargetDock);
                }
                else
                {
                    qWrap.Children.Add(new TextBlock
                    {
                        Text = hasQuickTop ? "🖥 顶部条适配：" : "🚀 底部栏适配：",
                        FontSize = 11.2,
                        FontWeight = FontWeights.SemiBold,
                        Foreground = UiTheme.BrushHex(hasQuickTop ? "#7DD3FC" : "#C4B5FD"),
                        VerticalAlignment = VerticalAlignment.Center,
                        Margin = new Thickness(0, 0, 6, 0)
                    });
                }

                Func<bool> isDockActive = delegate { return _blueprintActiveBar == "dock" && hasQuickDock; };
                Func<int> getActiveSize = delegate { return isDockActive() ? quickDockCfg.IconSize : quickTopCfg.IconSize; };
                Func<bool> getActiveVert = delegate
                {
                    string o = isDockActive() ? quickDockCfg.Orientation : quickTopCfg.Orientation;
                    return string.Equals(o, "vertical", StringComparison.OrdinalIgnoreCase);
                };
                Func<double> getActiveTilt = delegate { return isDockActive() ? quickDockCfg.TiltAngleDeg : quickTopCfg.TiltAngleDeg; };

                var sizeValTb = new TextBlock
                {
                    Text = getActiveSize() + "px",
                    FontSize = 11,
                    FontWeight = FontWeights.SemiBold,
                    Foreground = Brushes.White,
                    VerticalAlignment = VerticalAlignment.Center,
                    Margin = new Thickness(2, 0, 6, 0)
                };
                bp.LiveSizeValTb = sizeValTb;

                var btnDec = MakeActionBtn("－", "#1E293B", "#E2E8F0", delegate
                {
                    if (isDockActive())
                    {
                        quickDockCfg.IconSize = Math.Max(28, quickDockCfg.IconSize - 4);
                        _engine.SaveConfig();
                        DockBarWindow.RefreshActiveInstance();
                        SetStatus("底部 Dock 图标大小：" + quickDockCfg.IconSize + " px");
                    }
                    else
                    {
                        quickTopCfg.IconSize = Math.Max(16, quickTopCfg.IconSize - 4);
                        _engine.SaveConfig();
                        TopSystemBarWindow.RefreshActiveInstance();
                        SetStatus("系统悬浮条图标大小：" + quickTopCfg.IconSize + " px");
                    }
                    sizeValTb.Text = getActiveSize() + "px";
                    if (bp.RefreshBlueprintInPlace != null) bp.RefreshBlueprintInPlace();
                });
                btnDec.Padding = new Thickness(7, 2.5, 7, 2.5);
                btnDec.Margin = new Thickness(0, 0, 4, 0);
                btnDec.ToolTip = "缩小当前选中悬浮栏图标 (-4 px)";
                qWrap.Children.Add(btnDec);
                qWrap.Children.Add(sizeValTb);

                var btnInc = MakeActionBtn("＋", "#1E293B", "#E2E8F0", delegate
                {
                    if (isDockActive())
                    {
                        quickDockCfg.IconSize = Math.Min(80, quickDockCfg.IconSize + 4);
                        _engine.SaveConfig();
                        DockBarWindow.RefreshActiveInstance();
                        SetStatus("底部 Dock 图标大小：" + quickDockCfg.IconSize + " px");
                    }
                    else
                    {
                        quickTopCfg.IconSize = Math.Min(64, quickTopCfg.IconSize + 4);
                        _engine.SaveConfig();
                        TopSystemBarWindow.RefreshActiveInstance();
                        SetStatus("系统悬浮条图标大小：" + quickTopCfg.IconSize + " px");
                    }
                    sizeValTb.Text = getActiveSize() + "px";
                    if (bp.RefreshBlueprintInPlace != null) bp.RefreshBlueprintInPlace();
                });
                btnInc.Padding = new Thickness(7, 2.5, 7, 2.5);
                btnInc.Margin = new Thickness(0, 0, 10, 0);
                btnInc.ToolTip = "放大当前选中悬浮栏图标 (+4 px)";
                qWrap.Children.Add(btnInc);

                Button btnHoriz = null;
                Button btnVert = null;
                Action syncOrientBtns = delegate
                {
                    bool av = getActiveVert();
                    string activeHex = isDockActive() ? "#7C3AED" : "#0284C7";
                    if (btnHoriz != null)
                    {
                        btnHoriz.Background = UiTheme.BrushHex(!av ? activeHex : "#1E293B");
                        btnHoriz.Foreground = UiTheme.BrushHex(!av ? "#FFFFFF" : "#CBD5E1");
                    }
                    if (btnVert != null)
                    {
                        btnVert.Background = UiTheme.BrushHex(av ? activeHex : "#1E293B");
                        btnVert.Foreground = UiTheme.BrushHex(av ? "#FFFFFF" : "#CBD5E1");
                    }
                };

                btnHoriz = MakeActionBtn("↔ 横排", "#1E293B", "#CBD5E1", delegate
                {
                    if (!getActiveVert()) return;
                    if (isDockActive())
                    {
                        quickDockCfg.Orientation = "horizontal";
                        _engine.SaveConfig();
                        DockBarWindow.RefreshActiveInstance();
                        SetStatus("已切换底部 Dock 栏为横向排列");
                    }
                    else
                    {
                        quickTopCfg.Orientation = "horizontal";
                        _engine.SaveConfig();
                        TopSystemBarWindow.RefreshActiveInstance();
                        SetStatus("已切换系统悬浮条为横向排列");
                    }
                    syncOrientBtns();
                    if (bp.RefreshBlueprintInPlace != null) bp.RefreshBlueprintInPlace();
                });
                btnHoriz.Padding = new Thickness(8, 2.5, 8, 2.5);
                btnHoriz.Margin = new Thickness(0, 0, 4, 0);
                qWrap.Children.Add(btnHoriz);

                btnVert = MakeActionBtn("↕ 竖排", "#1E293B", "#CBD5E1", delegate
                {
                    if (getActiveVert()) return;
                    if (isDockActive())
                    {
                        quickDockCfg.Orientation = "vertical";
                        _engine.SaveConfig();
                        DockBarWindow.RefreshActiveInstance();
                        SetStatus("已切换底部 Dock 栏为竖向排列");
                    }
                    else
                    {
                        quickTopCfg.Orientation = "vertical";
                        _engine.SaveConfig();
                        TopSystemBarWindow.RefreshActiveInstance();
                        SetStatus("已切换系统悬浮条为竖向排列");
                    }
                    syncOrientBtns();
                    if (bp.RefreshBlueprintInPlace != null) bp.RefreshBlueprintInPlace();
                });
                btnVert.Padding = new Thickness(8, 2.5, 8, 2.5);
                btnVert.Margin = new Thickness(0, 0, 10, 0);
                qWrap.Children.Add(btnVert);
                syncOrientBtns();

                qWrap.Children.Add(new TextBlock
                {
                    Text = "∠ 倾斜：",
                    FontSize = 11.2,
                    Foreground = UiTheme.BrushHex("#CBD5E1"),
                    VerticalAlignment = VerticalAlignment.Center,
                    Margin = new Thickness(0, 0, 4, 0)
                });

                var angleValTb = new TextBlock
                {
                    Text = string.Format("{0:+0.#;-0.#;0}°", getActiveTilt()),
                    FontSize = 11,
                    FontWeight = FontWeights.SemiBold,
                    Foreground = UiTheme.BrushHex(isDockActive() ? "#C4B5FD" : "#7DD3FC"),
                    Width = 36,
                    VerticalAlignment = VerticalAlignment.Center,
                    Margin = new Thickness(4, 0, 4, 0)
                };

                var angleSlider = new Slider
                {
                    Minimum = -45,
                    Maximum = 45,
                    Value = Math.Max(-45.0, Math.Min(45.0, getActiveTilt())),
                    TickFrequency = 1,
                    IsSnapToTickEnabled = true,
                    Width = 108,
                    VerticalAlignment = VerticalAlignment.Center,
                    ToolTip = "拖动实时调整当前选中悬浮栏的倾斜角度 (-45° ~ +45°)，完美贴合斜线壁纸"
                };
                bp.LiveAngleValTb = angleValTb;
                bp.LiveAngleSlider = angleSlider;
                angleSlider.ValueChanged += delegate(object s, RoutedPropertyChangedEventArgs<double> ev)
                {
                    if (bp.SyncingAngleUi) return;
                    double deg = Math.Round(ev.NewValue);
                    angleValTb.Text = string.Format("{0:+0.#;-0.#;0}°", deg);
                    if (isDockActive())
                    {
                        quickDockCfg.TiltAngleDeg = deg;
                        if (bp.LiveDockBarRotate != null) bp.LiveDockBarRotate.Angle = deg;
                        DockBarWindow.UpdateTiltActiveInstance(deg);
                    }
                    else
                    {
                        quickTopCfg.TiltAngleDeg = deg;
                        if (bp.LiveTopBarRotate != null) bp.LiveTopBarRotate.Angle = deg;
                        TopSystemBarWindow.UpdateTiltActiveInstance(deg);
                    }
                };
                angleSlider.PreviewMouseLeftButtonUp += delegate
                {
                    _engine.SaveConfig();
                    SetStatus(string.Format("{0}倾斜角度：{1:+0;-0;0}°",
                        isDockActive() ? "底部 Dock " : "系统悬浮条", Math.Round(getActiveTilt())));
                };
                angleSlider.KeyUp += delegate
                {
                    _engine.SaveConfig();
                };
                qWrap.Children.Add(angleSlider);
                qWrap.Children.Add(angleValTb);

                var btnZeroAngle = MakeActionBtn("0°", "#1E293B", "#FDE68A", delegate
                {
                    bp.SyncingAngleUi = true;
                    angleSlider.Value = 0.0;
                    bp.SyncingAngleUi = false;
                    angleValTb.Text = "0°";
                    if (isDockActive())
                    {
                        quickDockCfg.TiltAngleDeg = 0.0;
                        _engine.SaveConfig();
                        if (bp.LiveDockBarRotate != null) bp.LiveDockBarRotate.Angle = 0.0;
                        DockBarWindow.RefreshActiveInstance();
                        SetStatus("已将底部 Dock 角度归正为 0°");
                    }
                    else
                    {
                        quickTopCfg.TiltAngleDeg = 0.0;
                        _engine.SaveConfig();
                        if (bp.LiveTopBarRotate != null) bp.LiveTopBarRotate.Angle = 0.0;
                        TopSystemBarWindow.RefreshActiveInstance();
                        SetStatus("已将系统悬浮条角度归正为 0°");
                    }
                });
                btnZeroAngle.Padding = new Thickness(7, 2.5, 7, 2.5);
                btnZeroAngle.Margin = new Thickness(0, 0, 4, 0);
                btnZeroAngle.ToolTip = "角度归零 (0°)";
                qWrap.Children.Add(btnZeroAngle);

                var btnCenter = MakeActionBtn("⌖ 居中", "#1E293B", "#BAE6FD", delegate
                {
                    if (isDockActive())
                    {
                        quickDockCfg.HorizontalOffsetPx = 0;
                        quickDockCfg.BottomMarginPx = 12;
                        _engine.SaveConfig();
                        DockBarWindow.RepositionActiveInstance();
                        SetStatus("已恢复底部 Dock 正中位置");
                    }
                    else
                    {
                        quickTopCfg.HorizontalOffsetPx = 0;
                        quickTopCfg.TopMarginPx = 14;
                        _engine.SaveConfig();
                        TopSystemBarWindow.RepositionActiveInstance();
                        SetStatus("已恢复顶部悬浮条正中位置");
                    }
                    if (bp.RefreshBlueprintInPlace != null) bp.RefreshBlueprintInPlace();
                });
                btnCenter.Padding = new Thickness(8, 2.5, 8, 2.5);
                btnCenter.Margin = new Thickness(0);
                qWrap.Children.Add(btnCenter);

                bp.SelectActiveQuickBar = delegate(string target)
                {
                    string nextTarget = (target == "dock" && hasQuickDock) ? "dock" : (hasQuickTop ? "top" : "dock");
                    _blueprintActiveBar = nextTarget;
                    bool dockSel = (nextTarget == "dock");
                    if (btnTargetTop != null)
                    {
                        btnTargetTop.Background = UiTheme.BrushHex(!dockSel ? "#0284C7" : "#1E293B");
                        btnTargetTop.Foreground = UiTheme.BrushHex(!dockSel ? "#FFFFFF" : "#CBD5E1");
                    }
                    if (btnTargetDock != null)
                    {
                        btnTargetDock.Background = UiTheme.BrushHex(dockSel ? "#7C3AED" : "#1E293B");
                        btnTargetDock.Foreground = UiTheme.BrushHex(dockSel ? "#FFFFFF" : "#CBD5E1");
                    }
                    sizeValTb.Text = getActiveSize() + "px";
                    double curDeg = Math.Max(-45.0, Math.Min(45.0, getActiveTilt()));
                    bp.SyncingAngleUi = true;
                    angleSlider.Value = curDeg;
                    bp.SyncingAngleUi = false;
                    angleValTb.Text = string.Format("{0:+0.#;-0.#;0}°", curDeg);
                    angleValTb.Foreground = UiTheme.BrushHex(dockSel ? "#C4B5FD" : "#7DD3FC");
                    syncOrientBtns();
                };

                qStrip.Child = qWrap;
                bottomCol.Children.Add(qStrip);
            }

            var legend = new TextBlock
            {
                Text = "拖动蓝图内分区 / 顶部条 / 底部 Dock 可实时定位，滚轮缩放，Shift+滚轮倾斜，右键归正。",
                FontSize = 10.5,
                Foreground = UiTheme.FgMuted(GlassMode),
                Margin = new Thickness(2, 0, 0, 0),
                TextTrimming = TextTrimming.CharacterEllipsis
            };
            bottomCol.Children.Add(legend);
            return bottomCol;
        }

        private Border BuildSelectedZoneInspectorPanel()
        {
            // Right: Selected Zone Inspector & Member List
            var selectedZone = _engine.Config.Zones.FirstOrDefault(z => z.Id == _selectedZoneId) ?? _engine.Config.Zones.FirstOrDefault();
            var rightPanel = new Border
            {
                CornerRadius = new CornerRadius(18),
                Background = UiTheme.CardBg(GlassMode),
                BorderBrush = UiTheme.JadeCardRim(GlassMode),
                BorderThickness = new Thickness(1.2),
                Effect = UiTheme.CardShadowFor(GlassMode),
                Padding = new Thickness(14)
            };

            if (selectedZone != null)
            {
                var rGrid = new Grid();
                rGrid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
                rGrid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
                rGrid.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });

                var zHeader = new StackPanel();
                var zhDock = new DockPanel();
                if (_engine.Config.Zones.Count > 1)
                {
                    var delZBtn = MakeActionBtn("删除区域", "#7F1D1D", "#FECACA", delegate
                    {
                        _engine.Config.Zones.Remove(selectedZone);
                        _selectedZoneId = _engine.Config.Zones[0].Id;
                        _engine.SaveConfig();
                        _engine.ReclassifyInMemory();
                        if (_onSyncZoneFrames != null) _onSyncZoneFrames();
                        RenderActiveTab();
                    });
                    delZBtn.Padding = new Thickness(7, 2, 7, 2);
                    delZBtn.FontSize = 10;
                    delZBtn.Margin = new Thickness(0);
                    DockPanel.SetDock(delZBtn, Dock.Right);
                    zhDock.Children.Add(delZBtn);
                }
                zhDock.Children.Add(new TextBlock { Text = "选中区域参数", FontSize = 12, Foreground = UiTheme.FgSecondary(GlassMode), FontWeight = FontWeights.SemiBold, VerticalAlignment = VerticalAlignment.Center });
                zHeader.Children.Add(zhDock);

                var nameBox = new TextBox
                {
                    Text = selectedZone.Name,
                    Background = UiTheme.InputBg(GlassMode),
                    Foreground = UiTheme.FgPrimary(GlassMode),
                    CaretBrush = UiTheme.FgAccent(GlassMode),
                    BorderBrush = UiTheme.DividerBrush(GlassMode),
                    Padding = new Thickness(8, 5, 8, 5),
                    FontSize = 13,
                    FontWeight = FontWeights.SemiBold,
                    Margin = new Thickness(0, 6, 0, 10)
                };
                nameBox.LostFocus += delegate
                {
                    if (!string.IsNullOrWhiteSpace(nameBox.Text))
                    {
                        string trimmed = nameBox.Text.Trim();
                        if (!string.Equals(selectedZone.Name, trimmed, StringComparison.Ordinal))
                        {
                            selectedZone.Name = trimmed;
                            _engine.SaveConfig();
                            if (_onSyncZoneFrames != null) _onSyncZoneFrames();
                            RenderActiveTab();
                        }
                    }
                };
                zHeader.Children.Add(nameBox);

                var cbAuto = new CheckBox
                {
                    Content = "按本区文件数自动算长×宽",
                    IsChecked = selectedZone.AutoSize,
                    Foreground = UiTheme.FgSecondary(GlassMode),
                    FontSize = 11.2,
                    Margin = new Thickness(0, 0, 0, 8)
                };
                cbAuto.Checked += delegate
                {
                    selectedZone.AutoSize = true;
                    _engine.AutoFitZoneSizes(false);
                    bool blocked;
                    _engine.ApplyZonesToNativeDesktop(out blocked);
                    if (_onSyncZoneFrames != null) _onSyncZoneFrames();
                    RenderActiveTab();
                };
                cbAuto.Unchecked += delegate
                {
                    selectedZone.AutoSize = false;
                    _engine.SaveConfig();
                };
                zHeader.Children.Add(cbAuto);

                // Stepper controls for Cols, Rows, StartCol, StartRow (LIVE moves real desktop icons!)
                var stepGrid = new Grid();
                stepGrid.ColumnDefinitions.Add(new ColumnDefinition());
                stepGrid.ColumnDefinitions.Add(new ColumnDefinition());
                stepGrid.RowDefinitions.Add(new RowDefinition());
                stepGrid.RowDefinitions.Add(new RowDefinition());

                AddStepper(stepGrid, 0, 0, "宽 (列数)", selectedZone.Cols, 1, _engine.Config.GridTotalCols - selectedZone.StartCol, v => { selectedZone.Cols = v; selectedZone.AutoSize = false; _engine.SaveConfig(); _engine.ApplySingleZoneIconsLive(selectedZone.Id); if (_onSyncZoneFrames != null) _onSyncZoneFrames(); RenderActiveTab(); });
                AddStepper(stepGrid, 0, 1, "高 (行数)", selectedZone.Rows, 1, _engine.Config.GridTotalRows - selectedZone.StartRow, v => { selectedZone.Rows = v; selectedZone.AutoSize = false; _engine.SaveConfig(); _engine.ApplySingleZoneIconsLive(selectedZone.Id); if (_onSyncZoneFrames != null) _onSyncZoneFrames(); RenderActiveTab(); });
                AddStepper(stepGrid, 1, 0, "起始列", selectedZone.StartCol + 1, 1, _engine.Config.GridTotalCols - selectedZone.Cols + 1, v => { selectedZone.StartCol = v - 1; selectedZone.CustomPosition = true; _engine.SaveConfig(); _engine.ApplySingleZoneIconsLive(selectedZone.Id); if (_onSyncZoneFrames != null) _onSyncZoneFrames(); RenderActiveTab(); });
                AddStepper(stepGrid, 1, 1, "起始行", selectedZone.StartRow + 1, 1, _engine.Config.GridTotalRows - selectedZone.Rows + 1, v => { selectedZone.StartRow = v - 1; selectedZone.CustomPosition = true; _engine.SaveConfig(); _engine.ApplySingleZoneIconsLive(selectedZone.Id); if (_onSyncZoneFrames != null) _onSyncZoneFrames(); RenderActiveTab(); });

                zHeader.Children.Add(stepGrid);

                // Per-zone Bento icon size override (0 = follow global, 22..52 = per-zone override)
                int globalIconPx = DeskPilotConfig.ClampBentoIconSize(_engine.Config.BentoIconSize);
                int curZoneIconPx = selectedZone.BentoIconSize <= 0
                    ? 0
                    : Math.Max(22, Math.Min(52, selectedZone.BentoIconSize));
                int sliderInitIconPx = curZoneIconPx > 0 ? curZoneIconPx : globalIconPx;

                var iconSizeBox = new Border
                {
                    CornerRadius = new CornerRadius(10),
                    Background = UiTheme.InnerCardBg(GlassMode),
                    BorderBrush = UiTheme.DividerBrush(GlassMode),
                    BorderThickness = new Thickness(1),
                    Padding = new Thickness(8, 6, 8, 6),
                    Margin = new Thickness(2.5, 6, 2.5, 0)
                };
                var iconSizeSp = new StackPanel();
                var iconSizeHead = new DockPanel { Margin = new Thickness(0, 0, 0, 3) };
                var iconSizeValTb = new TextBlock
                {
                    Text = curZoneIconPx <= 0
                        ? string.Format("跟随全局 ({0}px)", globalIconPx)
                        : string.Format("{0} px", curZoneIconPx),
                    FontSize = 10.5,
                    FontWeight = FontWeights.SemiBold,
                    Foreground = curZoneIconPx <= 0 ? UiTheme.FgMuted(GlassMode) : UiTheme.FgAccent(GlassMode),
                    VerticalAlignment = VerticalAlignment.Center
                };
                DockPanel.SetDock(iconSizeValTb, Dock.Right);
                iconSizeHead.Children.Add(iconSizeValTb);
                iconSizeHead.Children.Add(new TextBlock
                {
                    Text = "单盒图标大小",
                    FontSize = 10.5,
                    Foreground = UiTheme.FgMuted(GlassMode),
                    VerticalAlignment = VerticalAlignment.Center
                });
                iconSizeSp.Children.Add(iconSizeHead);

                bool initializingIconSlider = true;
                bool pendingIconCommit = false;
                var iconSlider = new Slider
                {
                    Minimum = 22,
                    Maximum = 52,
                    Value = sliderInitIconPx,
                    TickFrequency = 1,
                    IsSnapToTickEnabled = true,
                    SmallChange = 1,
                    LargeChange = 4,
                    Cursor = Cursors.Hand,
                    ToolTip = "拖动自定义该分区盒图标大小 (22~52 px)，或点击下方「跟随全局」恢复全局配置"
                };

                Action<int> applyZoneBentoIconSize = delegate(int nextSize)
                {
                    int clamped = nextSize <= 0 ? 0 : Math.Max(22, Math.Min(52, nextSize));
                    if (selectedZone.BentoIconSize == clamped) return;
                    selectedZone.BentoIconSize = clamped;
                    selectedZone.NormalizeBento();
                    _engine.SaveConfig();
                    if (_onSyncZoneFrames != null) _onSyncZoneFrames();
                    if (Program.IsConsoleHostMode || ConsoleHostIpc.IsConnected)
                    {
                        Program.RequestHostRefreshGlass();
                    }
                    SetStatus(clamped <= 0
                        ? string.Format("「{0}」单盒图标大小已恢复跟随全局 ({1} px)", selectedZone.Name, globalIconPx)
                        : string.Format("「{0}」单盒图标大小已设为 {1} px", selectedZone.Name, clamped));
                    RenderActiveTab();
                };

                iconSlider.ValueChanged += delegate(object s, RoutedPropertyChangedEventArgs<double> ev)
                {
                    if (initializingIconSlider) return;
                    int px = Math.Max(22, Math.Min(52, (int)Math.Round(ev.NewValue)));
                    iconSizeValTb.Text = string.Format("{0} px", px);
                    iconSizeValTb.Foreground = UiTheme.FgAccent(GlassMode);
                    pendingIconCommit = true;
                };
                Action commitZoneIconSlider = delegate
                {
                    if (initializingIconSlider || !pendingIconCommit) return;
                    pendingIconCommit = false;
                    int px = Math.Max(22, Math.Min(52, (int)Math.Round(iconSlider.Value)));
                    applyZoneBentoIconSize(px);
                };
                iconSlider.PreviewMouseLeftButtonUp += delegate { commitZoneIconSlider(); };
                iconSlider.LostMouseCapture += delegate { commitZoneIconSlider(); };
                iconSlider.KeyUp += delegate { commitZoneIconSlider(); };
                initializingIconSlider = false;
                iconSizeSp.Children.Add(iconSlider);

                var presetRow = new UniformGrid
                {
                    Columns = 4,
                    Margin = new Thickness(0, 4, 0, 0)
                };
                var presets = new[]
                {
                    Tuple.Create(0, "跟随全局"),
                    Tuple.Create(26, "紧凑 26"),
                    Tuple.Create(34, "标准 34"),
                    Tuple.Create(44, "放大 44")
                };
                foreach (var p in presets)
                {
                    int targetSize = p.Item1;
                    bool active = curZoneIconPx == targetSize;
                    var pBtn = MakeActionBtn(
                        p.Item2,
                        active ? "#0284C7" : "#1E293B",
                        active ? "#FFFFFF" : "#CBD5E1",
                        delegate { applyZoneBentoIconSize(targetSize); });
                    pBtn.Padding = new Thickness(3, 2.5, 3, 2.5);
                    pBtn.FontSize = 9.8;
                    pBtn.Margin = new Thickness(1.5, 0, 1.5, 0);
                    presetRow.Children.Add(pBtn);
                }
                iconSizeSp.Children.Add(presetRow);
                iconSizeBox.Child = iconSizeSp;
                zHeader.Children.Add(iconSizeBox);

                // Per-zone Bento card header bar visibility ("inherit" | "show" | "hide")
                selectedZone.NormalizeBento();
                string curHeaderMode = selectedZone.BentoHeaderMode;
                bool globalHeadersOn = _engine.Config.BentoShowCardHeaders;

                var headerModeBox = new Border
                {
                    CornerRadius = new CornerRadius(10),
                    Background = UiTheme.InnerCardBg(GlassMode),
                    BorderBrush = UiTheme.DividerBrush(GlassMode),
                    BorderThickness = new Thickness(1),
                    Padding = new Thickness(8, 6, 8, 6),
                    Margin = new Thickness(2.5, 6, 2.5, 0)
                };
                var headerModeSp = new StackPanel();
                var headerModeHead = new DockPanel { Margin = new Thickness(0, 0, 0, 5) };
                var headerModeStateTb = new TextBlock
                {
                    Text = curHeaderMode == "show"
                        ? "始终显示"
                        : (curHeaderMode == "hide"
                            ? "隐藏标题"
                            : string.Format("跟随全局 ({0})", globalHeadersOn ? "显示" : "隐藏")),
                    FontSize = 10.5,
                    FontWeight = FontWeights.SemiBold,
                    Foreground = curHeaderMode == "inherit" ? UiTheme.FgMuted(GlassMode) : UiTheme.FgAccent(GlassMode),
                    VerticalAlignment = VerticalAlignment.Center
                };
                DockPanel.SetDock(headerModeStateTb, Dock.Right);
                headerModeHead.Children.Add(headerModeStateTb);
                headerModeHead.Children.Add(new TextBlock
                {
                    Text = "卡片标题栏",
                    FontSize = 10.5,
                    Foreground = UiTheme.FgMuted(GlassMode),
                    VerticalAlignment = VerticalAlignment.Center
                });
                headerModeSp.Children.Add(headerModeHead);

                var headerModeRow = new UniformGrid
                {
                    Columns = 3
                };
                var headerModes = new[]
                {
                    Tuple.Create("inherit", "跟随全局"),
                    Tuple.Create("show", "始终显示"),
                    Tuple.Create("hide", "隐藏标题")
                };
                foreach (var hm in headerModes)
                {
                    string modeId = hm.Item1;
                    bool active = string.Equals(curHeaderMode, modeId, StringComparison.OrdinalIgnoreCase);
                    var hmBtn = MakeActionBtn(
                        hm.Item2,
                        active ? "#0284C7" : "#1E293B",
                        active ? "#FFFFFF" : "#CBD5E1",
                        delegate
                        {
                            if (string.Equals(selectedZone.BentoHeaderMode, modeId, StringComparison.OrdinalIgnoreCase)) return;
                            selectedZone.BentoHeaderMode = modeId;
                            selectedZone.NormalizeBento();
                            _engine.SaveConfig();
                            if (_onSyncZoneFrames != null) _onSyncZoneFrames();
                            if (Program.IsConsoleHostMode || ConsoleHostIpc.IsConnected)
                            {
                                Program.RequestHostRefreshGlass();
                            }
                            SetStatus(modeId == "show"
                                ? string.Format("「{0}」已设为始终显示卡片标题栏", selectedZone.Name)
                                : (modeId == "hide"
                                    ? string.Format("「{0}」已隐藏卡片标题栏（极简纯图标卡片）", selectedZone.Name)
                                    : string.Format("「{0}」卡片标题栏已恢复跟随全局", selectedZone.Name)));
                            RenderActiveTab();
                        });
                    hmBtn.Padding = new Thickness(3, 2.5, 3, 2.5);
                    hmBtn.FontSize = 9.8;
                    hmBtn.Margin = new Thickness(1.5, 0, 1.5, 0);
                    headerModeRow.Children.Add(hmBtn);
                }
                headerModeSp.Children.Add(headerModeRow);
                headerModeBox.Child = headerModeSp;
                zHeader.Children.Add(headerModeBox);

                var snapItems = _engine.LatestSnapshot != null ? _engine.LatestSnapshot.Items : null;
                var zoneItems = snapItems != null
                    ? FilterBySearch(snapItems.Where(i => i.ZoneId == selectedZone.Id)).ToList()
                    : new List<DesktopItem>();
                var capInfo = new TextBlock
                {
                    Text = snapItems == null
                        ? string.Format("正在同步桌面图标… / 网格容量 {0} 格 ({1}×{2})", selectedZone.Capacity, selectedZone.Cols, selectedZone.Rows)
                        : string.Format("当前容纳：{0} 项 / 网格容量 {1} 格 ({2}×{3})", zoneItems.Count, selectedZone.Capacity, selectedZone.Cols, selectedZone.Rows),
                    FontSize = 11,
                    Foreground = zoneItems.Count > selectedZone.Capacity ? UiTheme.BrushHex("#FCA5A5") : UiTheme.BrushHex("#34D399"),
                    Margin = new Thickness(0, 10, 0, 8),
                    FontWeight = FontWeights.SemiBold
                };
                zHeader.Children.Add(capInfo);
                Grid.SetRow(zHeader, 0);
                rGrid.Children.Add(zHeader);

                var divider = new Border { Height = 1, Background = UiTheme.BrushHex("#FFFFFF", 18), Margin = new Thickness(0, 0, 0, 8) };
                Grid.SetRow(divider, 1);
                rGrid.Children.Add(divider);

                // Member icons list in this zone
                var itemList = new StackPanel();
                foreach (var it in zoneItems)
                {
                    var item = it;
                    var row = new Border
                    {
                        CornerRadius = new CornerRadius(8),
                        Background = UiTheme.BrushHex("#FFFFFF", 10),
                        Padding = new Thickness(7, 5, 7, 5),
                        Margin = new Thickness(0, 0, 0, 5),
                        Cursor = Cursors.Hand
                    };
                    var rg = new Grid();
                    rg.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
                    rg.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
                    rg.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

                    var ic = BuildSmallItemIcon(item, 24);
                    Grid.SetColumn(ic, 0);
                    rg.Children.Add(ic);

                    var txt = new StackPanel { Margin = new Thickness(7, 0, 4, 0), VerticalAlignment = VerticalAlignment.Center };
                    txt.Children.Add(new TextBlock { Text = item.DisplayName, FontSize = 11.5, Foreground = Brushes.White, TextTrimming = TextTrimming.CharacterEllipsis });
                    txt.Children.Add(new TextBlock
                    {
                        Text = item.IsLooseFile
                            ? ("散落文件 · " + (!string.IsNullOrEmpty(item.ContentReason) ? item.ContentReason : FormatUtil.FormatBytes(item.SizeBytes)))
                            : (!string.IsNullOrEmpty(item.ContentReason)
                                ? item.ContentReason
                                : (item.Kind == "directory" ? "文件夹 · 占 1 格" : "应用图标 · 占 1 格")),
                        FontSize = 9.5,
                        Foreground = item.IsLooseFile ? UiTheme.BrushHex("#FBBF24") : UiTheme.BrushHex("#94A3B8")
                    });
                    Grid.SetColumn(txt, 1);
                    rg.Children.Add(txt);

                    var moveCombo = new ComboBox
                    {
                        Width = 68,
                        Height = 22,
                        FontSize = 10,
                        VerticalAlignment = VerticalAlignment.Center,
                        ToolTip = "调整所属分区"
                    };
                    foreach (var oz in _engine.Config.Zones)
                    {
                        moveCombo.Items.Add(new ComboBoxItem { Content = oz.Name, Tag = oz.Id, IsSelected = oz.Id == item.ZoneId });
                    }
                    moveCombo.SelectionChanged += delegate
                    {
                        var sel = moveCombo.SelectedItem as ComboBoxItem;
                        if (sel != null && sel.Tag is string && (string)sel.Tag != item.ZoneId)
                        {
                            string oldZoneId = item.ZoneId;
                            string newZoneId = (string)sel.Tag;
                            _engine.Config.ManualZoneOverrides[item.FullPath] = newZoneId;
                            _engine.SaveConfig();
                            _engine.ReclassifyInMemory();
                            if (!string.IsNullOrEmpty(oldZoneId)) _engine.ApplySingleZoneIconsLive(oldZoneId);
                            _engine.ApplySingleZoneIconsLive(newZoneId);
                            if (_onSyncZoneFrames != null) _onSyncZoneFrames();
                            SetStatus(string.Format("已将「{0}」调整至「{1}」并同步桌面图标", item.DisplayName, sel.Content));
                            RenderActiveTab();
                        }
                    };
                    Grid.SetColumn(moveCombo, 2);
                    rg.Children.Add(moveCombo);

                    row.Child = rg;
                    row.MouseLeftButtonDown += delegate(object s, MouseButtonEventArgs e)
                    {
                        if (e.ClickCount == 2) { try { Win32Desktop.OpenPath(item.FullPath); } catch (Exception diagEx) { DiagLog.Swallow("MainWindow.Zones.BuildZoneMapView", diagEx); } }
                    };
                    itemList.Children.Add(row);
                }

                var scroll = new ScrollViewer { VerticalScrollBarVisibility = ScrollBarVisibility.Auto, Content = itemList };
                Grid.SetRow(scroll, 2);
                rGrid.Children.Add(scroll);

                rightPanel.Child = rGrid;
            }
            return rightPanel;
        }

        private void AddStepper(Grid parent, int row, int col, string label, int val, int min, int max, Action<int> onChange)
        {
            var box = new Border
            {
                CornerRadius = new CornerRadius(10),
                Background = UiTheme.InnerCardBg(GlassMode),
                BorderBrush = UiTheme.DividerBrush(GlassMode),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(8, 5, 8, 5),
                Margin = new Thickness(2.5)
            };
            var sp = new StackPanel();
            sp.Children.Add(new TextBlock { Text = label, FontSize = 10, Foreground = UiTheme.FgMuted(GlassMode) });
            var ctrl = new DockPanel { Margin = new Thickness(0, 3, 0, 0) };
            var minus = MakeTinyBtn("−", delegate { if (val > min) onChange(val - 1); });
            var plus = MakeTinyBtn("+", delegate { if (val < max) onChange(val + 1); });
            DockPanel.SetDock(minus, Dock.Left);
            DockPanel.SetDock(plus, Dock.Right);
            ctrl.Children.Add(minus);
            ctrl.Children.Add(plus);
            ctrl.Children.Add(new TextBlock { Text = val.ToString(), FontSize = 13, FontWeight = FontWeights.Bold, Foreground = UiTheme.FgPrimary(GlassMode), HorizontalAlignment = HorizontalAlignment.Center, VerticalAlignment = VerticalAlignment.Center });
            sp.Children.Add(ctrl);
            box.Child = sp;
            Grid.SetRow(box, row);
            Grid.SetColumn(box, col);
            parent.Children.Add(box);
        }
    }
}