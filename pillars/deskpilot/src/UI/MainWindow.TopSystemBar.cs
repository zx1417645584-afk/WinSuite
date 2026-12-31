using System;
using System.Windows;
using System.Windows.Controls;

namespace DeskPilot
{
    public partial class MainWindow
    {
        private UIElement BuildTopSystemBarSettingsCard(TopSystemBarConfig sysBar)
        {
            return BuildSettingsTopSystemBarSection();
        }

        // =========================================================================
        // 3. TOP NATIVE SYSTEM BAR SETTINGS (Dedicated Single-Focus View)
        // =========================================================================
        private UIElement BuildSettingsTopSystemBarSection()
        {
            TopSystemBarConfig sysBar = _engine.Config.TopSystemBar;
            var root = new StackPanel { HorizontalAlignment = HorizontalAlignment.Stretch };

            var centerBtn = MakeActionBtn("归位顶部居中", "#0284C7", "#FFFFFF", delegate
            {
                sysBar.Enabled = true;
                sysBar.Orientation = "horizontal";
                sysBar.TiltAngleDeg = 0.0;
                sysBar.HorizontalOffsetPx = 0;
                sysBar.TopMarginPx = 14;
                _engine.SaveConfig();
                if (_onSyncBeauty != null) _onSyncBeauty();
                TopSystemBarWindow.RefreshActiveInstance();
                RenderActiveTab();
                SetStatus("已将顶部系统悬浮条归位到顶部居中（开启灵动岛时将自动下移避让）");
            });
            centerBtn.Margin = new Thickness(0, 0, 6, 0);

            var resetBtn = MakeActionBtn("恢复默认", "#1E293B", "#E2E8F0", delegate
            {
                var def = new TopSystemBarConfig();
                sysBar.ShowLabels = false;
                sysBar.Style = def.Style;
                sysBar.Orientation = def.Orientation;
                sysBar.TiltAngleDeg = def.TiltAngleDeg;
                sysBar.LayerMode = def.LayerMode;
                sysBar.HoverEffect = def.HoverEffect;
                sysBar.IconSize = def.IconSize;
                sysBar.IconSpacing = def.IconSpacing;
                sysBar.TopMarginPx = def.TopMarginPx;
                sysBar.HorizontalOffsetPx = def.HorizontalOffsetPx;
                sysBar.BarOpacity = def.BarOpacity;
                sysBar.BackdropOpacity = def.BackdropOpacity;
                sysBar.BackdropRadius = def.BackdropRadius;
                sysBar.IconShadowOpacity = def.IconShadowOpacity;
                sysBar.ShowReflection = def.ShowReflection;
                sysBar.ReflectionOpacity = def.ReflectionOpacity;
                sysBar.ReflectionHeightRatio = def.ReflectionHeightRatio;
                sysBar.ReflectionGapPx = def.ReflectionGapPx;
                sysBar.ReflectionBlur = def.ReflectionBlur;
                sysBar.HoverScale = def.HoverScale;
                sysBar.HoverRadius = def.HoverRadius;
                sysBar.HoverLiftPx = def.HoverLiftPx;
                sysBar.AnimationSpeed = def.AnimationSpeed;
                sysBar.ShowTooltip = def.ShowTooltip;
                sysBar.TooltipFontSize = def.TooltipFontSize;
                _engine.SaveConfig();
                if (_onSyncBeauty != null) _onSyncBeauty();
                RenderActiveTab();
                SetStatus("已将顶部系统悬浮条所有视觉与动效参数恢复为推荐默认值");
            });
            resetBtn.Margin = new Thickness(0, 0, 6, 0);

            root.Children.Add(BuildSettingsHero(
                "桌面栏与悬浮岛",
                "顶部系统条",
                "将「此电脑 / 用户目录 / 回收站 / 控制面板 / 网络」收纳至顶部精巧玻璃胶囊，拖动滑块零闪烁即时生效",
                "M 2,2 L 14,2 Q 15,2 15,3.2 L 15,4.8 Q 15,6 14,6 L 2,6 Q 1,6 1,4.8 L 1,3.2 Q 1,2 2,2 Z M 2,8.5 L 14,8.5 L 14,13.5 L 2,13.5 Z",
                "#0EA5E9",
                sysBar.Enabled,
                delegate(bool on)
                {
                    sysBar.Enabled = on;
                    _engine.SaveConfig();
                    if (_onSyncBeauty != null) _onSyncBeauty();
                    if (_onSyncZoneFrames != null) _onSyncZoneFrames();
                    if (_onRefreshTray != null) _onRefreshTray();
                    RebuildNav();
                    RenderActiveTab();
                    SetStatus(sysBar.Enabled
                        ? "已开启顶部系统悬浮条（此电脑 / 用户目录 / 回收站 / 控制面板 / 网络）"
                        : "已关闭顶部系统悬浮条并还原桌面原生图标");
                },
                new UIElement[] { centerBtn, resetBtn }));

            string sub = string.IsNullOrEmpty(_topBarSettingsSubTab) ? "layout" : _topBarSettingsSubTab;
            root.Children.Add(BuildInnerSubTabBar(
                new[]
                {
                    Tuple.Create("layout", "外观与布局"),
                    Tuple.Create("motion", "动效与镜面倒影")
                },
                sub,
                delegate(string next)
                {
                    _topBarSettingsSubTab = next;
                    RenderActiveTab();
                }));

            if (sub == "motion") BuildTopBarMotionSubView(root, sysBar);
            else BuildTopBarLayoutSubView(root, sysBar);

            return root;
        }

