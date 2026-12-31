using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Media;

namespace DeskPilot
{
    public partial class MainWindow
    {
        private UIElement BuildBeautySuiteView()
        {
            return BuildSettingsTaskbarSection();
        }

        // =========================================================================
        // 1. NATIVE TASKBAR SETTINGS (Dedicated Single-Focus View)
        // =========================================================================
        private UIElement BuildSettingsTaskbarSection()
        {
            var root = new StackPanel { HorizontalAlignment = HorizontalAlignment.Stretch };
            TaskbarBeautyConfig tb = _engine.Config.TaskbarBeauty;
            DockBarConfig dock = _engine.Config.Dock;

            // External process conflict warning banner (TaskbarX / Nexus)
            bool hasTaskbarX = TaskbarBeautifier.IsProcessRunning("TaskbarX");
            bool hasNexus = TaskbarBeautifier.IsProcessRunning("Nexus");
            if (hasTaskbarX || hasNexus)
            {
                root.Children.Add(BuildExternalConflictBanner(hasTaskbarX, hasNexus, tb, dock));
            }

            var restoreBtn = MakeActionBtn("还原系统默认", "#1E293B", "#E2E8F0", delegate
            {
                tb.Enabled = false;
                tb.AutoHideTaskbar = false;
                tb.HideDesktopIcons = false;
                tb.HideTaskbarSearch = false;
                tb.HideTaskbarTaskView = false;
                _engine.SaveConfig();
                if (_onSyncBeauty != null) _onSyncBeauty();
                NotifyTaskbarAction("restore");
                if (_onSyncZoneFrames != null) _onSyncZoneFrames();
                if (_onRefreshTray != null) _onRefreshTray();
                RebuildNav();
                RenderActiveTab();
                SetStatus("已还原 Windows 原生任务栏样式与图标位置");
            });
            restoreBtn.Margin = new Thickness(0, 0, 6, 0);

            root.Children.Add(BuildSettingsHero(
                "桌面栏与悬浮岛",
                "原生任务栏",
                "接管全透明/毛玻璃背景、图标平滑居中、自动隐藏与全屏底边穿透唤出（关闭或退出自动 100% 还原）",
                "M 2,10 L 14,10 L 14,13.5 L 2,13.5 Z M 2,2.5 L 14,2.5 L 14,8.5 L 2,8.5 Z",
                "#38BDF8",
                tb.Enabled,
                delegate(bool on)
                {
                    tb.Enabled = on;
                    _engine.SaveConfig();
                    if (_onSyncBeauty != null) _onSyncBeauty();
                    if (_onRefreshTray != null) _onRefreshTray();
                    RebuildNav();
                    RenderActiveTab();
                    SetStatus(tb.Enabled ? "已开启内置任务栏透明居中引擎" : "已关闭任务栏美化并还原原生任务栏");
                },
                new UIElement[] { restoreBtn }));

            Action syncTaskbarOnly = delegate
            {
                _engine.SaveConfig();
                NotifyTaskbarAction("sync");
            };

            // Card 1: Style & Icon Centering
            StackPanel styleBody;
            root.Children.Add(BuildSettingsSectionCard("背景样式与图标排布", "即时调整任务栏材质与居中动效，无需重启资源管理器", out styleBody));

            styleBody.Children.Add(BuildSegmentedRow(
                "背景样式",
                new[]
                {
                    Tuple.Create("transparent", "全透明"),
                    Tuple.Create("blur", "毛玻璃模糊"),
                    Tuple.Create("acrylic", "亚克力深玻"),
                    Tuple.Create("translucent", "深色半透"),
                    Tuple.Create("default", "系统默认")
                },
                tb.Style ?? "transparent",
                delegate(string key)
                {
                    tb.Style = key;
                    _engine.SaveConfig();
                    if (_onSyncBeauty != null) _onSyncBeauty();
                    RenderActiveTab();
                    SetStatus("任务栏背景样式已切换");
                }));

            AddSettingToggleRow(
                styleBody,
                "任务栏图标居中对齐",
                "自动计算当前图标宽度并将其平滑居中显示",
                tb.CenterIcons,
                delegate(bool on)
                {
                    tb.CenterIcons = on;
                    _engine.SaveConfig();
                    if (_onSyncBeauty != null) _onSyncBeauty();
                    RenderActiveTab();
                },
                true);

            AddSettingToggleRow(
                styleBody,
                "图标平滑滑动动画",
                "打开或关闭新应用时，任务栏图标以弹性动画平滑过渡",
                tb.SmoothAnimation,
                delegate(bool on)
                {
                    tb.SmoothAnimation = on;
                    _engine.SaveConfig();
                    NotifyTaskbarAction("notify");
                },
                true,
                !tb.CenterIcons);

            AddSettingToggleRow(
                styleBody,
                "窗口最大化时自动切回毛玻璃",
                "防止全屏浅色/白色网页时全透明任务栏文字与图标难以辨认",
                tb.OpaqueOnMaximize,
                delegate(bool on)
                {
                    tb.OpaqueOnMaximize = on;
                    _engine.SaveConfig();
                    NotifyTaskbarAction("notify");
                },
                false);

            // Card 2: Auto-hide takeover & cleanup items
            StackPanel hideBody;
            root.Children.Add(BuildSettingsSectionCard("自动隐藏接管与精简项", "修改前已自动备份原系统状态，关闭开关或退出软件时 100% 还原", out hideBody));

            AddSettingToggleRow(
                hideBody,
                "接管系统自动隐藏任务栏",
                "由 DeskPilot 托管自动隐藏状态，鼠标贴近底边即可唤出",
                tb.AutoHideTaskbar,
                delegate(bool on)
                {
                    bool wasEnabled = tb.Enabled;
                    tb.AutoHideTaskbar = on;
                    if (tb.AutoHideTaskbar && !tb.Enabled) tb.Enabled = true;
                    syncTaskbarOnly();
                    if (tb.Enabled != wasEnabled)
                    {
                        RebuildNav();
                        if (_onRefreshTray != null) _onRefreshTray();
                    }
                    RenderActiveTab();
                    SetStatus(tb.AutoHideTaskbar ? "已接管系统任务栏自动隐藏（退出自动还原）" : "已取消接管并还原任务栏自动隐藏原状态");
                },
                true);

            AddSettingToggleRow(
                hideBody,
                "全屏/无边框应用贴边穿透唤出",
                "解决浏览器 F11、视频全屏或无边框软件挡住底边热区导致隐藏任务栏拉不出来的问题",
                tb.RevealOnFullscreenEdge,
                delegate(bool on)
                {
                    tb.RevealOnFullscreenEdge = on;
                    syncTaskbarOnly();
                    RenderActiveTab();
                    SetStatus(tb.RevealOnFullscreenEdge ? "已开启全屏/无边框应用贴边穿透唤出隐藏任务栏" : "已关闭贴边穿透唤出");
                },
                true,
                !tb.AutoHideTaskbar);

            AddSettingToggleRow(
                hideBody,
                "全屏游戏防误触保护",
                "自动识别 Direct3D 独占及 LOL / PUBG / Steam / WeGame 等无边框游戏，避免拖视野误弹任务栏",
                tb.SkipEdgeRevealInGames,
                delegate(bool on)
                {
                    tb.SkipEdgeRevealInGames = on;
                    _engine.SaveConfig();
                    NotifyTaskbarAction("notify");
                    SetStatus(tb.SkipEdgeRevealInGames ? "已开启全屏游戏防误触保护" : "已关闭全屏游戏防误触保护");
                },
                true,
                !tb.AutoHideTaskbar || !tb.RevealOnFullscreenEdge);

            AddSettingToggleRow(
                hideBody,
                "隐藏任务栏搜索框",
                "精简任务栏左侧多余搜索入口，释放更多居中空间",
                tb.HideTaskbarSearch,
                delegate(bool on)
                {
                    bool wasEnabled = tb.Enabled;
                    tb.HideTaskbarSearch = on;
                    if (tb.HideTaskbarSearch && !tb.Enabled) tb.Enabled = true;
                    syncTaskbarOnly();
                    if (tb.Enabled != wasEnabled)
                    {
                        RebuildNav();
                        if (_onRefreshTray != null) _onRefreshTray();
                    }
                    RenderActiveTab();
                    SetStatus(tb.HideTaskbarSearch ? "已隐藏任务栏搜索框（退出自动还原）" : "已还原任务栏搜索框");
                },
                true);

            AddSettingToggleRow(
                hideBody,
                "隐藏任务视图按钮",
                "隐藏系统原生多桌面视图按钮，界面更纯粹",
                tb.HideTaskbarTaskView,
                delegate(bool on)
                {
                    bool wasEnabled = tb.Enabled;
                    tb.HideTaskbarTaskView = on;
                    if (tb.HideTaskbarTaskView && !tb.Enabled) tb.Enabled = true;
                    syncTaskbarOnly();
                    if (tb.Enabled != wasEnabled)
                    {
                        RebuildNav();
                        if (_onRefreshTray != null) _onRefreshTray();
                    }
                    RenderActiveTab();
                    SetStatus(tb.HideTaskbarTaskView ? "已隐藏任务栏任务视图按钮（退出自动还原）" : "已还原任务栏任务视图按钮");
                },
                false);

            // Card 3: Contrast & Fine-Tuning Sliders
            StackPanel tuneBody;
            root.Children.Add(BuildSettingsSectionCard("文字对比度与参数微调", "拖动滑块即时生效，调整任务栏透明度、偏移与响应手势", out tuneBody));

            string curContrastMode = string.IsNullOrEmpty(tb.TaskbarContrastMode)
                ? (tb.HighlightTaskbarIcons ? "auto" : "system")
                : tb.TaskbarContrastMode;

            tuneBody.Children.Add(BuildSegmentedRow(
                "文字/图标对比",
                new[]
                {
                    Tuple.Create("auto", "智能对比衬底（推荐）"),
                    Tuple.Create("white", "固定纯白高亮"),
                    Tuple.Create("system", "跟随系统默认")
                },
                curContrastMode,
                delegate(string cKey)
                {
                    tb.TaskbarContrastMode = cKey;
                    tb.HighlightTaskbarIcons = (cKey != "system");
                    if (cKey != "system" && !tb.Enabled) tb.Enabled = true;
                    syncTaskbarOnly();
                    RenderActiveTab();
                    if (cKey == "auto") SetStatus("已切换为智能对比衬底：暗壁纸全透明，遇亮色窗口自动平滑浮现暗色玻璃衬底");
                    else if (cKey == "white") SetStatus("已切换为固定纯白高亮（开始键/时间/托盘图标常驻纯白）");
                    else SetStatus("已关闭任务栏文字对比色接管并还原系统原配色");
                }));

            StackPanel colL, colR;
            var slGrid = BuildTwoColGrid(out colL, out colR);
            slGrid.Margin = new Thickness(0, 6, 0, 0);

            AddCompactSlider(colL, "背景不透明度", 0.0, 100.0, 1.0, tb.BackgroundAlpha,
                delegate(double v) { return string.Format("{0:0}%", v); },
                delegate(double v) { tb.BackgroundAlpha = (int)Math.Round(v); if (_taskbarBeautifier != null) _taskbarBeautifier.NotifyConfigChanged(); },
                delegate { _engine.SaveConfig(); NotifyTaskbarAction("notify"); });

            AddCompactSlider(colL, "居中水平偏移", -300.0, 300.0, 2.0, tb.HorizontalOffsetPx,
                delegate(double v) { int iv = (int)Math.Round(v); return iv == 0 ? "居中 (0 px)" : string.Format("{0:+0;-0} px", iv); },
                delegate(double v) { tb.HorizontalOffsetPx = (int)Math.Round(v); if (_taskbarBeautifier != null) _taskbarBeautifier.NotifyConfigChanged(); },
                delegate { _engine.SaveConfig(); NotifyTaskbarAction("notify"); },
                !tb.CenterIcons);

            AddCompactSlider(colR, "居中滑动速度", 0.1, 0.6, 0.02, (tb.AnimationSpeed > 0.01) ? tb.AnimationSpeed : 0.34,
                delegate(double v) { return string.Format("{0:0.00}", v); },
                delegate(double v) { tb.AnimationSpeed = Math.Round(v, 2); if (_taskbarBeautifier != null) _taskbarBeautifier.NotifyConfigChanged(); },
                delegate { _engine.SaveConfig(); NotifyTaskbarAction("notify"); },
                !tb.CenterIcons || !tb.SmoothAnimation);

            AddCompactSlider(colR, "贴边唤出延迟", 0.0, 500.0, 20.0, Math.Max(0, Math.Min(500, tb.EdgeRevealDelayMs)),
                delegate(double v) { return string.Format("{0:0} ms", v); },
                delegate(double v) { tb.EdgeRevealDelayMs = (int)Math.Round(v); if (_taskbarBeautifier != null) _taskbarBeautifier.NotifyConfigChanged(); },
                delegate { _engine.SaveConfig(); NotifyTaskbarAction("notify"); },
                !tb.AutoHideTaskbar);

            tuneBody.Children.Add(slGrid);
            return root;
        }

