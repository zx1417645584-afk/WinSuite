using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Shapes;


namespace DeskPilot
{
    public partial class MainWindow
    {
        // =========================================================================
        // FOCUSED SINGLE-MODULE SETTINGS SECTIONS
        // =========================================================================

        private UIElement BuildSettingsGlobalSkinSection()
        {
            var cfg = _engine.Config;
            if (cfg.Widgets == null) cfg.Widgets = new DesktopWidgetsConfig();
            var wg = cfg.Widgets;
            string curSkin = DeskPilotConfig.NormalizeGlobalSkin(cfg.GlobalSkin);
            var root = new StackPanel();

            var resampleHeroBtn = MakeActionBtn("重新采样实时壁纸折射", "#1E293B", "#E2E8F0", delegate
            {
                if (Program.IsConsoleHostMode || ConsoleHostIpc.IsConnected)
                {
                    Program.RequestHostRefreshGlass();
                }
                else
                {
                    Program.RefreshAllLiquidGlassNow();
                    _onSyncZoneFrames?.Invoke();
                }
                SetStatus("已后台重新采样实时壁纸并刷新全站液态玻璃折射");
            });

            root.Children.Add(BuildSettingsHero(
                "全局风格",
                "全局风格与皮肤",
                string.Format("当前全局皮肤：{0} · 一键原子同步分区框、桌面组件、Dock、顶部条、灵动岛、轮盘、剪贴板与全局秒搜；各模块仍可在下方对应栏目独立微调", DescribeMaterialName(curSkin)),
                "M 8,1.2 L 10.1,5.6 L 14.8,6.3 L 11.4,9.6 L 12.2,14.3 L 8,12.1 L 3.8,14.3 L 4.6,9.6 L 1.2,6.3 L 5.9,5.6 Z",
                "#38BDF8",
                null,
                null,
                new UIElement[] { resampleHeroBtn }));

            // Card 1: Global Optical Skin Grid (6 core skins aligned with Rust GlassSkin)
            StackPanel skinBody;
            root.Children.Add(BuildSettingsSectionCard(
                "全站光学玻璃皮肤",
                "单次原子切换全站视觉质感，绝不重置任何分区、小组件、Dock 或顶部条的位置与尺寸",
                out skinBody));

            var skinGrid = new System.Windows.Controls.Primitives.UniformGrid
            {
                Columns = 3,
                Margin = new Thickness(-6, 4, -6, 6)
            };
            skinGrid.Children.Add(BuildGlobalSkinCard(
                "aurora", "极光冰晶", "彩虹棱镜边 + 通透折射",
                "#06B6D4", "#8B5CF6", "#A5F3FC", curSkin == "aurora"));
            skinGrid.Children.Add(BuildGlobalSkinCard(
                "liquid", "液态玻璃", "经典高折射光学玻璃",
                "#2563EB", "#60A5FA", "#BFDBFE", curSkin == "liquid"));
            skinGrid.Children.Add(BuildGlobalSkinCard(
                "crystal", "清透水晶", "极致轻盈通透",
                "#94A3B8", "#E2E8F0", "#FFFFFF", curSkin == "crystal"));
            skinGrid.Children.Add(BuildGlobalSkinCard(
                "obsidian", "黑曜石", "深邃暗调高对比",
                "#0F172A", "#334155", "#64748B", curSkin == "obsidian"));
            skinGrid.Children.Add(BuildGlobalSkinCard(
                "frosted", "柔雾磨砂", "高档光学磨砂",
                "#475569", "#CBD5E1", "#F1F5F9", curSkin == "frosted"));
            skinGrid.Children.Add(BuildGlobalSkinCard(
                "minimal", "极简轻框", "极细边框低干扰",
                "#334155", "#64748B", "#CBD5E1", curSkin == "minimal"));
            skinBody.Children.Add(skinGrid);

            var fineTuneHint = new Border
            {
                CornerRadius = new CornerRadius(10),
                Background = UiTheme.InnerCardBg(GlassMode),
                BorderBrush = UiTheme.DividerBrush(GlassMode),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(12, 8, 12, 8),
                Margin = new Thickness(0, 4, 0, 0),
                Child = new TextBlock
                {
                    Text = "提示：切换全局皮肤后，各模块（原生任务栏、Dock、顶部条、灵动岛、分区框、轮盘、小组件、剪贴板历史、全局秒搜）仍可在左侧对应栏目中独立微调专属风格与细节参数。",
                    FontSize = 11.4,
                    Foreground = UiTheme.FgSecondary(GlassMode),
                    TextWrapping = TextWrapping.Wrap
                }
            };
            skinBody.Children.Add(fineTuneHint);

            // Card 2: Optical Refraction & Backdrop Quality
            StackPanel refBody;
            root.Children.Add(BuildSettingsSectionCard(
                "光学折射与采样画质",
                "联动全局壁纸折射引擎与采集分辨率预算，平衡通透画质与显存占用",
                out refBody));

            AddSettingToggleRow(
                refBody,
                "真实壁纸边缘折射与悬浮投影",
                "基于斯涅尔定律后台异步计算，点击零卡顿，静息 0% GPU 占用",
                wg.EnableWallpaperRefraction,
                delegate(bool on)
                {
                    wg.EnableWallpaperRefraction = on;
                    if (Program.IsConsoleHostMode || ConsoleHostIpc.IsConnected)
                    {
                        _engine.SaveConfig();
                        TriggerBeautyAndWidgetSync();
                        Program.RequestHostRefreshGlass();
                    }
                    else
                    {
                        _engine.SaveConfigAsync();
                        if (on) Program.RefreshAllLiquidGlassNow();
                        TriggerBeautyAndWidgetSync();
                    }
                    SetStatus(on ? "已开启真实壁纸边缘折射与悬浮投影" : "已关闭真实壁纸边缘折射");
                },
                true);

            string curBackdropQuality = DeskPilotConfig.NormalizeGlassBackdropQuality(cfg.GlassBackdropQuality);
            var qualityBox = new StackPanel { Margin = new Thickness(0, 7, 0, 10) };
            qualityBox.Children.Add(new TextBlock
            {
                Text = "光学折射采集画质",
                FontSize = 12.8,
                FontWeight = FontWeights.Medium,
                Foreground = UiTheme.FgPrimary(GlassMode)
            });
            qualityBox.Children.Add(new TextBlock
            {
                Text = "省内存适合磨砂皮肤或低显存设备；均衡兼顾边缘折射清晰度与内存；超清折射适合 2K/4K 屏配合清透皮肤",
                FontSize = 11.2,
                Foreground = UiTheme.FgSecondary(GlassMode),
                TextWrapping = TextWrapping.Wrap,
                Margin = new Thickness(0, 2, 0, 8)
            });
            qualityBox.Children.Add(BuildSegmentedControl(
                new[]
                {
                    Tuple.Create("performance", "省内存 (640×360)"),
                    Tuple.Create("balanced", "均衡 (1280×720，推荐)"),
                    Tuple.Create("ultra", "超清折射 (1920×1080)")
                },
                curBackdropQuality,
                delegate(string id)
                {
                    ApplyGlassBackdropQuality(id);
                }));
            refBody.Children.Add(qualityBox);

            var refActionRow = new WrapPanel { Margin = new Thickness(0, 2, 0, 0) };
            refActionRow.Children.Add(MakeActionBtn("重新采样实时壁纸折射", "#0284C7", "#FFFFFF", delegate
            {
                if (Program.IsConsoleHostMode || ConsoleHostIpc.IsConnected)
                {
                    Program.RequestHostRefreshGlass();
                }
                else
                {
                    Program.RefreshAllLiquidGlassNow();
                    _onSyncZoneFrames?.Invoke();
                }
                SetStatus("已后台重新采样实时壁纸并刷新全站液态玻璃折射");
            }));
            refBody.Children.Add(refActionRow);

            return root;
        }