        private void BuildTopBarLayoutSubView(StackPanel root, TopSystemBarConfig sysBar)
        {
            Action liveApply = delegate { TopSystemBarWindow.RefreshActiveInstance(); };
            Action commit = delegate { _engine.SaveConfig(); };

            // Card 1: Native icon deduplication + visual skin
            StackPanel skinBody;
            root.Children.Add(BuildSettingsSectionCard("原生图标联动与皮肤", "避免桌面与顶部条重复显示系统图标，并自由切换玻璃材质", out skinBody));

            AddSettingToggleRow(
                skinBody,
                "自动隐藏桌面重复的系统大图标",
                "开启顶部条后自动隐藏桌面原生此电脑/回收站等大图标；关闭或退出软件 100% 还原",
                sysBar.HideNativeSystemIcons,
                delegate(bool on)
                {
                    sysBar.HideNativeSystemIcons = on;
                    _engine.SaveConfig();
                    if (_onSyncBeauty != null) _onSyncBeauty();
                    if (_onSyncZoneFrames != null) _onSyncZoneFrames();
                    SetStatus(sysBar.HideNativeSystemIcons ? "已开启自动隐藏桌面重复系统大图标" : "已恢复显示桌面原生系统大图标");
                },
                true);

            string curSkin = DockBarWindow.NormalizeDockSkin(sysBar.Style);
            var skinWrap = new StackPanel { Margin = new Thickness(0, 8, 0, 0) };
            skinWrap.Children.Add(BuildSkinChoiceCards(
                new[]
                {
                    Tuple.Create("liquid", "真·液态玻璃", "#3B82F6", "#A5B4FC"),
                    Tuple.Create("reflection", "原生镜面倒影", "#0EA5E9", "#38BDF8"),
                    Tuple.Create("aurora", "极光冰晶", "#06B6D4", "#8B5CF6"),
                    Tuple.Create("obsidian", "深空黑曜", "#181B24", "#334155"),
                    Tuple.Create("crystal", "纯透水晶", "#CBD5E1", "#E2E8F0")
                },
                curSkin,
                delegate(string key)
                {
                    sysBar.Style = key;
                    sysBar.ShowReflection = (key == "reflection");
                    _engine.SaveConfig();
                    WallpaperRefractionSampler.ClearCache();
                    if (_onSyncBeauty != null) _onSyncBeauty();
                    RenderActiveTab();
                }));
            skinBody.Children.Add(skinWrap);

            // Card 2: Layer, orientation & tilt
            StackPanel placeBody;
            root.Children.Add(BuildSettingsSectionCard("显示层级与摆放姿态", "控制与桌面应用窗口的遮挡关系、横竖方向与倾斜角度", out placeBody));

            placeBody.Children.Add(BuildSegmentedRow(
                "显示层级",
                new[]
                {
                    Tuple.Create("desktop", "贴合桌面底层（推荐）"),
                    Tuple.Create("smart", "智能避让重叠窗口"),
                    Tuple.Create("topmost", "始终置顶悬浮")
                },
                sysBar.LayerMode ?? "desktop",
                delegate(string key)
                {
                    sysBar.LayerMode = key;
                    _engine.SaveConfig();
                    if (_onSyncBeauty != null) _onSyncBeauty();
                    RenderActiveTab();
                }));

            bool curVert = string.Equals(sysBar.Orientation, "vertical", StringComparison.OrdinalIgnoreCase);
            placeBody.Children.Add(BuildSegmentedRow(
                "排列方向",
                new[]
                {
                    Tuple.Create("horizontal", "横向排列"),
                    Tuple.Create("vertical", "竖向排列")
                },
                curVert ? "vertical" : "horizontal",
                delegate(string key)
                {
                    sysBar.Orientation = key;
                    _engine.SaveConfig();
                    if (_onSyncBeauty != null) _onSyncBeauty();
                    RenderActiveTab();
                }));

            var tiltRow = new DockPanel { Margin = new Thickness(0, 2, 0, 0) };
            var zeroBtn = MakeActionBtn("0° 归正", "#1E293B", "#E2E8F0", delegate
            {
                sysBar.TiltAngleDeg = 0.0;
                _engine.SaveConfig();
                if (_onSyncBeauty != null) _onSyncBeauty();
                RenderActiveTab();
            });
            zeroBtn.VerticalAlignment = VerticalAlignment.Center;
            zeroBtn.Margin = new Thickness(14, 12, 0, 0);
            DockPanel.SetDock(zeroBtn, Dock.Right);
            tiltRow.Children.Add(zeroBtn);
            var tiltSliderHost = new StackPanel();
            AddCompactSlider(tiltSliderHost, "倾斜角度", -45.0, 45.0, 1.0, Math.Max(-45.0, Math.Min(45.0, sysBar.TiltAngleDeg)),
                delegate(double v) { return string.Format("{0:+0.#;-0.#;0}°", v); },
                delegate(double v) { double deg = Math.Round(v); sysBar.TiltAngleDeg = deg; TopSystemBarWindow.UpdateTiltActiveInstance(deg); },
                commit);
            tiltRow.Children.Add(tiltSliderHost);
            placeBody.Children.Add(tiltRow);

            // Card 3: Dimensions, position & backdrop
            StackPanel dimBody;
            root.Children.Add(BuildSettingsSectionCard("尺寸、位置与胶囊材质", "实时调节图标大小、间距、屏幕边距与胶囊透明度", out dimBody));

            StackPanel colL, colR;
            var grid = BuildTwoColGrid(out colL, out colR);

            AddCompactSlider(colL, "图标大小", 16, 64, 1, sysBar.IconSize,
                delegate(double v) { return string.Format("{0:0} px", v); },
                delegate(double v) { sysBar.IconSize = (int)Math.Round(v); liveApply(); }, commit);

            AddCompactSlider(colL, "图标间距", 2, 36, 1, sysBar.IconSpacing,
                delegate(double v) { return string.Format("{0:0} px", v); },
                delegate(double v) { sysBar.IconSpacing = (int)Math.Round(v); liveApply(); }, commit);

            double maxTopSlider = Math.Max(300, sysBar.TopMarginPx);
            AddCompactSlider(colL, "距屏幕顶边距", 0, maxTopSlider, 1, sysBar.TopMarginPx,
                delegate(double v) { return string.Format("{0:0} px", v); },
                delegate(double v) { sysBar.TopMarginPx = (int)Math.Round(v); TopSystemBarWindow.RepositionActiveInstance(); }, commit);

            double maxHorizSlider = Math.Max(900, Math.Abs(sysBar.HorizontalOffsetPx));
            AddCompactSlider(colL, "水平位置偏移", -maxHorizSlider, maxHorizSlider, 2, sysBar.HorizontalOffsetPx,
                delegate(double v) { int iv = (int)Math.Round(v); return iv == 0 ? "居中 (0 px)" : string.Format("{0:+0;-0} px", iv); },
                delegate(double v) { sysBar.HorizontalOffsetPx = (int)Math.Round(v); TopSystemBarWindow.RepositionActiveInstance(); }, commit);

            AddCompactSlider(colR, "整体不透明度", 30, 100, 1, Math.Round(sysBar.BarOpacity * 100),
                delegate(double v) { return string.Format("{0:0}%", v); },
                delegate(double v) { sysBar.BarOpacity = v / 100.0; liveApply(); }, commit);

            AddCompactSlider(colR, "图标阴影强度", 0, 100, 2, Math.Round(sysBar.IconShadowOpacity * 100),
                delegate(double v) { return string.Format("{0:0}%", v); },
                delegate(double v) { sysBar.IconShadowOpacity = v / 100.0; liveApply(); }, commit);

            AddCompactSlider(colR, "胶囊背景透明度", 0, 95, 1, Math.Round(sysBar.BackdropOpacity * 100),
                delegate(double v) { return string.Format("{0:0}%", v); },
                delegate(double v) { sysBar.BackdropOpacity = v / 100.0; liveApply(); }, commit);

            AddCompactSlider(colR, "胶囊圆角半径", 0, 32, 1, sysBar.BackdropRadius,
                delegate(double v) { return string.Format("{0:0} px", v); },
                delegate(double v) { sysBar.BackdropRadius = (int)Math.Round(v); liveApply(); }, commit);

            dimBody.Children.Add(grid);
        }