        private Border BuildExternalConflictBanner(bool hasTaskbarX, bool hasNexus, TaskbarBeautyConfig tb, DockBarConfig dock)
        {
            string conflictName = (hasTaskbarX && hasNexus) ? "TaskbarX 和 Winstep Nexus" : (hasTaskbarX ? "TaskbarX" : "Winstep Nexus");
            var banner = new Border
            {
                CornerRadius = new CornerRadius(12),
                Background = UiTheme.BrushHex("#451A03", 175),
                BorderBrush = UiTheme.BrushHex("#F59E0B", 130),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(14, 10, 14, 10),
                Margin = new Thickness(0, 0, 0, 12),
                Tag = "KeepOverWallpaper"
            };
            var sp = new StackPanel();
            sp.Children.Add(new TextBlock
            {
                Text = "检测到外部 " + conflictName + " 正在运行",
                FontSize = 13,
                FontWeight = FontWeights.Bold,
                Foreground = UiTheme.BrushHex("#FDE68A")
            });
            sp.Children.Add(new TextBlock
            {
                Text = "为避免两个软件同时抢占任务栏或底部叠加两个 Dock 栏，建议一键关闭外部进程并无缝切换为 DeskPilot 内置版本。",
                FontSize = 11.5,
                Foreground = UiTheme.BrushHex("#FEF3C7"),
                TextWrapping = TextWrapping.Wrap,
                Margin = new Thickness(0, 4, 0, 8)
            });
            var btns = new StackPanel { Orientation = Orientation.Horizontal };
            if (hasTaskbarX)
            {
                btns.Children.Add(MakeActionBtn("关闭外部 TaskbarX 并启用内置透明居中", "#D97706", "#FFFFFF", delegate
                {
                    TaskbarBeautifier.StopExternalProcess("TaskbarX");
                    tb.Enabled = true;
                    tb.Style = "transparent";
                    tb.CenterIcons = true;
                    _engine.SaveConfig();
                    if (_onSyncBeauty != null) _onSyncBeauty();
                    if (_onRefreshTray != null) _onRefreshTray();
                    RebuildNav();
                    RenderActiveTab();
                    SetStatus("已关闭外部 TaskbarX，并接管为 DeskPilot 内置任务栏透明居中引擎");
                }));
            }
            if (hasNexus)
            {
                btns.Children.Add(MakeActionBtn("关闭外部 Nexus 并启用内置倒影 Dock", "#0284C7", "#FFFFFF", delegate
                {
                    TaskbarBeautifier.StopExternalProcess("Nexus");
                    dock.Enabled = true;
                    dock.Style = "reflection";
                    dock.ShowReflection = true;
                    _engine.SaveConfig();
                    if (_onSyncBeauty != null) _onSyncBeauty();
                    if (_onRefreshTray != null) _onRefreshTray();
                    RebuildNav();
                    RenderActiveTab();
                    SetStatus("已关闭外部 Nexus，并启动 DeskPilot 内置底部倒影 Dock 栏");
                }));
            }
            sp.Children.Add(btns);
            banner.Child = sp;
            return banner;
        }