        private Border BuildGlobalSkinCard(
            string skinId,
            string title,
            string desc,
            string swatchHex1,
            string swatchHex2,
            string rimHex,
            bool active)
        {
            bool day = UiTheme.IsDay(GlassMode);
            Brush restBg = active
                ? (day ? UiTheme.BrushHex("#EBF4FF") : UiTheme.BrushHex("#5B7BEA", 34))
                : UiTheme.InnerCardBg(GlassMode);
            Brush hoverBg = active
                ? restBg
                : (day ? UiTheme.BrushHex("#F1F5F9") : UiTheme.BrushHex("#FFFFFF", 16));

            var card = new Border
            {
                CornerRadius = new CornerRadius(14),
                Background = restBg,
                BorderBrush = active ? UiTheme.AccentSolid(GlassMode) : UiTheme.DividerBrush(GlassMode),
                BorderThickness = new Thickness(active ? 1.8 : 1),
                Padding = new Thickness(12),
                Margin = new Thickness(6),
                Cursor = Cursors.Hand
            };

            var sp = new StackPanel();

            // Optical glass preview swatch with specular highlight strip
            var grad = new LinearGradientBrush { StartPoint = new Point(0, 0), EndPoint = new Point(1, 1) };
            grad.GradientStops.Add(new GradientStop(UiTheme.ParseHex(swatchHex1), 0.0));
            grad.GradientStops.Add(new GradientStop(UiTheme.ParseHex(swatchHex2), 1.0));
            grad.Freeze();

            var preview = new Border
            {
                Height = 56,
                CornerRadius = new CornerRadius(9),
                Background = grad,
                BorderBrush = UiTheme.BrushHex(rimHex, 150),
                BorderThickness = new Thickness(1.2),
                Padding = new Thickness(8, 7, 8, 7),
                Margin = new Thickness(0, 0, 0, 10),
                Tag = "KeepOverWallpaper"
            };
            var prevStack = new StackPanel { VerticalAlignment = VerticalAlignment.Stretch };
            prevStack.Children.Add(new Border
            {
                Height = 3,
                CornerRadius = new CornerRadius(1.5),
                Background = UiTheme.BrushHex(rimHex, 210),
                Margin = new Thickness(0, 0, 26, 12)
            });
            var prevDock = new DockPanel();
            var prevPill = new Border
            {
                Width = 22,
                Height = 8,
                CornerRadius = new CornerRadius(4),
                Background = UiTheme.BrushHex("#FFFFFF", 130),
                VerticalAlignment = VerticalAlignment.Center
            };
            DockPanel.SetDock(prevPill, Dock.Right);
            prevDock.Children.Add(prevPill);
            prevDock.Children.Add(new Border
            {
                Height = 7,
                Width = 46,
                CornerRadius = new CornerRadius(3.5),
                Background = UiTheme.BrushHex("#FFFFFF", 95),
                HorizontalAlignment = HorizontalAlignment.Left,
                VerticalAlignment = VerticalAlignment.Center
            });
            prevStack.Children.Add(prevDock);
            preview.Child = prevStack;
            sp.Children.Add(preview);

            var titleRow = new DockPanel();
            if (active)
            {
                var tag = new Border
                {
                    CornerRadius = new CornerRadius(6),
                    Background = UiTheme.AccentSolid(GlassMode),
                    Padding = new Thickness(6, 1.5, 6, 1.5),
                    Tag = "ColoredButton",
                    Child = new TextBlock
                    {
                        Text = "当前使用",
                        FontSize = 10,
                        FontWeight = FontWeights.SemiBold,
                        Foreground = Brushes.White
                    }
                };
                DockPanel.SetDock(tag, Dock.Right);
                titleRow.Children.Add(tag);
            }
            titleRow.Children.Add(new TextBlock
            {
                Text = title,
                FontSize = 13.5,
                FontWeight = FontWeights.SemiBold,
                Foreground = UiTheme.FgPrimary(GlassMode),
                VerticalAlignment = VerticalAlignment.Center
            });
            sp.Children.Add(titleRow);

            sp.Children.Add(new TextBlock
            {
                Text = desc,
                FontSize = 11.2,
                Foreground = UiTheme.FgSecondary(GlassMode),
                TextWrapping = TextWrapping.Wrap,
                Margin = new Thickness(0, 4, 0, 0)
            });

            card.Child = sp;
            card.MouseEnter += delegate { if (!active) card.Background = hoverBg; };
            card.MouseLeave += delegate { if (!active) card.Background = restBg; };
            string capturedSkinId = skinId;
            card.MouseLeftButtonUp += delegate
            {
                ApplyGlobalGlassSkin(capturedSkinId, syncAll: true);
            };
            return card;
        }

        private UIElement BuildSettingsIslandSection()
        {
            var island = _engine.Config.DynamicIsland;
            var root = new StackPanel();
            root.Children.Add(BuildSettingsHero(
                "桌面栏与悬浮岛",
                "顶部灵动岛",
                "位于屏幕顶部的可展开超级控制台，聚合音乐播放、实时天气、月历、待办、大时钟与性能三环",
                "M 4,4.5 L 12,4.5 A 3,3 0 0 1 12,10.5 L 4,10.5 A 3,3 0 0 1 4,4.5 Z M 10.5,7.5 A 1.1,1.1 0 1 0 12.7,7.5 A 1.1,1.1 0 1 0 10.5,7.5 Z",
                "#A855F7",
                island.Enabled,
                delegate(bool on)
                {
                    island.Enabled = on;
                    _engine.SaveConfigAsync();
                    TriggerBeautyAndWidgetSync();
                    RenderActiveTab();
                    SetStatus(on ? "已开启顶部灵动岛（点击顶部胶囊可展开完整仪表台）" : "已关闭顶部灵动岛");
                }));

            StackPanel skinBody;
            root.Children.Add(BuildSettingsSectionCard("光学外观皮肤", "选择顶部灵动岛的玻璃质感与色彩风格", out skinBody));
            string curSkin = LiquidGlassChrome.NormalizeSkin(string.IsNullOrEmpty(island.Skin) ? "obsidian" : island.Skin);
            var islSkins = new[]
            {
                Tuple.Create("obsidian", "深空黑曜", "#181B24", "#2F3545"),
                Tuple.Create("liquid", "真·液态玻璃", "#3B82F6", "#A5B4FC"),
                Tuple.Create("aurora", "极光冰晶", "#06B6D4", "#8B5CF6"),
                Tuple.Create("crystal", "纯透水晶", "#CBD5E1", "#E2E8F0")
            };
            skinBody.Children.Add(BuildSkinChoiceCards(islSkins, curSkin, delegate(string id)
            {
                island.Skin = id;
                if (!Program.IsConsoleHostMode && !ConsoleHostIpc.IsConnected) _engine.SaveConfigAsync();
                TriggerBeautyAndWidgetSync();
                RenderActiveTab();
                SetStatus("顶部灵动岛皮肤已切换为：" + DescribeMaterialName(id));
            }));

            return root;
        }

        private UIElement BuildSettingsZonesSection()
        {
            var org = _engine.Config.Organizer;
            var root = new StackPanel();
            root.Children.Add(BuildSettingsHero(
                "桌面空间与交互",
                "分区边框与收纳盒",
                "控制桌面原生分区边框的显示与光学皮肤，以及桌面图标收纳盒开关与位置重置",
                "M 2,2 L 7,2 L 7,7 L 2,7 Z M 9,2 L 14,2 L 14,7 L 9,7 Z M 2,9 L 7,9 L 7,14 L 2,14 Z M 9,9 L 14,9 L 14,14 L 9,14 Z",
                "#14B8A6",
                _engine.Config.ShowDesktopZoneFrames,
                delegate(bool on)
                {
                    _engine.Config.ShowDesktopZoneFrames = on;
                    _engine.SaveConfigAsync();
                    if (_onSyncZoneFrames != null) _onSyncZoneFrames();
                    if (_onRefreshTray != null) _onRefreshTray();
                    RenderActiveTab();
                    SetStatus(on ? "已显示桌面分区边框" : "已隐藏桌面分区边框");
                }));

            StackPanel zBody;
            root.Children.Add(BuildSettingsSectionCard("桌面分区边框皮肤", "内腔 100% 透出 Windows 原生桌面图标，支持丝滑拖动与弹性吸附", out zBody));
            string curStyle = string.IsNullOrEmpty(_engine.Config.ZoneFrameStyle) ? "liquid" : _engine.Config.ZoneFrameStyle.Trim().ToLowerInvariant();
            if (curStyle != "aurora" && curStyle != "obsidian" && curStyle != "crystal" && curStyle != "minimal") curStyle = "liquid";
            var zSkins = new[]
            {
                Tuple.Create("liquid", "真·液态玻璃", "#3B82F6", "#93C5FD"),
                Tuple.Create("aurora", "极光冰晶", "#06B6D4", "#8B5CF6"),
                Tuple.Create("obsidian", "深空黑曜细框", "#1E222D", "#3F4658"),
                Tuple.Create("crystal", "纯透水晶", "#CBD5E1", "#E2E8F0"),
                Tuple.Create("minimal", "纯标题隐框", "#475569", "#94A3B8")
            };
            zBody.Children.Add(BuildSkinChoiceCards(zSkins, curStyle, delegate(string key)
            {
                _engine.Config.ZoneFrameStyle = key;
                _engine.Config.ShowDesktopZoneFrames = true;
                if (!Program.IsConsoleHostMode && !ConsoleHostIpc.IsConnected) _engine.SaveConfigAsync();
                WallpaperRefractionSampler.ClearCache();
                if (_onSyncZoneFrames != null) _onSyncZoneFrames();
                RenderActiveTab();
                SetStatus("桌面分区边框皮肤已切换");
            }));

            StackPanel orgBody;
            root.Children.Add(BuildSettingsSectionCard("桌面图标收纳盒", "联动桌面分区子页筛选与总区域汇总，桌面更整洁", out orgBody));
            AddSettingToggleRow(
                orgBody,
                "启用桌面图标收纳盒",
                "在桌面悬浮展示分区应用与文件汇总面板",
                org.Enabled,
                delegate(bool on)
                {
                    org.Enabled = on;
                    _engine.SaveConfigAsync();
                    TriggerBeautyAndWidgetSync();
                    RenderActiveTab();
                    SetStatus(on ? "已开启桌面图标收纳盒" : "已关闭桌面图标收纳盒");
                },
                true);

            var orgActionRow = new StackPanel { Orientation = Orientation.Horizontal, Margin = new Thickness(0, 8, 0, 0) };
            orgActionRow.Children.Add(MakeActionBtn("重置收纳盒到右上角默认位置", "#1E293B", "#E2E8F0", delegate
            {
                org.PosX = -1;
                org.PosY = -1;
                _engine.SaveConfigAsync();
                TriggerBeautyAndWidgetSync();
                SetStatus("桌面图标收纳盒已重置到右上角默认位置");
            }));
            orgBody.Children.Add(orgActionRow);

            return root;
        }