        private void BuildTopBarMotionSubView(StackPanel root, TopSystemBarConfig sysBar)
        {
            Action liveApply = delegate { TopSystemBarWindow.RefreshActiveInstance(); };
            Action commit = delegate { _engine.SaveConfig(); };

            // Card 1: Hover animation
            StackPanel hoverBody;
            root.Children.Add(BuildSettingsSectionCard("悬停交互动效", "鼠标划过顶部图标时的放大、弹跳或发光反馈", out hoverBody));

            string curEff = sysBar.HoverEffect ?? "magnify";
            hoverBody.Children.Add(BuildSegmentedRow(
                "动效模式",
                new[]
                {
                    Tuple.Create("magnify", "波浪推开放大（推荐）"),
                    Tuple.Create("bounce", "轻盈弹跳浮出"),
                    Tuple.Create("glow", "柔和发光聚焦"),
                    Tuple.Create("none", "关闭动效")
                },
                curEff,
                delegate(string key)
                {
                    sysBar.HoverEffect = key;
                    _engine.SaveConfig();
                    if (_onSyncBeauty != null) _onSyncBeauty();
                    RenderActiveTab();
                }));

            bool motionOff = string.Equals(curEff, "none", StringComparison.OrdinalIgnoreCase);
            StackPanel hColL, hColR;
            var hGrid = BuildTwoColGrid(out hColL, out hColR);
            hGrid.Margin = new Thickness(0, 6, 0, 0);

            AddCompactSlider(hColL, "悬停放大倍率", 1.0, 1.8, 0.02, sysBar.HoverScale,
                delegate(double v) { return string.Format("{0:0.00}x", v); },
                delegate(double v) { sysBar.HoverScale = Math.Round(v, 2); liveApply(); }, commit, motionOff);

            AddCompactSlider(hColL, "波浪影响范围", 1.0, 4.5, 0.1, sysBar.HoverRadius,
                delegate(double v) { return string.Format("{0:0.0} 格", v); },
                delegate(double v) { sysBar.HoverRadius = Math.Round(v, 1); liveApply(); }, commit, motionOff);

            AddCompactSlider(hColR, "悬停上浮高度", 0, 26, 1, sysBar.HoverLiftPx,
                delegate(double v) { return string.Format("{0:0} px", v); },
                delegate(double v) { sysBar.HoverLiftPx = (int)Math.Round(v); liveApply(); }, commit, motionOff);

            AddCompactSlider(hColR, "动画跟手速度", 0.08, 0.55, 0.02, sysBar.AnimationSpeed,
                delegate(double v) { return string.Format("{0:0.00}", v); },
                delegate(double v) { sysBar.AnimationSpeed = Math.Round(v, 2); }, commit, motionOff);

            hoverBody.Children.Add(hGrid);

            // Card 2: Progressive Disclosure Reflection Card
            StackPanel refBody;
            root.Children.Add(BuildSettingsSectionCard("镜面倒影效果", "为顶部系统图标添加柔和镜面反射，仅开启时展开细调参数", out refBody));

            AddSettingToggleRow(
                refBody,
                "启用图标镜面倒影",
                sysBar.ShowReflection ? "已开启倒影，下方可精细调节倒影不透明度、高度与柔化模糊" : "当前已关闭（开启后自动展开 4 项精细倒影滑块）",
                sysBar.ShowReflection,
                delegate(bool on)
                {
                    sysBar.ShowReflection = on;
                    _engine.SaveConfig();
                    liveApply();
                    RenderActiveTab();
                },
                sysBar.ShowReflection);

            if (sysBar.ShowReflection)
            {
                StackPanel rColL, rColR;
                var rGrid = BuildTwoColGrid(out rColL, out rColR);
                rGrid.Margin = new Thickness(0, 6, 0, 0);

                AddCompactSlider(rColL, "倒影不透明度", 10, 100, 2, Math.Round(sysBar.ReflectionOpacity * 100),
                    delegate(double v) { return string.Format("{0:0}%", v); },
                    delegate(double v) { sysBar.ReflectionOpacity = v / 100.0; liveApply(); }, commit);

                AddCompactSlider(rColL, "倒影高度比例", 15, 100, 2, Math.Round(sysBar.ReflectionHeightRatio * 100),
                    delegate(double v) { return string.Format("{0:0}%", v); },
                    delegate(double v) { sysBar.ReflectionHeightRatio = v / 100.0; liveApply(); }, commit);

                AddCompactSlider(rColR, "图标与倒影间距", -4, 14, 1, sysBar.ReflectionGapPx,
                    delegate(double v) { return string.Format("{0:0} px", v); },
                    delegate(double v) { sysBar.ReflectionGapPx = (int)Math.Round(v); liveApply(); }, commit);

                AddCompactSlider(rColR, "倒影柔化模糊", 0.0, 8.0, 0.2, sysBar.ReflectionBlur,
                    delegate(double v) { return string.Format("{0:0.0} px", v); },
                    delegate(double v) { sysBar.ReflectionBlur = Math.Round(v, 1); liveApply(); }, commit);

                refBody.Children.Add(rGrid);
            }

            // Card 3: Tooltip Bubble Settings
            StackPanel tipBody;
            root.Children.Add(BuildSettingsSectionCard("悬停气泡名称", "鼠标指向顶部图标时显示名称气泡提示", out tipBody));

            AddSettingToggleRow(
                tipBody,
                "显示悬停气泡名称",
                "指向「此电脑 / 用户目录 / 回收站 / 控制面板 / 网络」时弹出清晰提示",
                sysBar.ShowTooltip,
                delegate(bool on)
                {
                    sysBar.ShowTooltip = on;
                    _engine.SaveConfig();
                    liveApply();
                    RenderActiveTab();
                },
                sysBar.ShowTooltip);

            if (sysBar.ShowTooltip)
            {
                var fontRow = new DockPanel { Margin = new Thickness(0, 8, 0, 2) };
                var stepper = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
                var fontVal = new TextBlock
                {
                    Text = sysBar.TooltipFontSize + " px",
                    Foreground = UiTheme.FgAccent(GlassMode),
                    FontSize = 12,
                    FontWeight = FontWeights.SemiBold,
                    VerticalAlignment = VerticalAlignment.Center,
                    Margin = new Thickness(10, 0, 10, 0)
                };
                stepper.Children.Add(MakeTinyBtn("-", delegate
                {
                    sysBar.TooltipFontSize = Math.Max(10, sysBar.TooltipFontSize - 1);
                    fontVal.Text = sysBar.TooltipFontSize + " px";
                    _engine.SaveConfig();
                    liveApply();
                }));
                stepper.Children.Add(fontVal);
                stepper.Children.Add(MakeTinyBtn("+", delegate
                {
                    sysBar.TooltipFontSize = Math.Min(16, sysBar.TooltipFontSize + 1);
                    fontVal.Text = sysBar.TooltipFontSize + " px";
                    _engine.SaveConfig();
                    liveApply();
                }));
                DockPanel.SetDock(stepper, Dock.Right);
                fontRow.Children.Add(stepper);
                fontRow.Children.Add(new TextBlock
                {
                    Text = "气泡文字字号",
                    FontSize = 12.5,
                    Foreground = UiTheme.FgPrimary(GlassMode),
                    VerticalAlignment = VerticalAlignment.Center
                });
                tipBody.Children.Add(fontRow);
            }
        }
    }
}