        // =========================================================================
        // 2. BOTTOM DOCK SETTINGS (Dedicated Single-Focus View with 3 Clean Sub-Tabs)
        // =========================================================================
        private UIElement BuildSettingsDockSection()
        {
            var root = new StackPanel { HorizontalAlignment = HorizontalAlignment.Stretch };
            DockBarConfig dock = _engine.Config.Dock;

            var centerBtn = MakeActionBtn("归位底部居中", "#1E293B", "#E2E8F0", delegate
            {
                dock.Orientation = "horizontal";
                dock.TiltAngleDeg = 0.0;
                dock.HorizontalOffsetPx = 0;
                dock.BottomMarginPx = 12;
                _engine.SaveConfig();
                if (_onSyncBeauty != null) _onSyncBeauty();
                DockBarWindow.RepositionActiveInstance();
                RenderActiveTab();
                SetStatus("已将底部 Dock 栏恢复为底部正中默认位置");
            });
            centerBtn.Margin = new Thickness(0, 0, 6, 0);

            var resetBtn = MakeActionBtn("恢复默认", "#1E293B", "#E2E8F0", delegate
            {
                var def = new DockBarConfig();
                dock.Style = def.Style;
                dock.LayerMode = def.LayerMode;
                dock.HoverEffect = def.HoverEffect;
                dock.IconSize = def.IconSize;
                dock.IconSpacing = def.IconSpacing;
                dock.BottomMarginPx = def.BottomMarginPx;
                dock.Orientation = def.Orientation;
                dock.TiltAngleDeg = def.TiltAngleDeg;
                dock.HorizontalOffsetPx = def.HorizontalOffsetPx;
                dock.DockOpacity = def.DockOpacity;
                dock.BackdropOpacity = def.BackdropOpacity;
                dock.BackdropRadius = def.BackdropRadius;
                dock.IconShadowOpacity = def.IconShadowOpacity;
                dock.ShowReflection = def.ShowReflection;
                dock.ReflectionOpacity = def.ReflectionOpacity;
                dock.ReflectionHeightRatio = def.ReflectionHeightRatio;
                dock.ReflectionGapPx = def.ReflectionGapPx;
                dock.ReflectionBlur = def.ReflectionBlur;
                dock.HoverScale = def.HoverScale;
                dock.HoverRadius = def.HoverRadius;
                dock.HoverLiftPx = def.HoverLiftPx;
                dock.AnimationSpeed = def.AnimationSpeed;
                dock.ShowTooltip = def.ShowTooltip;
                dock.TooltipFontSize = def.TooltipFontSize;
                _engine.SaveConfig();
                if (_onSyncBeauty != null) _onSyncBeauty();
                RenderActiveTab();
                SetStatus("已将 Dock 所有视觉与动效参数恢复为推荐默认值");
            });
            resetBtn.Margin = new Thickness(0, 0, 6, 0);

            var launchpadBtn = MakeActionBtn("🚀 打开启动台", "#0284C7", "#FFFFFF", delegate
            {
                Program.TriggerLaunchpadViaHostOrLocal();
                SetStatus("已呼出桌面应用启动台");
            });
            launchpadBtn.Margin = new Thickness(0, 0, 6, 0);

            root.Children.Add(BuildSettingsHero(
                "桌面栏与悬浮岛",
                "底部悬浮 Dock",
                "支持真·液态玻璃与原生倒影多皮肤，拖动滑块零闪烁实时预览；可直接把任意软件拖放至 Dock 固定",
                "M 1.5,10.5 L 14.5,10.5 Q 15.5,10.5 15.5,11.8 L 15.5,13 Q 15.5,14 14.5,14 L 1.5,14 Q 0.5,14 0.5,13 L 0.5,11.8 Q 0.5,10.5 1.5,10.5 Z M 3.5,6.5 L 5.5,6.5 L 5.5,8.5 L 3.5,8.5 Z M 7,5.5 L 9,5.5 L 9,8.5 L 7,8.5 Z M 10.5,6.5 L 12.5,6.5 L 12.5,8.5 L 10.5,8.5 Z",
                "#6366F1",
                dock.Enabled,
                delegate(bool on)
                {
                    dock.Enabled = on;
                    _engine.SaveConfig();
                    if (_onSyncBeauty != null) _onSyncBeauty();
                    if (_onRefreshTray != null) _onRefreshTray();
                    RebuildNav();
                    RenderActiveTab();
                    SetStatus(dock.Enabled ? "已启动底部悬浮 Dock 栏" : "已关闭底部悬浮 Dock 栏");
                },
                new UIElement[] { launchpadBtn, centerBtn, resetBtn }));

            // Clean 3-tab switcher so users never face a 16-slider wall + huge app list all at once
            string sub = string.IsNullOrEmpty(_dockSettingsSubTab) ? "layout" : _dockSettingsSubTab;
            root.Children.Add(BuildInnerSubTabBar(
                new[]
                {
                    Tuple.Create("layout", "外观与布局"),
                    Tuple.Create("motion", "动效与镜面倒影"),
                    Tuple.Create("items", string.Format("图标与快捷管理 ({0})", dock.Items.Count))
                },
                sub,
                delegate(string next)
                {
                    _dockSettingsSubTab = next;
                    RenderActiveTab();
                }));

            if (sub == "motion") BuildDockMotionSubView(root, dock);
            else if (sub == "items") BuildDockItemsSubView(root, dock);
            else BuildDockLayoutSubView(root, dock);

            return root;
        }