        private UIElement BuildSettingsQuickHideSection()
        {
            var qh = _engine.Config.QuickHide;
            var root = new StackPanel();
            root.Children.Add(BuildSettingsHero(
                "桌面空间与交互",
                "桌面图标隐藏",
                "双击桌面空白处或桌面空闲后自动隐藏图标与分区框，纯净欣赏动态壁纸（退出或崩溃 100% 自动还原）",
                "M 1.5,8 Q 8,2.5 14.5,8 Q 8,13.5 1.5,8 Z M 6.2,8 A 1.8,1.8 0 1 0 9.8,8 A 1.8,1.8 0 1 0 6.2,8 Z",
                "#F59E0B",
                qh.Enabled,
                delegate(bool on)
                {
                    qh.Enabled = on;
                    _engine.SaveConfigAsync();
                    TriggerBeautyAndWidgetSync();
                    RenderActiveTab();
                    SetStatus(on ? "已启用桌面图标智能隐藏" : "已关闭桌面图标智能隐藏并恢复显示");
                }));

            StackPanel body;
            root.Children.Add(BuildSettingsSectionCard("触发方式与空闲时间", "全屏应用与游戏场景会自动豁免，绝不打扰正常操作", out body));
            AddSettingToggleRow(
                body,
                "双击桌面空白处切换显隐",
                "在桌面空白区域快速双击即可隐藏或唤出全部图标与分区框",
                qh.DoubleClickDesktopToToggle,
                delegate(bool on)
                {
                    qh.DoubleClickDesktopToToggle = on;
                    _engine.SaveConfigAsync();
                    TriggerBeautyAndWidgetSync();
                },
                true,
                !qh.Enabled);

            AddSettingToggleRow(
                body,
                "桌面空闲后自动隐藏图标",
                "键鼠无操作超过设定时长后自动隐去桌面图标，移动鼠标即刻恢复",
                qh.AutoHideIdleEnabled,
                delegate(bool on)
                {
                    qh.AutoHideIdleEnabled = on;
                    _engine.SaveConfigAsync();
                    TriggerBeautyAndWidgetSync();
                    RenderActiveTab();
                },
                qh.AutoHideIdleEnabled,
                !qh.Enabled);

            if (qh.AutoHideIdleEnabled)
            {
                AddCompactSlider(
                    body,
                    "空闲等待时长",
                    5, 60, 1, Math.Max(5, qh.AutoHideDelaySeconds),
                    delegate(double v) { return ((int)Math.Round(v)) + " 秒"; },
                    delegate(double v) { qh.AutoHideDelaySeconds = (int)Math.Round(v); },
                    delegate { _engine.SaveConfigAsync(); TriggerBeautyAndWidgetSync(); },
                    !qh.Enabled);
            }

            return root;
        }

        private UIElement BuildSettingsRadialSection()
        {
            var rm = _engine.Config.RadialMenu;
            var root = new StackPanel();
            var testBtn = MakeActionBtn("立即唤出测试", "#0284C7", "#FFFFFF", delegate { Program.TriggerRadialMenuViaHostOrLocal(); });
            testBtn.Margin = new Thickness(0, 0, 6, 0);

            root.Children.Add(BuildSettingsHero(
                "桌面空间与交互",
                "液态快捷轮盘",
                "在鼠标当前位置瞬间呼出真·液态玻璃 6 扇区快捷操作环，直达截屏翻译与桌面排布",
                "M 8,1.5 A 6.5,6.5 0 1 0 8,14.5 A 6.5,6.5 0 1 0 8,1.5 Z M 8,5.5 A 2.5,2.5 0 1 0 8,10.5 A 2.5,2.5 0 1 0 8,5.5 Z",
                "#EC4899",
                rm.Enabled,
                delegate(bool on)
                {
                    rm.Enabled = on;
                    if (Program.IsConsoleHostMode || ConsoleHostIpc.IsConnected) _engine.SaveConfig();
                    else _engine.SaveConfigAsync();
                    TriggerBeautyAndWidgetSync();
                    ScheduleHostHotkeyStatusRefresh();
                    RenderActiveTab();
                    SetStatus(on ? ("已启用液态轮盘（快捷键 " + (rm.Hotkey ?? "Alt+W") + "）") : "已关闭液态轮盘");
                },
                new UIElement[] { testBtn }));

            StackPanel hkBody;
            root.Children.Add(BuildSettingsSectionCard("呼出快捷键", "选择全局响应的组合键，若与其他软件冲突可随时切换", out hkBody));
            var hkRow = new DockPanel { Margin = new Thickness(0, 2, 0, 8) };
            hkRow.Children.Add(new TextBlock
            {
                Text = "呼出热键",
                FontSize = 12.5,
                FontWeight = FontWeights.Medium,
                Foreground = UiTheme.FgPrimary(GlassMode),
                Width = 94,
                VerticalAlignment = VerticalAlignment.Center
            });
            var hkBox = new ComboBox { Width = 176, Height = 32, FontSize = 12.5, HorizontalAlignment = HorizontalAlignment.Left };
            string[] choices = new[] { "Alt+W", "Alt+E", "Alt+X", "Ctrl+Shift+Space", "F3", "Alt+Space" };
            int selIdx = 0;
            for (int i = 0; i < choices.Length; i++)
            {
                hkBox.Items.Add(choices[i]);
                if (string.Equals(rm.Hotkey ?? "Alt+W", choices[i], StringComparison.OrdinalIgnoreCase)) selIdx = i;
            }
            hkBox.SelectedIndex = selIdx;
            hkBox.SelectionChanged += delegate
            {
                if (hkBox.SelectedItem == null) return;
                rm.Hotkey = hkBox.SelectedItem.ToString();
                if (Program.IsConsoleHostMode || ConsoleHostIpc.IsConnected) _engine.SaveConfig();
                else _engine.SaveConfigAsync();
                TriggerBeautyAndWidgetSync();
                ScheduleHostHotkeyStatusRefresh();
                RenderActiveTab();
            };
            hkRow.Children.Add(hkBox);
            hkBody.Children.Add(hkRow);

            var statusNotice = new Border
            {
                CornerRadius = new CornerRadius(8),
                Background = UiTheme.InnerCardBg(GlassMode),
                Padding = new Thickness(10, 7, 10, 7),
                Child = new TextBlock
                {
                    Text = !rm.Enabled
                        ? "当前未开启：打开上方主开关即可全局生效"
                        : (Program.IsRadialHotkeyRegistered
                            ? ("已注册生效：随时按下 " + (rm.Hotkey ?? "Alt+W") + " 呼出轮盘")
                            : ("提示：" + (string.IsNullOrEmpty(Program.RadialHotkeyError) ? "当前热键可能被系统占用，建议切换 Alt+W" : Program.RadialHotkeyError))),
                    FontSize = 11.5,
                    Foreground = (rm.Enabled && Program.IsRadialHotkeyRegistered) ? UiTheme.FgSuccess(GlassMode) : UiTheme.FgSecondary(GlassMode)
                }
            };
            hkBody.Children.Add(statusNotice);

            StackPanel skinBody;
            root.Children.Add(BuildSettingsSectionCard("轮盘光学皮肤", "独立定制液态快捷轮盘的玻璃质感", out skinBody));
            string curRmSkin = LiquidGlassChrome.NormalizeSkin(rm.MaterialStyle);
            var rmSkins = new[]
            {
                Tuple.Create("liquid", "真·液态玻璃", "#3B82F6", "#A5B4FC"),
                Tuple.Create("aurora", "极光冰晶", "#06B6D4", "#8B5CF6"),
                Tuple.Create("obsidian", "深空黑曜", "#181B24", "#2F3545"),
                Tuple.Create("crystal", "纯透水晶", "#CBD5E1", "#E2E8F0")
            };
            skinBody.Children.Add(BuildSkinChoiceCards(rmSkins, curRmSkin, delegate(string id)
            {
                rm.MaterialStyle = id;
                if (!Program.IsConsoleHostMode && !ConsoleHostIpc.IsConnected) _engine.SaveConfigAsync();
                TriggerBeautyAndWidgetSync();
                RenderActiveTab();
                SetStatus("液态轮盘皮肤已切换为：" + DescribeMaterialName(id));
            }));

            return root;
        }

        private UIElement BuildSettingsWidgetsSection()
        {
            var wg = _engine.Config.Widgets;
            var root = new StackPanel();
            int enabledCount = CountEnabledWidgets(wg, _engine.Config.Organizer);

            var goStudioBtn = MakeActionBtn("✨ 一句话出工具 →", "#7C3AED", "#FFFFFF", delegate
            {
                OpenAiToolGenerator(null);
            });
            goStudioBtn.Margin = new Thickness(0, 0, 6, 0);

            var goCatalogBtn = MakeActionBtn("管理 12 款组件开关 →", "#0284C7", "#FFFFFF", delegate
            {
                _beautySubPage = "widgets";
                NavigateToTabAsync(4);
            });
            root.Children.Add(BuildSettingsHero(
                "组件与视觉",
                "桌面组件与材质",
                string.Format("当前已开启 {0} 个桌面组件 · 在此统一配置全站光学材质、真实壁纸折射与组件个性数据", enabledCount),
                "M 8,1.5 L 14.5,5 L 8,8.5 L 1.5,5 Z M 1.5,8.2 L 8,11.7 L 14.5,8.2 M 1.5,11.2 L 8,14.7 L 14.5,11.2",
                "#8B5CF6",
                null,
                null,
                new UIElement[] { goStudioBtn, goCatalogBtn }));

            // Card 1: Global Optical Skin & Refraction
            StackPanel matBody;
            root.Children.Add(BuildSettingsSectionCard("全站光学皮肤与壁纸折射", "统一控制 12 款桌面组件、收纳盒、启动台与控制中心的玻璃质感", out matBody));
            string curSkin = LiquidGlassChrome.NormalizeSkin(wg.MaterialStyle);
            var matSkins = new[]
            {
                Tuple.Create("liquid", "真·液态玻璃", "#3B82F6", "#A5B4FC"),
                Tuple.Create("aurora", "极光冰晶", "#06B6D4", "#8B5CF6"),
                Tuple.Create("obsidian", "深空黑曜", "#181B24", "#2F3545"),
                Tuple.Create("crystal", "纯透水晶", "#CBD5E1", "#E2E8F0")
            };
            matBody.Children.Add(BuildSkinChoiceCards(matSkins, curSkin, delegate(string id)
            {
                ApplyGlobalGlassSkin(id, false);
            }));

            AddSettingToggleRow(
                matBody,
                "真实壁纸边缘折射与悬浮投影",
                "基于斯涅尔定律后台异步计算，点击零卡顿，静息 0% GPU 占用",
                wg.EnableWallpaperRefraction,
                delegate(bool on)
                {
                    wg.EnableWallpaperRefraction = on;
                    if (Program.IsConsoleHostMode || ConsoleHostIpc.IsConnected)
                    {
                        TriggerBeautyAndWidgetSync();
                    }
                    else
                    {
                        _engine.SaveConfigAsync();
                        if (on) Program.RefreshAllLiquidGlassNow();
                        TriggerBeautyAndWidgetSync();
                    }
                },
                true);

            string curBackdropQuality = DeskPilotConfig.NormalizeGlassBackdropQuality(_engine.Config.GlassBackdropQuality);
            var backdropBox = new StackPanel { Margin = new Thickness(0, 7, 0, 9) };
            backdropBox.Children.Add(new TextBlock
            {
                Text = "玻璃折射采集画质",
                FontSize = 12.8,
                FontWeight = FontWeights.Medium,
                Foreground = UiTheme.FgPrimary(GlassMode)
            });
            backdropBox.Children.Add(new TextBlock
            {
                Text = "省内存适合磨砂皮肤或低显存设备；均衡兼顾边缘折射清晰度与内存；超清折射适合 2K/4K 屏配合清透皮肤",
                FontSize = 11.2,
                Foreground = UiTheme.FgSecondary(GlassMode),
                TextWrapping = TextWrapping.Wrap,
                Margin = new Thickness(0, 2, 0, 8)
            });
            backdropBox.Children.Add(BuildSegmentedControl(
                new[]
                {
                    Tuple.Create("performance", "省内存 (640×360)"),
                    Tuple.Create("balanced", "均衡 (1280×720，推荐)"),
                    Tuple.Create("ultra", "超清折射 (1920×1080)")
                },
                curBackdropQuality,
                delegate(string id)
                {
                    ApplyGlassBackdropQuality(id);
                }));
            matBody.Children.Add(backdropBox);
            matBody.Children.Add(new Border
            {
                Height = 1,
                Background = UiTheme.DividerBrush(GlassMode),
                Margin = new Thickness(0, 2, 0, 2)
            });

            var matActions = new WrapPanel { Margin = new Thickness(0, 8, 0, 0) };
            matActions.Children.Add(MakeActionBtn("全站含 Dock / 顶部条 / 分区框同步当前皮肤", "#0284C7", "#FFFFFF", delegate
            {
                ApplyGlobalGlassSkin(curSkin, true);
            }));
            matActions.Children.Add(MakeActionBtn("重新采样实时壁纸折射", "#1E293B", "#E2E8F0", delegate
            {
                if (Program.IsConsoleHostMode || ConsoleHostIpc.IsConnected)
                {
                    Program.RequestHostRefreshGlass();
                }
                else
                {
                    Program.RefreshAllLiquidGlassNow();
                    if (_onSyncZoneFrames != null) _onSyncZoneFrames();
                }
                SetStatus("已后台重新采样实时壁纸并刷新全站液态玻璃折射");
            }));
            matBody.Children.Add(matActions);

            // Card 1B: Spatial 3D Fold & Optical Prismatic Rim
            var cfg = _engine.Config;
            bool foldEnabled = cfg.SpatialFoldEnabled;
            string curFoldMode = DeskPilotConfig.NormalizeSpatialFoldMode(cfg.SpatialFoldMode);
            double curFoldAngle = DeskPilotConfig.ClampSpatialFoldMaxAngle(cfg.SpatialFoldMaxAngle);
            double curFlatCenterPct = Math.Round(DeskPilotConfig.ClampSpatialFoldFlatCenterRatio(cfg.SpatialFoldFlatCenterRatio) * 100.0);
            double curHoverFlattenPct = Math.Round(DeskPilotConfig.ClampSpatialFoldHoverFlattenRatio(cfg.SpatialFoldHoverFlattenRatio) * 100.0);
            double curRimPct = Math.Round(DeskPilotConfig.ClampPrismaticRimIntensity(cfg.PrismaticRimIntensity) * 100.0);

            StackPanel spatialBody;
            root.Children.Add(BuildSettingsSectionCard(
                "空间景深折页与棱镜光感",
                "桌面小组件与分区盒按空间视角呈现 3D 镜面折页，并随折角投射精磨水晶色散光边",
                out spatialBody));

            AddSettingToggleRow(
                spatialBody,
                "开启 3D 空间折页",
                "桌面小组件与分区盒按所在屏幕位置呈现环抱景深透视，居中区域自动平正",
                foldEnabled,
                delegate(bool on)
                {
                    cfg.SpatialFoldEnabled = on;
                    Program.NotifyLiveSpatial("fold_enabled", on ? "true" : "false");
                    ApplySpatialVisualSettings(true);
                    SetStatus(on ? "已开启桌面空间 3D 景深折页" : "已关闭桌面空间 3D 景深折页");
                },
                true);

            var foldModeRow = BuildSegmentedRow(
                "折页景深模式",
                new[]
                {
                    Tuple.Create("adaptive", "边缘自适应"),
                    Tuple.Create("trifold", "三折叠书页")
                },
                curFoldMode,
                delegate(string id)
                {
                    cfg.SpatialFoldMode = DeskPilotConfig.NormalizeSpatialFoldMode(id);
                    Program.NotifyLiveSpatial("fold_mode", cfg.SpatialFoldMode);
                    ApplySpatialVisualSettings(true);
                    SetStatus("折页景深模式已切换为：" + (cfg.SpatialFoldMode == "trifold" ? "三折叠书页" : "边缘自适应"));
                });
            foldModeRow.Opacity = foldEnabled ? 1.0 : 0.52;
            spatialBody.Children.Add(foldModeRow);
            spatialBody.Children.Add(new Border
            {
                Height = 1,
                Background = UiTheme.DividerBrush(GlassMode),
                Margin = new Thickness(0, 2, 0, 2)
            });

            AddSettingToggleRow(
                spatialBody,
                "悬停适度回正与彩边高亮",
                "鼠标悬停组件或积木时按下方回正幅度弹簧平滑回正并微亮棱镜光边，移开自动复位",
                cfg.SpatialFoldHoverFlatten,
                delegate(bool on)
                {
                    cfg.SpatialFoldHoverFlatten = on;
                    Program.NotifyLiveSpatial("hover_flatten", on ? "true" : "false");
                    ApplySpatialVisualSettings(true);
                    SetStatus(on ? "已开启悬停适度回正与彩边高亮" : "已关闭悬停适度回正与彩边高亮");
                },
                true,
                !foldEnabled);

            StackPanel spatialLeft, spatialRight;
            var spatialSliderGrid = BuildTwoColGrid(out spatialLeft, out spatialRight);
            spatialSliderGrid.Margin = new Thickness(0, 4, 0, 0);

            bool syncingZeroAngle = false;
            Slider maxAngleSlider = null;
            Action<double> setMaxAngleUi = null;
            var zeroAngleBtn = MakeActionBtn("0° 归正", "#1E293B", "#E2E8F0", delegate
            {
                syncingZeroAngle = true;
                cfg.SpatialFoldMaxAngle = 0.0;
                if (maxAngleSlider != null) maxAngleSlider.Value = 0.0;
                if (setMaxAngleUi != null) setMaxAngleUi(0.0);
                syncingZeroAngle = false;
                Program.NotifyLiveSpatial("max_angle", 0.0);
                ApplySpatialVisualSettings(false);
                SetStatus("已将最大空间折角归正为 0°");
            });
            zeroAngleBtn.Padding = new Thickness(8, 1.5, 8, 1.5);
            zeroAngleBtn.FontSize = 10.8;
            zeroAngleBtn.Margin = new Thickness(6, 0, 0, 0);
            zeroAngleBtn.VerticalAlignment = VerticalAlignment.Center;
            zeroAngleBtn.IsEnabled = foldEnabled;

            maxAngleSlider = AddSpatialLiveSlider(
                spatialLeft,
                "最大空间折角",
                0, 22, 1, curFoldAngle,
                v => string.Format("{0:0}°", v),
                v =>
                {
                    double clamped = DeskPilotConfig.ClampSpatialFoldMaxAngle(v);
                    cfg.SpatialFoldMaxAngle = clamped;
                    Program.NotifyLiveSpatial("max_angle", clamped);
                },
                () =>
                {
                    ApplySpatialVisualSettings(false);
                    SetStatus(string.Format("最大空间折角已调整为 {0:0}°", cfg.SpatialFoldMaxAngle));
                },
                !foldEnabled,
                zeroAngleBtn,
                () => syncingZeroAngle,
                out setMaxAngleUi);

            Action<double> unusedUiSync;
            AddSpatialLiveSlider(
                spatialLeft,
                "中路平正带宽度",
                10, 50, 1, curFlatCenterPct,
                v => string.Format("{0:0}%", v),
                v =>
                {
                    double ratio = DeskPilotConfig.ClampSpatialFoldFlatCenterRatio(v / 100.0);
                    cfg.SpatialFoldFlatCenterRatio = ratio;
                    Program.NotifyLiveSpatial("flat_center", ratio);
                },
                () =>
                {
                    ApplySpatialVisualSettings(false);
                    SetStatus(string.Format("中路平正带宽度已调整为 {0:0}%", Math.Round(cfg.SpatialFoldFlatCenterRatio * 100.0)));
                },
                !foldEnabled,
                null,
                null,
                out unusedUiSync);

            AddSpatialLiveSlider(
                spatialRight,
                "棱镜彩边强度",
                0, 100, 1, curRimPct,
                v => string.Format("{0:0}%", v),
                v =>
                {
                    double intensity = DeskPilotConfig.ClampPrismaticRimIntensity(v / 100.0);
                    cfg.PrismaticRimIntensity = intensity;
                    Program.NotifyLiveSpatial("rim_intensity", intensity);
                },
                () =>
                {
                    ApplySpatialVisualSettings(false);
                    SetStatus(string.Format("棱镜彩边强度已调整为 {0:0}%", Math.Round(cfg.PrismaticRimIntensity * 100.0)));
                },
                false,
                null,
                null,
                out unusedUiSync);

            AddSpatialLiveSlider(
                spatialRight,
                "悬停回正幅度",
                0, 60, 1, curHoverFlattenPct,
                v => string.Format("{0:0}%", v),
                v =>
                {
                    double ratio = DeskPilotConfig.ClampSpatialFoldHoverFlattenRatio(v / 100.0);
                    cfg.SpatialFoldHoverFlattenRatio = ratio;
                    Program.NotifyLiveSpatial("hover_flatten_ratio", ratio);
                },
                () =>
                {
                    ApplySpatialVisualSettings(false);
                    SetStatus(string.Format("悬停回正幅度已调整为 {0:0}%", Math.Round(cfg.SpatialFoldHoverFlattenRatio * 100.0)));
                },
                !foldEnabled || !cfg.SpatialFoldHoverFlatten,
                null,
                null,
                out unusedUiSync);

            spatialBody.Children.Add(spatialSliderGrid);

            // Card 1C: Bento Icon Grid & Magnetic Seam Appearance
            int curBentoIconSize = DeskPilotConfig.ClampBentoIconSize(cfg.BentoIconSize);
            double curBentoLabelPt = DeskPilotConfig.ClampBentoLabelFontSize(cfg.BentoLabelFontSize);
            int curBentoCornerPx = DeskPilotConfig.ClampBentoCardCornerRadius(cfg.BentoCardCornerRadius);
            double curBentoOpacityPct = Math.Round(DeskPilotConfig.ClampBentoCardOpacity(cfg.BentoCardOpacity) * 100.0);
            int curBentoGapPx = DeskPilotConfig.ClampBentoMagneticGapPx(cfg.BentoMagneticGapPx);

            StackPanel bentoBody;
            root.Children.Add(BuildSettingsSectionCard(
                "桌面图标积木与磁吸外观",
                "全局控制 Bento 桌面分区盒的图标尺寸、标签字号、圆角透明度与磁吸拼接间隙；单盒可右键或在蓝图检查器单独覆盖",
                out bentoBody));

            StackPanel bentoLeft, bentoRight;
            var bentoGrid = BuildTwoColGrid(out bentoLeft, out bentoRight);

            AddSpatialLiveSlider(
                bentoLeft,
                "全局图标大小（单盒可右键或在蓝图检查器单独覆盖）",
                22, 52, 1, curBentoIconSize,
                v => string.Format("{0:0} px", v),
                v =>
                {
                    int px = DeskPilotConfig.ClampBentoIconSize((int)Math.Round(v));
                    cfg.BentoIconSize = px;
                    Program.NotifyLiveSpatial("icon_size", px);
                },
                () =>
                {
                    ApplySpatialVisualSettings(false);
                    SetStatus(string.Format("全局积木图标大小已调整为 {0} px", cfg.BentoIconSize));
                },
                false,
                null,
                null,
                out unusedUiSync);

            bool syncingCornerPreset = false;
            Slider cornerSlider = null;
            Action<double> setCornerUi = null;
            var cornerPresetBtns = new List<Tuple<int, Button>>();
            bool dayCornerTheme = UiTheme.IsDay(GlassMode);
            Action<int> syncCornerPresetHighlight = delegate(int activeRadius)
            {
                foreach (var pair in cornerPresetBtns)
                {
                    bool isHit = pair.Item1 == activeRadius;
                    pair.Item2.Background = UiTheme.BrushHex(isHit ? "#0284C7" : (dayCornerTheme ? "#E2E8F0" : "#1E293B"));
                    pair.Item2.Foreground = UiTheme.BrushHex(isHit ? "#FFFFFF" : (dayCornerTheme ? "#334155" : "#CBD5E1"));
                }
            };

            var cornerPresetHeader = new DockPanel { Margin = new Thickness(0, 4, 0, 4) };
            cornerPresetHeader.Children.Add(new TextBlock
            {
                Text = "卡片边角风格",
                Foreground = UiTheme.FgPrimary(GlassMode),
                FontSize = 12,
                VerticalAlignment = VerticalAlignment.Center
            });
            bentoLeft.Children.Add(cornerPresetHeader);

            var cornerPresetGrid = new System.Windows.Controls.Primitives.UniformGrid
            {
                Columns = 3,
                Margin = new Thickness(0, 0, 0, 6)
            };
            var cornerPresets = new[]
            {
                Tuple.Create(18, "圆润 (18px)"),
                Tuple.Create(8, "微圆 (8px)"),
                Tuple.Create(0, "直角 (0px)")
            };
            foreach (var cp in cornerPresets)
            {
                int presetRadius = cp.Item1;
                var cpBtn = MakeActionBtn(cp.Item2, "#1E293B", "#CBD5E1", delegate
                {
                    cfg.BentoCardCornerRadius = presetRadius;
                    syncingCornerPreset = true;
                    if (cornerSlider != null) cornerSlider.Value = presetRadius;
                    if (setCornerUi != null) setCornerUi(presetRadius);
                    syncingCornerPreset = false;
                    syncCornerPresetHighlight(presetRadius);
                    Program.NotifyLiveSpatial("corner_radius", presetRadius);
                    ApplySpatialVisualSettings(false);
                    SetStatus(presetRadius == 0
                        ? "积木卡片已切换为直角风格 (0 px)"
                        : string.Format("积木卡片圆角已调整为 {0} px", presetRadius));
                });
                cpBtn.Padding = new Thickness(6, 3.5, 6, 3.5);
                cpBtn.FontSize = 11.0;
                cpBtn.Margin = new Thickness(0, 0, 4, 0);
                cornerPresetBtns.Add(Tuple.Create(presetRadius, cpBtn));
                cornerPresetGrid.Children.Add(cpBtn);
            }
            syncCornerPresetHighlight(curBentoCornerPx);
            bentoLeft.Children.Add(cornerPresetGrid);

            cornerSlider = AddSpatialLiveSlider(
                bentoLeft,
                "卡片圆角",
                0, 28, 1, curBentoCornerPx,
                v => ((int)Math.Round(v)) == 0 ? "0 px (直角)" : string.Format("{0:0} px", v),
                v =>
                {
                    int radius = DeskPilotConfig.ClampBentoCardCornerRadius((int)Math.Round(v));
                    cfg.BentoCardCornerRadius = radius;
                    syncCornerPresetHighlight(radius);
                    Program.NotifyLiveSpatial("corner_radius", radius);
                },
                () =>
                {
                    ApplySpatialVisualSettings(false);
                    SetStatus(cfg.BentoCardCornerRadius == 0
                        ? "积木卡片已切换为直角风格 (0 px)"
                        : string.Format("积木卡片圆角已调整为 {0} px", cfg.BentoCardCornerRadius));
                },
                false,
                null,
                () => syncingCornerPreset,
                out setCornerUi);

            AddSpatialLiveSlider(
                bentoLeft,
                "磁吸拼接缝隙",
                4, 24, 1, curBentoGapPx,
                v => string.Format("{0:0} px", v),
                v =>
                {
                    int gap = DeskPilotConfig.ClampBentoMagneticGapPx((int)Math.Round(v));
                    cfg.BentoMagneticGapPx = gap;
                    Program.NotifyLiveSpatial("magnetic_gap", gap);
                },
                () =>
                {
                    ApplySpatialVisualSettings(false);
                    SetStatus(string.Format("磁吸拼接缝隙已调整为 {0} px", cfg.BentoMagneticGapPx));
                },
                false,
                null,
                null,
                out unusedUiSync);

            AddSpatialLiveSlider(
                bentoRight,
                "标签字号",
                8.0, 14.0, 0.5, curBentoLabelPt,
                v => string.Format("{0:0.0} pt", v),
                v =>
                {
                    double pt = DeskPilotConfig.ClampBentoLabelFontSize(Math.Round(v * 2.0) / 2.0);
                    cfg.BentoLabelFontSize = pt;
                    Program.NotifyLiveSpatial("label_font_size", pt);
                },
                () =>
                {
                    ApplySpatialVisualSettings(false);
                    SetStatus(string.Format("积木标签字号已调整为 {0:0.0} pt", cfg.BentoLabelFontSize));
                },
                false,
                null,
                null,
                out unusedUiSync);

            AddSpatialLiveSlider(
                bentoRight,
                "卡片玻璃不透明度",
                50, 100, 1, curBentoOpacityPct,
                v => string.Format("{0:0}%", v),
                v =>
                {
                    double op = DeskPilotConfig.ClampBentoCardOpacity(v / 100.0);
                    cfg.BentoCardOpacity = op;
                    Program.NotifyLiveSpatial("card_opacity", op);
                },
                () =>
                {
                    ApplySpatialVisualSettings(false);
                    SetStatus(string.Format("卡片玻璃不透明度已调整为 {0:0}%", Math.Round(cfg.BentoCardOpacity * 100.0)));
                },
                false,
                null,
                null,
                out unusedUiSync);

            bentoBody.Children.Add(bentoGrid);

            bentoBody.Children.Add(new Border
            {
                Height = 1,
                Background = UiTheme.DividerBrush(GlassMode),
                Margin = new Thickness(0, 2, 0, 2)
            });

            AddSettingToggleRow(
                bentoBody,
                "拖动时显示柔白磁吸微光对齐线",
                "拖动或拼接桌面分区盒时显示柔白微光对齐参考线，便于精确贴合",
                cfg.BentoShowMagneticSeams,
                delegate(bool on)
                {
                    cfg.BentoShowMagneticSeams = on;
                    Program.NotifyLiveSpatial("show_seams", on ? "true" : "false");
                    ApplySpatialVisualSettings(false);
                    SetStatus(on ? "已开启拖动磁吸微光对齐线" : "已关闭拖动磁吸微光对齐线");
                },
                false);

            AddSettingToggleRow(
                bentoBody,
                "显示卡片区域标题栏",
                "关闭后，遵循全局的桌面积木多图标卡片将隐藏顶部标题栏，呈极简纯图标卡片（可在分区检查器单独覆写）",
                cfg.BentoShowCardHeaders,
                delegate(bool on)
                {
                    cfg.BentoShowCardHeaders = on;
                    Program.NotifyLiveSpatial("show_headers", on ? "true" : "false");
                    ApplySpatialVisualSettings(false);
                    SetStatus(on ? "已开启桌面积木卡片区域标题栏" : "已关闭卡片区域标题栏（极简纯图标卡片）");
                },
                false);

            var bentoFooter = new DockPanel { Margin = new Thickness(0, 6, 0, 0) };
            var resetAppearanceBtn = MakeActionBtn("↺ 恢复默认外观", "#1E293B", "#E2E8F0", delegate
            {
                ResetSpatialAndBentoDefaults();
            });
            DockPanel.SetDock(resetAppearanceBtn, Dock.Right);
            bentoFooter.Children.Add(resetAppearanceBtn);
            bentoFooter.Children.Add(new TextBlock
            {
                Text = "将 3D 空间折页与桌面积木磁吸外观参数一键还原为出厂默认值",
                FontSize = 11.2,
                Foreground = UiTheme.FgMuted(GlassMode),
                VerticalAlignment = VerticalAlignment.Center,
                TextWrapping = TextWrapping.Wrap
            });
            bentoBody.Children.Add(bentoFooter);

            // Card 2: Clock style
            StackPanel clkBody;
            root.Children.Add(BuildSettingsSectionCard("时间组件排版样式", "切换桌面「时间」组件的视觉排版风格", out clkBody));
            clkBody.Children.Add(BuildSegmentedControl(
                new[]
                {
                    Tuple.Create("card", "样式一 · 现代卡片"),
                    Tuple.Create("minimal", "样式二 · 极简大字"),
                    Tuple.Create("digital", "样式三 · 等宽数显")
                },
                wg.ClockStyle ?? "card",
                delegate(string id)
                {
                    wg.ClockStyle = id;
                    _engine.SaveConfigAsync();
                    TriggerBeautyAndWidgetSync();
                    RenderActiveTab();
                }));

            // Card 3: Weather, Photo Frame & Countdown in clean structured form
            StackPanel dataBody;
            root.Children.Add(BuildSettingsSectionCard("天气、时光相册与倒数日配置", "配置对应桌面小组件的数据来源与目标事件", out dataBody));

            var wxRow = new DockPanel { Margin = new Thickness(0, 2, 0, 12) };
            var wxSave = MakeActionBtn("保存城市", "#0284C7", "#FFFFFF", null);
            wxSave.Margin = new Thickness(8, 0, 0, 0);
            DockPanel.SetDock(wxSave, Dock.Right);
            wxRow.Children.Add(wxSave);
            var wxLbl = new TextBlock { Text = "天气城市", Width = 86, FontSize = 12.5, Foreground = UiTheme.FgSecondary(GlassMode), VerticalAlignment = VerticalAlignment.Center };
            DockPanel.SetDock(wxLbl, Dock.Left);
            wxRow.Children.Add(wxLbl);
            var cityBox = new TextBox { Text = wg.WeatherCity ?? "", Height = 31, ToolTip = "留空则自动定位当前城市（回车或失焦自动保存）" };
            Action<bool> saveWeatherCity = delegate(bool forceSync)
            {
                string trimmed = (cityBox.Text ?? "").Trim();
                string current = (wg.WeatherCity ?? "").Trim();
                if (!forceSync && string.Equals(trimmed, current, StringComparison.Ordinal))
                    return;
                wg.WeatherCity = trimmed;
                _engine.SaveConfigAsync();
                TriggerBeautyAndWidgetSync();
                SetStatus(string.IsNullOrEmpty(wg.WeatherCity) ? "天气城市已设为自动定位" : ("天气城市已更新为：" + wg.WeatherCity));
            };
            wxSave.Click += delegate { saveWeatherCity(true); };
            cityBox.KeyDown += delegate(object sender, KeyEventArgs e)
            {
                if (e.Key == Key.Enter)
                {
                    saveWeatherCity(true);
                    e.Handled = true;
                }
            };
            cityBox.LostFocus += delegate { saveWeatherCity(false); };
            wxRow.Children.Add(cityBox);
            dataBody.Children.Add(wxRow);

            var phRow = new DockPanel { Margin = new Thickness(0, 0, 0, 12) };
            var phBtn = MakeActionBtn("选择照片目录", "#1E293B", "#E2E8F0", delegate
            {
                var dlg = new Microsoft.Win32.OpenFolderDialog { Title = "选择桌面「时光」组件轮播的照片文件夹" };
                if (dlg.ShowDialog() == true && Directory.Exists(dlg.FolderName))
                {
                    wg.PhotoFolder = dlg.FolderName;
                    _engine.SaveConfigAsync();
                    TriggerBeautyAndWidgetSync();
                    RenderActiveTab();
                }
            });
            phBtn.Margin = new Thickness(8, 0, 0, 0);
            DockPanel.SetDock(phBtn, Dock.Right);
            phRow.Children.Add(phBtn);
            var phLbl = new TextBlock { Text = "时光相册", Width = 86, FontSize = 12.5, Foreground = UiTheme.FgSecondary(GlassMode), VerticalAlignment = VerticalAlignment.Center };
            DockPanel.SetDock(phLbl, Dock.Left);
            phRow.Children.Add(phLbl);
            phRow.Children.Add(new Border
            {
                CornerRadius = new CornerRadius(8),
                Background = UiTheme.InnerCardBg(GlassMode),
                BorderBrush = UiTheme.DividerBrush(GlassMode),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(10, 6, 10, 6),
                Child = new TextBlock
                {
                    Text = string.IsNullOrEmpty(wg.PhotoFolder) ? "默认系统图片库" : wg.PhotoFolder,
                    FontSize = 12,
                    Foreground = UiTheme.FgPrimary(GlassMode),
                    TextTrimming = TextTrimming.CharacterEllipsis,
                    VerticalAlignment = VerticalAlignment.Center
                }
            });
            dataBody.Children.Add(phRow);

            var cdRow = new DockPanel { Margin = new Thickness(0, 0, 0, 2) };
            var cdSave = MakeActionBtn("保存倒数日", "#0284C7", "#FFFFFF", null);
            cdSave.Margin = new Thickness(8, 0, 0, 0);
            DockPanel.SetDock(cdSave, Dock.Right);
            cdRow.Children.Add(cdSave);
            var cdLbl = new TextBlock { Text = "倒数日目标", Width = 86, FontSize = 12.5, Foreground = UiTheme.FgSecondary(GlassMode), VerticalAlignment = VerticalAlignment.Center };
            DockPanel.SetDock(cdLbl, Dock.Left);
            cdRow.Children.Add(cdLbl);

            var cdInputs = new Grid();
            cdInputs.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            cdInputs.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(10) });
            cdInputs.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(145) });
            var titleBox = new TextBox { Text = wg.CountdownTitle ?? "春节", Height = 31, ToolTip = "事件名称" };
            var dateBox = new TextBox { Text = wg.CountdownTargetDate ?? DateTime.Today.AddDays(30).ToString("yyyy-MM-dd"), Height = 31, ToolTip = "目标日期 YYYY-MM-DD" };
            Grid.SetColumn(titleBox, 0);
            Grid.SetColumn(dateBox, 2);
            cdInputs.Children.Add(titleBox);
            cdInputs.Children.Add(dateBox);
            cdSave.Click += delegate
            {
                wg.CountdownTitle = (titleBox.Text ?? "").Trim();
                wg.CountdownTargetDate = (dateBox.Text ?? "").Trim();
                _engine.SaveConfigAsync();
                TriggerBeautyAndWidgetSync();
                SetStatus("倒数日已更新：" + wg.CountdownTitle);
            };
            cdRow.Children.Add(cdInputs);
            dataBody.Children.Add(cdRow);

            return root;
        }

        private UIElement BuildSettingsThemeSection()
        {
            var root = new StackPanel();
            root.Children.Add(BuildSettingsHero(
                "系统与守护",
                "界面外观主题",
                "为 DeskPilot 主控制台选择最适合当前光线与审美的界面配色，点击即可实时切换",
                "M 8,2 A 6,6 0 1 0 14,8 A 4.5,4.5 0 0 1 8,2 Z",
                "#3B82F6",
                null,
                null));

            StackPanel body;
            root.Children.Add(BuildSettingsSectionCard("控制台主题风格", "支持深色低眩光、半透深玻与明亮日间三种完整配色体系", out body));

            string curMode = UiTheme.NormalizeMode(GlassMode);
            var grid = new System.Windows.Controls.Primitives.UniformGrid { Columns = 3, Margin = new Thickness(-6, 4, -6, 4) };
            grid.Children.Add(BuildThemePreviewCard("lume_dark", "深空哑光", "沉稳低眩光暗色画布，夜间专注首选", "#121317", "#1C1F27", "#5B7BEA", curMode == "lume_dark"));
            grid.Children.Add(BuildThemePreviewCard("lume_glass", "液态深玻", "通透深色玻璃层次与微弱顶部高光", "#171B26", "#23293A", "#7C9BFF", curMode == "lume_glass"));
            grid.Children.Add(BuildThemePreviewCard("lume_light", "浅蓝极简", "清爽日光白玉卡片配电光蓝点缀", "#F2F4F8", "#FFFFFF", "#0A84FF", curMode == "lume_light"));
            body.Children.Add(grid);

            return root;
        }

        private Border BuildThemePreviewCard(string modeKey, string title, string desc, string bgHex, string cardHex, string accentHex, bool active)
        {
            bool day = UiTheme.IsDay(GlassMode);
            var card = new Border
            {
                CornerRadius = new CornerRadius(14),
                Background = active
                    ? (day ? UiTheme.BrushHex("#EBF4FF") : UiTheme.BrushHex("#5B7BEA", 32))
                    : UiTheme.InnerCardBg(GlassMode),
                BorderBrush = active ? UiTheme.AccentSolid(GlassMode) : UiTheme.DividerBrush(GlassMode),
                BorderThickness = new Thickness(active ? 1.8 : 1),
                Padding = new Thickness(12),
                Margin = new Thickness(6),
                Cursor = Cursors.Hand
            };

            var sp = new StackPanel();
            // Mini UI window preview mockup
            var mock = new Border
            {
                Height = 84,
                CornerRadius = new CornerRadius(9),
                Background = UiTheme.BrushHex(bgHex),
                BorderBrush = UiTheme.BrushHex("#FFFFFF", 30),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(8),
                Margin = new Thickness(0, 0, 0, 10),
                Tag = "KeepOverWallpaper"
            };
            var mockGrid = new Grid();
            mockGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(36) });
            mockGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(6) });
            mockGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

            var mockSide = new Border { CornerRadius = new CornerRadius(5), Background = UiTheme.BrushHex(cardHex), Padding = new Thickness(4) };
            var sideLines = new StackPanel();
            sideLines.Children.Add(new Border { Height = 6, CornerRadius = new CornerRadius(3), Background = UiTheme.BrushHex(accentHex), Margin = new Thickness(0, 2, 0, 5) });
            sideLines.Children.Add(new Border { Height = 5, CornerRadius = new CornerRadius(2.5), Background = UiTheme.BrushHex("#94A3B8", 90), Margin = new Thickness(0, 0, 6, 4) });
            sideLines.Children.Add(new Border { Height = 5, CornerRadius = new CornerRadius(2.5), Background = UiTheme.BrushHex("#94A3B8", 65), Margin = new Thickness(0, 0, 10, 0) });
            mockSide.Child = sideLines;
            Grid.SetColumn(mockSide, 0);
            mockGrid.Children.Add(mockSide);

            var mockMain = new StackPanel();
            var mockHero = new Border { Height = 26, CornerRadius = new CornerRadius(5), Background = UiTheme.BrushHex(cardHex), Padding = new Thickness(6, 5, 6, 5), Margin = new Thickness(0, 0, 0, 6) };
            var mockHeroDock = new DockPanel();
            var mockSwitch = new Border { Width = 18, Height = 9, CornerRadius = new CornerRadius(4.5), Background = UiTheme.BrushHex(accentHex), VerticalAlignment = VerticalAlignment.Center };
            DockPanel.SetDock(mockSwitch, Dock.Right);
            mockHeroDock.Children.Add(mockSwitch);
            mockHeroDock.Children.Add(new Border { Height = 6, Width = 44, CornerRadius = new CornerRadius(3), Background = UiTheme.BrushHex("#94A3B8", 120), HorizontalAlignment = HorizontalAlignment.Left, VerticalAlignment = VerticalAlignment.Center });
            mockHero.Child = mockHeroDock;
            mockMain.Children.Add(mockHero);

            var mockBody = new Border { Height = 34, CornerRadius = new CornerRadius(5), Background = UiTheme.BrushHex(cardHex), Padding = new Thickness(6) };
            var bodyBars = new StackPanel();
            bodyBars.Children.Add(new Border { Height = 4, CornerRadius = new CornerRadius(2), Background = UiTheme.BrushHex(accentHex, 190), Margin = new Thickness(0, 2, 24, 6) });
            bodyBars.Children.Add(new Border { Height = 4, CornerRadius = new CornerRadius(2), Background = UiTheme.BrushHex("#94A3B8", 85), Margin = new Thickness(0, 0, 10, 0) });
            mockBody.Child = bodyBars;
            mockMain.Children.Add(mockBody);

            Grid.SetColumn(mockMain, 2);
            mockGrid.Children.Add(mockMain);
            mock.Child = mockGrid;
            sp.Children.Add(mock);

            var titleRow = new DockPanel();
            if (active)
            {
                var tag = new Border
                {
                    CornerRadius = new CornerRadius(6),
                    Background = UiTheme.AccentSolid(GlassMode),
                    Padding = new Thickness(6, 1.5, 6, 1.5),
                    Tag = "ColoredButton",
                    Child = new TextBlock { Text = "当前使用", FontSize = 10, FontWeight = FontWeights.SemiBold, Foreground = Brushes.White }
                };
                DockPanel.SetDock(tag, Dock.Right);
                titleRow.Children.Add(tag);
            }
            titleRow.Children.Add(new TextBlock
            {
                Text = title,
                FontSize = 13.5,
                FontWeight = FontWeights.SemiBold,
                Foreground = UiTheme.FgPrimary(GlassMode),
                VerticalAlignment = VerticalAlignment.Center
            });
            sp.Children.Add(titleRow);
            sp.Children.Add(new TextBlock
            {
                Text = desc,
                FontSize = 11.2,
                Foreground = UiTheme.FgSecondary(GlassMode),
                TextWrapping = TextWrapping.Wrap,
                Margin = new Thickness(0, 4, 0, 0)
            });

            card.Child = sp;
            card.MouseLeftButtonUp += delegate
            {
                _engine.Config.PanelGlassMode = modeKey;
                _engine.SaveConfigAsync();
                ApplyGlassTheme();
                RebuildNav();
                RenderActiveTab();
                SetStatus("控制台界面主题已切换为：" + title);
            };
            return card;
        }

        private UIElement BuildSettingsAutoWatchSection()
        {
            var aw = _engine.Config.AutoWatch;
            var root = new StackPanel();
            var runNowBtn = aw.Enabled
                ? MakeActionBtn("立即执行一次检查", "#0F766E", "#FFFFFF", delegate
                {
                    NotifyDaemonAction("trigger");
                    SetStatus("已触发一次立即守护检查，请稍候...");
                })
                : null;
            if (runNowBtn != null) runNowBtn.Margin = new Thickness(0, 0, 6, 0);

            root.Children.Add(BuildSettingsHero(
                "系统与守护",
                "自动守护与 AI",
                "纯事件驱动静默守护（空闲 0% CPU · 全屏游戏自动避让），以及可选的本地/云端 AI 分区诊断接口",
                "M 8,1.5 L 13.5,3.8 L 13.5,7.8 C 13.5,11.2 11.2,13.4 8,14.6 C 4.8,13.4 2.5,11.2 2.5,7.8 L 2.5,3.8 Z",
                "#10B981",
                aw.Enabled,
                delegate(bool on)
                {
                    aw.Enabled = on;
                    _engine.SaveConfig();
                    NotifyDaemonAction("restart");
                    RebuildNav();
                    if (_onRefreshTray != null) _onRefreshTray();
                    RenderActiveTab();
                    SetStatus(on ? string.Format("后台自动入区守护已启动（冷静期 {0} 秒）", aw.CooldownSeconds) : "已切换为纯手动模式");
                },
                runNowBtn != null ? new UIElement[] { runNowBtn } : null));

            var awView = BuildAutoWatchAndAiView();
            var awScroll = awView as ScrollViewer;
            if (awScroll != null && awScroll.Content is UIElement)
            {
                UIElement inner = (UIElement)awScroll.Content;
                awScroll.Content = null;
                root.Children.Add(inner);
            }
            else if (awView != null)
            {
                root.Children.Add(awView);
            }
            return root;
        }

        private void ApplyGlassBackdropQuality(string qualityId)
        {
            string norm = DeskPilotConfig.NormalizeGlassBackdropQuality(qualityId);
            if (string.Equals(_engine.Config.GlassBackdropQuality, norm, StringComparison.OrdinalIgnoreCase))
                return;

            _engine.Config.GlassBackdropQuality = norm;
            DesktopEngine.ActiveGlassBackdropQuality = norm;
            if (Program.IsConsoleHostMode || ConsoleHostIpc.IsConnected)
            {
                TriggerBeautyAndWidgetSync();
                Program.RequestHostRefreshGlass();
            }
            else
            {
                _engine.SaveConfigAsync();
                Program.RefreshAllLiquidGlassNow();
                TriggerBeautyAndWidgetSync();
            }

            if (WallpaperEngineController.IsRustSceneRunning)
            {
                _ = WallpaperEngineController.ReapplyActiveRustWallpaperAsync().ContinueWith(delegate(Task<bool> t)
                {
                    if (t.Status == TaskStatus.RanToCompletion && t.Result)
                    {
                        if (Program.IsConsoleHostMode || ConsoleHostIpc.IsConnected)
                            Program.RequestHostRefreshGlass();
                        else
                            Dispatcher.BeginInvoke(new Action(Program.RefreshAllLiquidGlassNow));
                    }
                });
            }

            RenderActiveTab();
            SetStatus("玻璃折射采集画质已切换为：" + DescribeGlassBackdropQuality(norm));
        }

        private static string DescribeGlassBackdropQuality(string quality)
        {
            switch (DeskPilotConfig.NormalizeGlassBackdropQuality(quality))
            {
                case "performance": return "省内存 · 640×360";
                case "ultra": return "超清折射 · 1920×1080";
                default: return "均衡 · 1280×720（推荐）";
            }
        }

        private Slider AddSpatialLiveSlider(
            StackPanel parent,
            string label,
            double min,
            double max,
            double step,
            double currentValue,
            Func<double, string> formatter,
            Action<double> onLiveChange,
            Action onCommit,
            bool dimmed,
            UIElement headerAction,
            Func<bool> isExternalSyncing,
            out Action<double> setUiValue)
        {
            bool day = UiTheme.IsDay(GlassMode);
            double clamped = Math.Max(min, Math.Min(max, currentValue));

            var wrap = new StackPanel
            {
                Margin = new Thickness(0, 4, 0, 10),
                Opacity = dimmed ? 0.5 : 1.0
            };

            var head = new DockPanel { Margin = new Thickness(0, 0, 0, 3) };
            if (headerAction != null)
            {
                DockPanel.SetDock(headerAction, Dock.Right);
                head.Children.Add(headerAction);
            }

            var valTxt = new TextBlock
            {
                Text = formatter(clamped),
                Foreground = UiTheme.FgAccent(GlassMode),
                FontSize = 11.2,
                FontWeight = FontWeights.SemiBold
            };
            var valPill = new Border
            {
                CornerRadius = new CornerRadius(6),
                Background = day ? UiTheme.BrushHex("#EBF4FF") : UiTheme.BrushHex("#5B7BEA", 30),
                Padding = new Thickness(7, 1.5, 7, 1.5),
                Child = valTxt
            };
            DockPanel.SetDock(valPill, Dock.Right);
            head.Children.Add(valPill);
            head.Children.Add(new TextBlock
            {
                Text = label,
                Foreground = UiTheme.FgPrimary(GlassMode),
                FontSize = 12,
                VerticalAlignment = VerticalAlignment.Center,
                TextTrimming = TextTrimming.CharacterEllipsis
            });
            wrap.Children.Add(head);

            bool initializing = true;
            bool pendingCommit = false;
            var slider = new Slider
            {
                Minimum = min,
                Maximum = max,
                Value = clamped,
                TickFrequency = step,
                IsSnapToTickEnabled = true,
                SmallChange = step,
                LargeChange = step * 5,
                Cursor = Cursors.Hand,
                IsEnabled = !dimmed
            };

            setUiValue = delegate(double val)
            {
                valTxt.Text = formatter(Math.Max(min, Math.Min(max, val)));
                pendingCommit = false;
            };

            slider.ValueChanged += delegate(object s, RoutedPropertyChangedEventArgs<double> ev)
            {
                if (initializing || (isExternalSyncing != null && isExternalSyncing())) return;
                valTxt.Text = formatter(ev.NewValue);
                pendingCommit = true;
                if (onLiveChange != null) onLiveChange(ev.NewValue);
            };

            Action commitIfPending = delegate
            {
                if (initializing || (isExternalSyncing != null && isExternalSyncing())) return;
                if (!pendingCommit) return;
                pendingCommit = false;
                if (onCommit != null) onCommit();
            };

            slider.PreviewMouseLeftButtonUp += delegate { commitIfPending(); };
            slider.LostMouseCapture += delegate { commitIfPending(); };
            slider.KeyUp += delegate { commitIfPending(); };

            initializing = false;
            wrap.Children.Add(slider);
            parent.Children.Add(wrap);
            return slider;
        }

        private void ResetSpatialAndBentoDefaults()
        {
            var cfg = _engine.Config;
            cfg.SpatialFoldEnabled = true;
            cfg.SpatialFoldMode = "adaptive";
            cfg.SpatialFoldMaxAngle = 10.0;
            cfg.SpatialFoldFlatCenterRatio = 0.30;
            cfg.SpatialFoldHoverFlatten = true;
            cfg.SpatialFoldHoverFlattenRatio = 0.32;
            cfg.PrismaticRimIntensity = 0.78;
            cfg.BentoIconSize = 34;
            cfg.BentoLabelFontSize = 10.0;
            cfg.BentoCardCornerRadius = 18;
            cfg.BentoCardOpacity = 0.96;
            cfg.BentoMagneticGapPx = 10;
            cfg.BentoShowMagneticSeams = true;
            cfg.BentoShowCardHeaders = true;

            Program.NotifyLiveSpatial("fold_enabled", "true");
            Program.NotifyLiveSpatial("fold_mode", "adaptive");
            Program.NotifyLiveSpatial("max_angle", 10.0);
            Program.NotifyLiveSpatial("flat_center", 0.30);
            Program.NotifyLiveSpatial("hover_flatten", "true");
            Program.NotifyLiveSpatial("hover_flatten_ratio", 0.32);
            Program.NotifyLiveSpatial("rim_intensity", 0.78);
            Program.NotifyLiveSpatial("icon_size", 34);
            Program.NotifyLiveSpatial("label_font_size", 10.0);
            Program.NotifyLiveSpatial("corner_radius", 18);
            Program.NotifyLiveSpatial("card_opacity", 0.96);
            Program.NotifyLiveSpatial("magnetic_gap", 10);
            Program.NotifyLiveSpatial("show_seams", "true");
            Program.NotifyLiveSpatial("show_headers", "true");

            ApplySpatialVisualSettings(true);
            SetStatus("已恢复 3D 空间折页与桌面积木默认外观");
        }

        private void ApplySpatialVisualSettings(bool rerenderSettings)
        {
            var cfg = _engine.Config;
            cfg.SpatialFoldMode = DeskPilotConfig.NormalizeSpatialFoldMode(cfg.SpatialFoldMode);
            cfg.SpatialFoldMaxAngle = DeskPilotConfig.ClampSpatialFoldMaxAngle(cfg.SpatialFoldMaxAngle);
            cfg.SpatialFoldFlatCenterRatio = DeskPilotConfig.ClampSpatialFoldFlatCenterRatio(cfg.SpatialFoldFlatCenterRatio);
            cfg.SpatialFoldHoverFlattenRatio = DeskPilotConfig.ClampSpatialFoldHoverFlattenRatio(cfg.SpatialFoldHoverFlattenRatio);
            cfg.PrismaticRimIntensity = DeskPilotConfig.ClampPrismaticRimIntensity(cfg.PrismaticRimIntensity);
            cfg.BentoIconSize = DeskPilotConfig.ClampBentoIconSize(cfg.BentoIconSize);
            cfg.BentoLabelFontSize = DeskPilotConfig.ClampBentoLabelFontSize(cfg.BentoLabelFontSize);
            cfg.BentoCardCornerRadius = DeskPilotConfig.ClampBentoCardCornerRadius(cfg.BentoCardCornerRadius);
            cfg.BentoCardOpacity = DeskPilotConfig.ClampBentoCardOpacity(cfg.BentoCardOpacity);
            cfg.BentoMagneticGapPx = DeskPilotConfig.ClampBentoMagneticGapPx(cfg.BentoMagneticGapPx);

            bool hostConnected = Program.IsConsoleHostMode || ConsoleHostIpc.IsConnected;
            if (hostConnected)
                _engine.SaveConfig();
            else
                _engine.SaveConfigAsync();

            TriggerBeautyAndWidgetSync();
            _onSyncZoneFrames?.Invoke();
            if (hostConnected)
                Program.RequestHostRefreshGlass();

            if (rerenderSettings)
                RenderActiveTab();
        }
    }
}