        private void BuildDockLayoutSubView(StackPanel root, DockBarConfig dock)
        {
            Action liveApply = delegate { DockBarWindow.RefreshActiveInstance(); };
            Action liveRepos = delegate { DockBarWindow.RepositionActiveInstance(); };
            Action commit = delegate
            {
                _engine.SaveConfig();
                if ((Program.IsConsoleHostMode || ConsoleHostIpc.IsConnected) && _onSyncBeauty != null)
                    _onSyncBeauty();
            };

            // Card 1: Skin Swatches
            StackPanel skinBody;
            root.Children.Add(BuildSettingsSectionCard("外观皮肤", "选择 Dock 胶囊底座的光学质感风格", out skinBody));
            string curSkin = DockBarWindow.NormalizeDockSkin(dock.Style);
            skinBody.Children.Add(BuildSkinChoiceCards(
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
                    dock.Style = key;
                    dock.ShowReflection = (key == "reflection");
                    _engine.SaveConfig();
                    WallpaperRefractionSampler.ClearCache();
                    if (_onSyncBeauty != null) _onSyncBeauty();
                    RenderActiveTab();
                    SetStatus("Dock 外观皮肤已切换");
                }));

            // Card 2: Placement, Layer & Tilt
            StackPanel placeBody;
            root.Children.Add(BuildSettingsSectionCard("显示层级与摆放姿态", "决定 Dock 是否避让应用窗口，并支持横向/竖向与自由倾斜角度", out placeBody));

            placeBody.Children.Add(BuildSegmentedRow(
                "显示层级",
                new[]
                {
                    Tuple.Create("desktop", "贴合桌面底层（推荐）"),
                    Tuple.Create("smart", "智能避让重叠窗口"),
                    Tuple.Create("topmost", "始终置顶悬浮")
                },
                dock.LayerMode ?? "desktop",
                delegate(string key)
                {
                    dock.LayerMode = key;
                    _engine.SaveConfig();
                    if (_onSyncBeauty != null) _onSyncBeauty();
                    RenderActiveTab();
                }));

            bool isVert = string.Equals(dock.Orientation, "vertical", StringComparison.OrdinalIgnoreCase);
            placeBody.Children.Add(BuildSegmentedRow(
                "排列方向",
                new[]
                {
                    Tuple.Create("horizontal", "横向排列"),
                    Tuple.Create("vertical", "竖向排列")
                },
                isVert ? "vertical" : "horizontal",
                delegate(string key)
                {
                    dock.Orientation = key;
                    _engine.SaveConfig();
                    DockBarWindow.RefreshActiveInstance();
                    RenderActiveTab();
                }));

            var tiltRow = new DockPanel { Margin = new Thickness(0, 2, 0, 0) };
            var zeroTiltBtn = MakeActionBtn("0° 归正", "#1E293B", "#E2E8F0", delegate
            {
                dock.TiltAngleDeg = 0.0;
                _engine.SaveConfig();
                DockBarWindow.RefreshActiveInstance();
                RenderActiveTab();
                SetStatus("已将底部 Dock 栏倾斜角度归零 (0°)");
            });
            zeroTiltBtn.VerticalAlignment = VerticalAlignment.Center;
            zeroTiltBtn.Margin = new Thickness(14, 12, 0, 0);
            DockPanel.SetDock(zeroTiltBtn, Dock.Right);
            tiltRow.Children.Add(zeroTiltBtn);
            var tiltSliderHost = new StackPanel();
            AddCompactSlider(tiltSliderHost, "倾斜角度", -45.0, 45.0, 1.0, Math.Max(-45.0, Math.Min(45.0, dock.TiltAngleDeg)),
                delegate(double v) { return string.Format("{0:+0;-0;0}°", v); },
                delegate(double v) { dock.TiltAngleDeg = Math.Round(v); DockBarWindow.UpdateTiltActiveInstance(dock.TiltAngleDeg); },
                commit);
            tiltRow.Children.Add(tiltSliderHost);
            placeBody.Children.Add(tiltRow);

            // Card 3: Dimensions & Opacity (Balanced 2x4 compact sliders)
            StackPanel dimBody;
            root.Children.Add(BuildSettingsSectionCard("尺寸、位置与胶囊材质", "实时微调图标尺寸、位置边距与胶囊圆角透明度", out dimBody));

            StackPanel colL, colR;
            var grid = BuildTwoColGrid(out colL, out colR);

            AddCompactSlider(colL, "图标大小", 28.0, 80.0, 1.0, dock.IconSize,
                delegate(double v) { return string.Format("{0:0} px", v); },
                delegate(double v) { dock.IconSize = (int)Math.Round(v); liveApply(); }, commit);

            AddCompactSlider(colL, "图标间距", 2.0, 36.0, 1.0, dock.IconSpacing,
                delegate(double v) { return string.Format("{0:0} px", v); },
                delegate(double v) { dock.IconSpacing = (int)Math.Round(v); liveApply(); }, commit);

            double dockBottomMax = Math.Max(300.0, dock.BottomMarginPx);
            AddCompactSlider(colL, "距屏幕底边距", 0.0, dockBottomMax, 1.0, dock.BottomMarginPx,
                delegate(double v) { return string.Format("{0:0} px", v); },
                delegate(double v) { dock.BottomMarginPx = (int)Math.Round(v); liveRepos(); }, commit);

            double dockOffMax = Math.Max(600.0, Math.Abs(dock.HorizontalOffsetPx));
            AddCompactSlider(colL, "水平位置偏移", -dockOffMax, dockOffMax, 2.0, dock.HorizontalOffsetPx,
                delegate(double v) { int iv = (int)Math.Round(v); return iv == 0 ? "居中 (0 px)" : string.Format("{0:+0;-0} px", iv); },
                delegate(double v) { dock.HorizontalOffsetPx = (int)Math.Round(v); liveRepos(); }, commit);

            AddCompactSlider(colR, "整体不透明度", 30.0, 100.0, 1.0, Math.Round(dock.DockOpacity * 100.0),
                delegate(double v) { return string.Format("{0:0}%", v); },
                delegate(double v) { dock.DockOpacity = v / 100.0; liveApply(); }, commit);

            AddCompactSlider(colR, "图标阴影强度", 0.0, 100.0, 2.0, Math.Round(dock.IconShadowOpacity * 100.0),
                delegate(double v) { return string.Format("{0:0}%", v); },
                delegate(double v) { dock.IconShadowOpacity = v / 100.0; liveApply(); }, commit);

            AddCompactSlider(colR, "胶囊背景透明度", 0.0, 95.0, 1.0, Math.Round(dock.BackdropOpacity * 100.0),
                delegate(double v) { return string.Format("{0:0}%", v); },
                delegate(double v) { dock.BackdropOpacity = v / 100.0; liveApply(); }, commit);

            AddCompactSlider(colR, "胶囊圆角半径", 0.0, 32.0, 1.0, dock.BackdropRadius,
                delegate(double v) { return string.Format("{0:0} px", v); },
                delegate(double v) { dock.BackdropRadius = (int)Math.Round(v); liveApply(); }, commit);

            dimBody.Children.Add(grid);
        }

        private void BuildDockMotionSubView(StackPanel root, DockBarConfig dock)
        {
            Action liveApply = delegate { DockBarWindow.RefreshActiveInstance(); };
            Action commit = delegate
            {
                _engine.SaveConfig();
                if ((Program.IsConsoleHostMode || ConsoleHostIpc.IsConnected) && _onSyncBeauty != null)
                    _onSyncBeauty();
            };

            // Card 1: Hover Animation
            StackPanel hoverBody;
            root.Children.Add(BuildSettingsSectionCard("悬停交互动效", "波浪推开放大会平滑向两侧让位，相邻图标绝不重叠", out hoverBody));

            string curEff = dock.HoverEffect ?? "magnify";
            hoverBody.Children.Add(BuildSegmentedRow(
                "动效模式",
                new[]
                {
                    Tuple.Create("magnify", "波浪推开放大（推荐）"),
                    Tuple.Create("bounce", "轻盈上浮弹跳"),
                    Tuple.Create("glow", "柔和发光聚焦"),
                    Tuple.Create("none", "关闭动效")
                },
                curEff,
                delegate(string key)
                {
                    dock.HoverEffect = key;
                    _engine.SaveConfig();
                    if (_onSyncBeauty != null) _onSyncBeauty();
                    RenderActiveTab();
                }));

            bool motionOff = string.Equals(curEff, "none", StringComparison.OrdinalIgnoreCase);
            StackPanel hColL, hColR;
            var hGrid = BuildTwoColGrid(out hColL, out hColR);
            hGrid.Margin = new Thickness(0, 6, 0, 0);

            AddCompactSlider(hColL, "悬停放大倍率", 1.0, 1.8, 0.02, dock.HoverScale,
                delegate(double v) { return string.Format("{0:0.00}x", v); },
                delegate(double v) { dock.HoverScale = Math.Round(v, 2); liveApply(); }, commit, motionOff);

            AddCompactSlider(hColL, "波浪影响范围", 1.0, 4.5, 0.1, dock.HoverRadius,
                delegate(double v) { return string.Format("{0:0.0} 格", v); },
                delegate(double v) { dock.HoverRadius = Math.Round(v, 1); liveApply(); }, commit, motionOff);

            AddCompactSlider(hColR, "悬停上浮高度", 0.0, 26.0, 1.0, dock.HoverLiftPx,
                delegate(double v) { return string.Format("{0:0} px", v); },
                delegate(double v) { dock.HoverLiftPx = (int)Math.Round(v); liveApply(); }, commit, motionOff);

            AddCompactSlider(hColR, "动画跟手速度", 0.08, 0.55, 0.02, dock.AnimationSpeed,
                delegate(double v) { return string.Format("{0:0.00}", v); },
                delegate(double v) { dock.AnimationSpeed = Math.Round(v, 2); }, commit, motionOff);

            hoverBody.Children.Add(hGrid);

            // Card 2: Progressive Disclosure Reflection Card
            StackPanel refBody;
            root.Children.Add(BuildSettingsSectionCard("镜面倒影效果", "为 Dock 图标底部渲染柔和镜面反射，仅开启时展开细调参数", out refBody));

            AddSettingToggleRow(
                refBody,
                "启用图标镜面倒影",
                dock.ShowReflection ? "已开启倒影，下方可精细调节倒影不透明度、高度与柔化模糊" : "当前已关闭（开启后自动展开 4 项精细倒影滑块）",
                dock.ShowReflection,
                delegate(bool on)
                {
                    dock.ShowReflection = on;
                    _engine.SaveConfig();
                    liveApply();
                    RenderActiveTab();
                },
                dock.ShowReflection);

            if (dock.ShowReflection)
            {
                StackPanel rColL, rColR;
                var rGrid = BuildTwoColGrid(out rColL, out rColR);
                rGrid.Margin = new Thickness(0, 6, 0, 0);

                AddCompactSlider(rColL, "倒影不透明度", 10.0, 100.0, 2.0, Math.Round(dock.ReflectionOpacity * 100.0),
                    delegate(double v) { return string.Format("{0:0}%", v); },
                    delegate(double v) { dock.ReflectionOpacity = v / 100.0; liveApply(); }, commit);

                AddCompactSlider(rColL, "倒影高度比例", 15.0, 100.0, 2.0, Math.Round(dock.ReflectionHeightRatio * 100.0),
                    delegate(double v) { return string.Format("{0:0}%", v); },
                    delegate(double v) { dock.ReflectionHeightRatio = v / 100.0; liveApply(); }, commit);

                AddCompactSlider(rColR, "图标与倒影间距", -4.0, 14.0, 1.0, dock.ReflectionGapPx,
                    delegate(double v) { return string.Format("{0:0} px", v); },
                    delegate(double v) { dock.ReflectionGapPx = (int)Math.Round(v); liveApply(); }, commit);

                AddCompactSlider(rColR, "倒影柔化模糊", 0.0, 8.0, 0.2, dock.ReflectionBlur,
                    delegate(double v) { return string.Format("{0:0.0} px", v); },
                    delegate(double v) { dock.ReflectionBlur = Math.Round(v, 1); liveApply(); }, commit);

                refBody.Children.Add(rGrid);
            }

            // Card 3: Tooltip Bubble Settings
            StackPanel tipBody;
            root.Children.Add(BuildSettingsSectionCard("悬停气泡名称", "鼠标指向图标时在上方弹出应用名称气泡", out tipBody));

            AddSettingToggleRow(
                tipBody,
                "显示悬停气泡名称",
                "方便快速识别相近图标的应用名称",
                dock.ShowTooltip,
                delegate(bool on)
                {
                    dock.ShowTooltip = on;
                    _engine.SaveConfig();
                    liveApply();
                    if ((Program.IsConsoleHostMode || ConsoleHostIpc.IsConnected) && _onSyncBeauty != null)
                        _onSyncBeauty();
                    RenderActiveTab();
                },
                dock.ShowTooltip);

            if (dock.ShowTooltip)
            {
                var fontRow = new DockPanel { Margin = new Thickness(0, 8, 0, 2) };
                var stepper = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
                var fontVal = new TextBlock
                {
                    Text = dock.TooltipFontSize + " px",
                    Foreground = UiTheme.FgAccent(GlassMode),
                    FontSize = 12,
                    FontWeight = FontWeights.SemiBold,
                    VerticalAlignment = VerticalAlignment.Center,
                    Margin = new Thickness(10, 0, 10, 0)
                };
                stepper.Children.Add(MakeTinyBtn("-", delegate
                {
                    dock.TooltipFontSize = Math.Max(10, dock.TooltipFontSize - 1);
                    fontVal.Text = dock.TooltipFontSize + " px";
                    _engine.SaveConfig();
                    liveApply();
                }));
                stepper.Children.Add(fontVal);
                stepper.Children.Add(MakeTinyBtn("+", delegate
                {
                    dock.TooltipFontSize = Math.Min(16, dock.TooltipFontSize + 1);
                    fontVal.Text = dock.TooltipFontSize + " px";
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

        private const string DockReorderDragFormat = "DeskPilot.DockItemReorderIndex";
        private Point _dockDragStartPoint;
        private int _dockDragSourceIndex = -1;

        internal static bool ReorderDockItems(List<DockItemConfig> items, int fromIndex, int toIndex)
        {
            if (items == null || fromIndex < 0 || fromIndex >= items.Count || toIndex < 0 || toIndex > items.Count)
                return false;
            int target = toIndex > fromIndex ? toIndex - 1 : toIndex;
            target = Math.Max(0, Math.Min(items.Count - 1, target));
            if (target == fromIndex) return false;
            var moved = items[fromIndex];
            items.RemoveAt(fromIndex);
            items.Insert(target, moved);
            return true;
        }

        internal static bool ToggleDockSystemCommand(DockBarConfig dock, string target, string label, out bool nowEnabled)
        {
            nowEnabled = false;
            if (dock == null || string.IsNullOrWhiteSpace(target)) return false;
            if (dock.Items == null) dock.Items = new List<DockItemConfig>();

            bool isLaunchpad = string.Equals(target, "launchpad", StringComparison.OrdinalIgnoreCase);
            bool isControlCenter = string.Equals(target, "control_center", StringComparison.OrdinalIgnoreCase);
            int existingIdx = dock.Items.FindIndex(delegate(DockItemConfig x)
            {
                return x != null && x.Kind == "sys" && string.Equals(x.Target, target, StringComparison.OrdinalIgnoreCase);
            });
            bool currentlyActive = existingIdx >= 0
                || (isLaunchpad && dock.ShowLaunchpadButton)
                || (isControlCenter && dock.ShowControlCenterButton);

            if (currentlyActive)
            {
                dock.Items.RemoveAll(delegate(DockItemConfig x)
                {
                    return x != null && x.Kind == "sys" && string.Equals(x.Target, target, StringComparison.OrdinalIgnoreCase);
                });
                if (isLaunchpad) dock.ShowLaunchpadButton = false;
                if (isControlCenter) dock.ShowControlCenterButton = false;
                nowEnabled = false;
                return true;
            }

            var newItem = new DockItemConfig
            {
                Id = Guid.NewGuid().ToString("N").Substring(0, 8),
                Kind = "sys",
                Target = target,
                Label = label
            };
            if (isLaunchpad)
            {
                dock.ShowLaunchpadButton = true;
                dock.Items.Insert(0, newItem);
            }
            else if (isControlCenter)
            {
                dock.ShowControlCenterButton = true;
                dock.Items.Add(newItem);
            }
            else
            {
                dock.Items.Add(newItem);
            }
            nowEnabled = true;
            return true;
        }

        private static bool IsClickInsideButton(DependencyObject source)
        {
            var cur = source;
            while (cur != null)
            {
                if (cur is System.Windows.Controls.Primitives.ButtonBase) return true;
                cur = VisualTreeHelper.GetParent(cur);
            }
            return false;
        }

        private void BuildDockItemsSubView(StackPanel root, DockBarConfig dock)
        {
            Action<string, string, string> addSys = delegate(string kind, string target, string label)
            {
                dock.Items.Add(new DockItemConfig { Kind = kind, Target = target, Label = label });
                _engine.SaveConfig();
                if (_onSyncBeauty != null) _onSyncBeauty();
                RenderActiveTab();
                SetStatus("已添加到 Dock：" + label);
            };

            // Card 1: Pinned Items List & Quick Actions
            StackPanel listBody;
            root.Children.Add(BuildSettingsSectionCard(
                string.Format("已固定图标清单（共 {0} 项）", dock.Items.Count),
                "按住任意行或左侧 ⠿ 手柄即可直接上下拖拽排序，松手即时同步 Dock；平时也可直接将桌面软件拖放到 Dock 上自动固定",
                out listBody));

            var toolRow = new WrapPanel { Margin = new Thickness(0, 0, 0, 10) };
            toolRow.Children.Add(MakeActionBtn("+ 浏览添加本地软件", "#0284C7", "#FFFFFF", delegate
            {
                var dlg = new Microsoft.Win32.OpenFileDialog
                {
                    Title = "选择要固定到 Dock 栏的程序或快捷方式",
                    Filter = "应用程序与快捷方式 (*.exe;*.lnk;*.url;*.rdp;*.bat;*.cmd)|*.exe;*.lnk;*.url;*.rdp;*.bat;*.cmd|所有文件 (*.*)|*.*",
                    InitialDirectory = _engine.UserDesktopPath,
                    DereferenceLinks = false,
                    Multiselect = true
                };
                if (dlg.ShowDialog(this) == true)
                {
                    foreach (string file in dlg.FileNames)
                    {
                        string shellName = Win32Desktop.GetShellDisplayName(file);
                        string label = !string.IsNullOrEmpty(shellName) ? shellName : Path.GetFileNameWithoutExtension(file);
                        if (string.IsNullOrEmpty(label)) label = file;
                        int insertIdx = dock.Items.Count;
                        for (int k = dock.Items.Count - 1; k >= 0; k--)
                        {
                            if (dock.Items[k].Kind == "sys" && (dock.Items[k].Target == "power" || dock.Items[k].Target == "deskpilot" || dock.Items[k].Target == "control_center"))
                                insertIdx = k;
                            else break;
                        }
                        dock.Items.Insert(insertIdx, new DockItemConfig
                        {
                            Id = Guid.NewGuid().ToString("N").Substring(0, 8),
                            Kind = "app",
                            Target = file,
                            Label = label
                        });
                    }
                    _engine.SaveConfig();
                    if (_onSyncBeauty != null) _onSyncBeauty();
                    RenderActiveTab();
                }
            }));
            toolRow.Children.Add(MakeActionBtn("+ 视觉分隔线", "#1E293B", "#E2E8F0", delegate { addSys("separator", "", "分隔线"); }));
            toolRow.Children.Add(MakeActionBtn("从桌面重建默认列表", "#1E293B", "#E2E8F0", delegate
            {
                dock.Items = _engine.CreateDefaultDockItems();
                _engine.SaveConfig();
                if (_onSyncBeauty != null) _onSyncBeauty();
                RenderActiveTab();
                SetStatus("已根据当前桌面快捷方式重建默认 Dock 图标列表");
            }));
            listBody.Children.Add(toolRow);

            Brush defaultRowBg = UiTheme.InnerCardBg(GlassMode);
            Brush defaultRowBorder = UiTheme.DividerBrush(GlassMode);
            Brush dropAccentBrush = UiTheme.BrushHex("#38BDF8");
            Brush dragHoverBg = UiTheme.BrushHex("#0EA5E9", 28);

            for (int j = 0; j < dock.Items.Count; j++)
            {
                int idx = j;
                DockItemConfig item = dock.Items[j];
                var rowBorder = new Border
                {
                    CornerRadius = new CornerRadius(9),
                    Background = defaultRowBg,
                    BorderBrush = defaultRowBorder,
                    BorderThickness = new Thickness(1),
                    Padding = new Thickness(10, 6, 10, 6),
                    Margin = new Thickness(0, 0, 0, 5),
                    AllowDrop = true,
                    Cursor = Cursors.SizeAll,
                    ToolTip = "按住上下拖拽即可调整图标顺序"
                };

                // Smooth drag-and-drop row reordering
                rowBorder.PreviewMouseLeftButtonDown += delegate(object s, MouseButtonEventArgs ev)
                {
                    if (IsClickInsideButton(ev.OriginalSource as DependencyObject))
                    {
                        _dockDragSourceIndex = -1;
                        return;
                    }
                    _dockDragStartPoint = ev.GetPosition(null);
                    _dockDragSourceIndex = idx;
                };
                rowBorder.PreviewMouseMove += delegate(object s, MouseEventArgs ev)
                {
                    if (ev.LeftButton != MouseButtonState.Pressed || _dockDragSourceIndex != idx) return;
                    Point cur = ev.GetPosition(null);
                    if (Math.Abs(cur.X - _dockDragStartPoint.X) < SystemParameters.MinimumHorizontalDragDistance &&
                        Math.Abs(cur.Y - _dockDragStartPoint.Y) < SystemParameters.MinimumVerticalDragDistance)
                        return;

                    int dragIdx = _dockDragSourceIndex;
                    _dockDragSourceIndex = -1;
                    rowBorder.Opacity = 0.55;
                    try
                    {
                        var data = new DataObject(DockReorderDragFormat, dragIdx);
                        DragDrop.DoDragDrop(rowBorder, data, DragDropEffects.Move);
                    }
                    finally
                    {
                        rowBorder.Opacity = 1.0;
                    }
                };
                rowBorder.DragOver += delegate(object s, DragEventArgs ev)
                {
                    if (!ev.Data.GetDataPresent(DockReorderDragFormat))
                    {
                        ev.Effects = DragDropEffects.None;
                        ev.Handled = true;
                        return;
                    }
                    ev.Effects = DragDropEffects.Move;
                    ev.Handled = true;
                    Point pt = ev.GetPosition(rowBorder);
                    bool insertBefore = pt.Y < rowBorder.ActualHeight * 0.5;
                    rowBorder.Background = dragHoverBg;
                    rowBorder.BorderBrush = dropAccentBrush;
                    rowBorder.BorderThickness = insertBefore ? new Thickness(1, 2.5, 1, 1) : new Thickness(1, 1, 1, 2.5);
                };
                rowBorder.DragLeave += delegate
                {
                    rowBorder.Background = defaultRowBg;
                    rowBorder.BorderBrush = defaultRowBorder;
                    rowBorder.BorderThickness = new Thickness(1);
                };
                rowBorder.Drop += delegate(object s, DragEventArgs ev)
                {
                    rowBorder.Background = defaultRowBg;
                    rowBorder.BorderBrush = defaultRowBorder;
                    rowBorder.BorderThickness = new Thickness(1);
                    if (!ev.Data.GetDataPresent(DockReorderDragFormat)) return;
                    ev.Handled = true;
                    int fromIdx = (int)ev.Data.GetData(DockReorderDragFormat);
                    Point pt = ev.GetPosition(rowBorder);
                    bool insertBefore = pt.Y < rowBorder.ActualHeight * 0.5;
                    int rawInsertIdx = insertBefore ? idx : (idx + 1);
                    if (ReorderDockItems(dock.Items, fromIdx, rawInsertIdx))
                    {
                        _engine.SaveConfig();
                        if (_onSyncBeauty != null) _onSyncBeauty();
                        RenderActiveTab();
                        SetStatus("已更新 Dock 图标排序");
                    }
                };

                var dp = new DockPanel();
                var actions = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
                if (idx > 0)
                {
                    var up = MakeTinyBtn("↑", delegate
                    {
                        var tmp = dock.Items[idx];
                        dock.Items[idx] = dock.Items[idx - 1];
                        dock.Items[idx - 1] = tmp;
                        _engine.SaveConfig();
                        if (_onSyncBeauty != null) _onSyncBeauty();
                        RenderActiveTab();
                    });
                    up.Margin = new Thickness(0, 0, 4, 0);
                    actions.Children.Add(up);
                }
                if (idx < dock.Items.Count - 1)
                {
                    var down = MakeTinyBtn("↓", delegate
                    {
                        var tmp = dock.Items[idx];
                        dock.Items[idx] = dock.Items[idx + 1];
                        dock.Items[idx + 1] = tmp;
                        _engine.SaveConfig();
                        if (_onSyncBeauty != null) _onSyncBeauty();
                        RenderActiveTab();
                    });
                    down.Margin = new Thickness(0, 0, 4, 0);
                    actions.Children.Add(down);
                }
                var del = MakeTinyBtn("✕", delegate
                {
                    var removed = dock.Items[idx];
                    dock.Items.RemoveAt(idx);
                    if (removed != null && removed.Kind == "sys")
                    {
                        if (string.Equals(removed.Target, "launchpad", StringComparison.OrdinalIgnoreCase))
                            dock.ShowLaunchpadButton = false;
                        else if (string.Equals(removed.Target, "control_center", StringComparison.OrdinalIgnoreCase))
                            dock.ShowControlCenterButton = false;
                    }
                    _engine.SaveConfig();
                    if (_onSyncBeauty != null) _onSyncBeauty();
                    RenderActiveTab();
                });
                del.Background = UiTheme.BrushHex("#7F1D1D");
                del.Foreground = UiTheme.BrushHex("#FECACA");
                actions.Children.Add(del);
                DockPanel.SetDock(actions, Dock.Right);
                dp.Children.Add(actions);

                string kindText = item.Kind == "sys" ? "系统指令" : (item.Kind == "separator" ? "分隔线" : "应用");
                string kindHex = item.Kind == "sys" ? "#38BDF8" : (item.Kind == "separator" ? "#64748B" : "#8B5CF6");
                var leftSp = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
                leftSp.Children.Add(new TextBlock
                {
                    Text = "⠿",
                    FontSize = 13,
                    Foreground = UiTheme.FgMuted(GlassMode),
                    Margin = new Thickness(0, 0, 8, 0),
                    VerticalAlignment = VerticalAlignment.Center
                });
                leftSp.Children.Add(new Border
                {
                    CornerRadius = new CornerRadius(5),
                    Background = UiTheme.BrushHex(kindHex, 38),
                    Padding = new Thickness(6, 1.5, 6, 1.5),
                    Margin = new Thickness(0, 0, 8, 0),
                    Child = new TextBlock { Text = kindText, FontSize = 10, FontWeight = FontWeights.SemiBold, Foreground = UiTheme.FgPrimary(GlassMode) }
                });
                leftSp.Children.Add(new TextBlock
                {
                    Text = item.Label ?? "(未命名)",
                    FontSize = 12.2,
                    FontWeight = FontWeights.SemiBold,
                    Foreground = UiTheme.FgPrimary(GlassMode),
                    Margin = new Thickness(0, 0, 8, 0),
                    VerticalAlignment = VerticalAlignment.Center
                });
                if (item.Kind == "app" && !string.IsNullOrEmpty(item.Target))
                {
                    leftSp.Children.Add(new TextBlock
                    {
                        Text = item.Target,
                        FontSize = 10.8,
                        Foreground = UiTheme.FgMuted(GlassMode),
                        TextTrimming = TextTrimming.CharacterEllipsis,
                        MaxWidth = 340,
                        VerticalAlignment = VerticalAlignment.Center
                    });
                }
                dp.Children.Add(leftSp);
                rowBorder.Child = dp;
                listBody.Children.Add(rowBorder);
            }

            // Card 2: Quick Pin from Desktop
            if (_engine.LatestSnapshot != null)
            {
                List<DesktopItem> desktopApps = _engine.LatestSnapshot.Items
                    .Where(delegate(DesktopItem it) { return !string.IsNullOrEmpty(it.FullPath) && !it.FullPath.StartsWith("shell::", StringComparison.OrdinalIgnoreCase) && (it.Kind == "shortcut" || it.Extension == ".exe"); })
                    .OrderBy(delegate(DesktopItem it) { return it.DisplayName; }, StringComparer.CurrentCultureIgnoreCase)
                    .ToList();

                if (desktopApps.Count > 0)
                {
                    StackPanel pinBody;
                    root.Children.Add(BuildSettingsSectionCard("从桌面一键固定 / 移除", "自动列出当前与公共桌面的常用软件，点一下即固定或取消固定", out pinBody));
                    var wrap = new WrapPanel();
                    foreach (DesktopItem app in desktopApps)
                    {
                        DesktopItem capItem = app;
                        int found = dock.Items.FindIndex(delegate(DockItemConfig x)
                        {
                            return x.Kind == "app" && !string.IsNullOrEmpty(x.Target) &&
                                (x.Target.Equals(capItem.FullPath, StringComparison.OrdinalIgnoreCase) ||
                                 (!string.IsNullOrEmpty(capItem.ShortcutTarget) && x.Target.Equals(capItem.ShortcutTarget, StringComparison.OrdinalIgnoreCase)));
                        });
                        bool pinned = found >= 0;
                        string shortName = capItem.DisplayName.Length > 14 ? (capItem.DisplayName.Substring(0, 13) + "…") : capItem.DisplayName;
                        var btn = MakeActionBtn((pinned ? "✓ " : "+ ") + shortName, pinned ? "#059669" : "#1E293B", "#FFFFFF", delegate
                        {
                            if (pinned)
                            {
                                int rmIdx = dock.Items.FindIndex(delegate(DockItemConfig x)
                                {
                                    return x.Kind == "app" && !string.IsNullOrEmpty(x.Target) &&
                                        (x.Target.Equals(capItem.FullPath, StringComparison.OrdinalIgnoreCase) ||
                                         (!string.IsNullOrEmpty(capItem.ShortcutTarget) && x.Target.Equals(capItem.ShortcutTarget, StringComparison.OrdinalIgnoreCase)));
                                });
                                if (rmIdx >= 0) dock.Items.RemoveAt(rmIdx);
                                SetStatus("已从 Dock 移除「" + capItem.DisplayName + "」");
                            }
                            else
                            {
                                int insertIdx = dock.Items.Count;
                                for (int k = dock.Items.Count - 1; k >= 0; k--)
                                {
                                    if (dock.Items[k].Kind == "sys" && (dock.Items[k].Target == "power" || dock.Items[k].Target == "deskpilot"))
                                        insertIdx = k;
                                    else break;
                                }
                                dock.Items.Insert(insertIdx, new DockItemConfig
                                {
                                    Id = Guid.NewGuid().ToString("N").Substring(0, 8),
                                    Kind = "app",
                                    Target = capItem.FullPath,
                                    Label = capItem.DisplayName
                                });
                                SetStatus("已固定「" + capItem.DisplayName + "」到 Dock 快捷栏");
                            }
                            _engine.SaveConfig();
                            if (_onSyncBeauty != null) _onSyncBeauty();
                            RenderActiveTab();
                        });
                        btn.Margin = new Thickness(0, 0, 6, 6);
                        btn.ToolTip = capItem.FullPath;
                        wrap.Children.Add(btn);
                    }
                    pinBody.Children.Add(wrap);
                }
            }

            // Card 3: Native Windows System Commands & DeskPilot Dock Built-in Panels
            StackPanel sysBody;
            root.Children.Add(BuildSettingsSectionCard("Windows 原生系统指令库", "点击一键开启或关闭 Dock 快捷功能（支持启动台、音乐/蓝牙/Wi-Fi 控制中心与系统指令）", out sysBody));
            var sysCommands = new[]
            {
                Tuple.Create("launchpad", "桌面启动台", "打开全屏应用启动台，快速检索与启动电脑内所有软件"),
                Tuple.Create("control_center", "控制中心", "快速管理音乐播放、蓝牙、Wi-Fi、系统音量与屏幕亮度"),
                Tuple.Create("showdesktop", "显示/还原桌面", "一键最小化全部窗口并回到桌面（Win+D）"),
                Tuple.Create("toggleicons", "显隐桌面图标", "一键隐藏或显示桌面全部图标与分区框"),
                Tuple.Create("start", "开始菜单", "呼出 Windows 开始菜单（Win）"),
                Tuple.Create("taskview", "任务视图", "切换多桌面与已打开窗口（Win+Tab）"),
                Tuple.Create("recycle", "回收站", "打开回收站（右键图标可一键清空）"),
                Tuple.Create("thispc", "此电脑", "打开文件资源管理器与磁盘列表"),
                Tuple.Create("screenshot", "系统截图", "呼出 Windows 原生区域截图工具（Win+Shift+S）"),
                Tuple.Create("settings", "系统设置", "打开 Windows 系统设置面板"),
                Tuple.Create("taskmgr", "任务管理器", "打开任务管理器查看 CPU/内存占用"),
                Tuple.Create("run", "运行窗口", "呼出 Windows 运行指令框（Win+R）"),
                Tuple.Create("clipboard", "剪贴板历史", "呼出 Windows 多条剪贴板记录（Win+V）"),
                Tuple.Create("lock", "一键锁屏", "立即锁定 Windows 屏幕"),
                Tuple.Create("power", "电源菜单", "弹出锁屏 / 睡眠 / 重启 / 关机菜单"),
                Tuple.Create("deskpilot", "DeskPilot 设置", "快速打开本桌面整理与美化控制台")
            };
            var sysWrap = new WrapPanel();
            foreach (var cmd in sysCommands)
            {
                string target = cmd.Item1;
                string label = cmd.Item2;
                string tip = cmd.Item3;
                bool exists = dock.Items.Any(delegate(DockItemConfig x) { return x.Kind == "sys" && string.Equals(x.Target, target, StringComparison.OrdinalIgnoreCase); })
                    || (target == "launchpad" && dock.ShowLaunchpadButton)
                    || (target == "control_center" && dock.ShowControlCenterButton);
                var btn = MakeActionBtn((exists ? "✓ " : "+ ") + label, exists ? "#0F766E" : "#1E293B", "#FFFFFF", delegate
                {
                    bool nowOn;
                    if (ToggleDockSystemCommand(dock, target, label, out nowOn))
                    {
                        _engine.SaveConfig();
                        if (_onSyncBeauty != null) _onSyncBeauty();
                        RenderActiveTab();
                        SetStatus(nowOn ? ("已在 Dock 开启：" + label) : ("已从 Dock 移除：" + label));
                    }
                });
                btn.Margin = new Thickness(0, 0, 6, 6);
                btn.ToolTip = tip;
                sysWrap.Children.Add(btn);
            }
            sysBody.Children.Add(sysWrap);
        }
    }
}
